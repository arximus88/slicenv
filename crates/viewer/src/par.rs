//! Поділ побудови траєкторії між потоками. Результат завжди побітово той самий, що в одному
//! потоці: частини незалежні, а їхні результати складаються в початковому порядку.
use std::ops::Range;

use bytemuck::Zeroable;

/// Менша група шарів (валики, сегменти) не варта окремого потоку.
const MIN_GROUP: usize = 16 * 1024;
/// Те саме для легкої поелементної роботи й копіювання: частка мілісекунди на всю частину, тож
/// на малих файлах, та ще й коли ядра зайняті, запуск потоків коштував би дорожче.
const MIN_EVEN: usize = 64 * 1024;

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Виконує `f` із заданою кількістю потоків; частини тоді ріжуться й на малих даних.
#[cfg(test)]
pub fn with_threads<R>(n: usize, f: impl FnOnce() -> R) -> R {
    let old = FORCED.replace(Some(n));
    let out = f();
    FORCED.set(old);
    out
}

pub fn threads() -> usize {
    #[cfg(test)]
    if let Some(n) = FORCED.get() {
        return n;
    }
    paths::workers()
}

/// Найменша частина; у тестах із [`with_threads`] ріжеться й мале.
fn at_least(min: usize) -> usize {
    #[cfg(test)]
    if FORCED.get().is_some() {
        return 1;
    }
    min
}

/// Групи сусідніх шарів приблизно однакової ваги: `end(k)` — кількість роботи від початку до
/// кінця шару `k`. Груп більше, ніж потоків, щоб нерівні шари не лишали потоки без діла.
pub fn groups(count: usize, end: impl Fn(usize) -> usize) -> Vec<Range<usize>> {
    if count == 0 {
        return Vec::new();
    }
    if threads() == 1 {
        return std::iter::once(0..count).collect();
    }
    let step = end(count - 1).div_ceil(threads() * 4).max(at_least(MIN_GROUP));
    let (mut out, mut first, mut target) = (Vec::new(), 0, step);
    for k in 0..count {
        if end(k) >= target || k + 1 == count {
            out.push(first..k + 1);
            first = k + 1;
            target = end(k) + step;
        }
    }
    out
}

/// Групи шарів разом із їхніми зрізами `items`; число — початок зрізу. Те, що лежить поза
/// шарами в кінці, дістається останній групі.
pub fn layer_slices<'a, T>(items: &'a mut [T], layers: &[Range<u32>]) -> Vec<(Range<usize>, usize, &'a mut [T])> {
    let groups = groups(layers.len(), |k| layers[k].end as usize);
    let mut ends: Vec<usize> = groups.iter().map(|g| layers[g.end - 1].end as usize).collect();
    if let Some(last) = ends.last_mut() {
        *last = items.len();
    }
    groups.into_iter().zip(split(items, &ends)).map(|(g, (at, part))| (g, at, part)).collect()
}

/// `f` для кожного елемента в кількох потоках; результати — у порядку елементів.
pub fn map<T: Send, R: Send>(items: Vec<T>, f: impl Fn(T) -> R + Sync) -> Vec<R> {
    map_with(items, || (), |(), item| f(item))
}

/// Як [`map`], але кожен потік має власний робочий стан (наприклад, великий буфер).
pub fn map_with<S, T: Send, R: Send>(
    items: Vec<T>,
    state: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, T) -> R + Sync,
) -> Vec<R> {
    let n = threads().min(items.len());
    if n <= 1 {
        let mut state = state();
        return items.into_iter().map(|item| f(&mut state, item)).collect();
    }
    let mut found: Vec<Option<R>> = items.iter().map(|_| None).collect();
    let queue = std::sync::Mutex::new(items.into_iter().enumerate());
    let work = || {
        let (mut state, mut own) = (state(), Vec::new());
        loop {
            // Під замком — лише взяти наступний елемент, тож паніка у `f` його не псує.
            let next = queue.lock().unwrap().next();
            let Some((i, item)) = next else { break own };
            own.push((i, f(&mut state, item)));
        }
    };
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..n).map(|_| scope.spawn(work)).collect();
        for h in handles {
            // Паніка потоку — паніка всієї побудови, як і без потоків.
            for (i, r) in h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)) {
                found[i] = Some(r);
            }
        }
    });
    found.into_iter().flatten().collect()
}

/// Ріже зріз на частини з межами `ends` (зростають, остання — довжина зрізу); число — початок
/// частини.
pub fn split<'a, T>(mut slice: &'a mut [T], ends: &[usize]) -> Vec<(usize, &'a mut [T])> {
    let (mut out, mut at) = (Vec::with_capacity(ends.len()), 0);
    for &end in ends {
        let (head, tail) = slice.split_at_mut(end - at);
        out.push((at, head));
        slice = tail;
        at = end;
    }
    out
}

/// Кінці рівних частин для поелементної роботи.
pub fn even(len: usize) -> Vec<usize> {
    if threads() == 1 {
        return if len == 0 { Vec::new() } else { vec![len] };
    }
    let step = len.div_ceil(threads() * 2).max(at_least(MIN_EVEN));
    (0..len).step_by(step).map(|a| (a + step).min(len)).collect()
}

/// Те саме, що [`even`], але межа зсувається вперед до місця, де різати можна: `free(e)` — чи
/// незалежні елементи до `e` від решти.
pub fn even_where(len: usize, free: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut ends: Vec<usize> = Vec::new();
    for want in even(len) {
        let last = ends.last().copied().unwrap_or(0);
        if want <= last {
            continue;
        }
        ends.push((want..len).find(|&e| free(e)).unwrap_or(len));
    }
    ends
}

/// Змінює кожен елемент незалежно від решти; `f` отримує його номер.
pub fn each<T: Send>(items: &mut [T], f: impl Fn(usize, &mut T) + Sync) {
    let ends = even(items.len());
    map(split(items, &ends), |(at, part)| {
        for (k, item) in part.iter_mut().enumerate() {
            f(at + k, item);
        }
    });
}

/// `f` для пар сусідів (i − 1, i) по всьому зрізу. Сусідні пари мають бути незалежні: те, що
/// змінює одна, інша не читає. Тоді стики частин можна обробити наприкінці.
pub fn pairs<T: Send>(items: &mut [T], f: impl Fn(&mut [T], usize, usize) + Sync) {
    let ends = even(items.len());
    map(split(items, &ends), |(_, part)| {
        for i in 1..part.len() {
            f(part, i - 1, i);
        }
    });
    let len = items.len();
    for &e in ends.iter().filter(|&&e| e < len) {
        f(items, e - 1, e);
    }
}

/// Склеює частини в один вектор. Скопійована частина звільняється одразу, щоб на великій
/// пластині не тримати все двічі.
pub fn concat<T: Copy + Zeroable + Send>(mut parts: Vec<Vec<T>>) -> Vec<T> {
    if parts.len() <= 1 {
        return parts.pop().unwrap_or_default();
    }
    let ends: Vec<usize> = parts
        .iter()
        .scan(0, |at, p| {
            *at += p.len();
            Some(*at)
        })
        .collect();
    let total = ends.last().copied().unwrap_or(0);
    if total < at_least(MIN_EVEN) {
        return parts.concat();
    }
    let mut out = bytemuck::zeroed_vec(total);
    let jobs = split(&mut out, &ends).into_iter().zip(parts).collect();
    map(jobs, |((_, dst), src): ((usize, &mut [T]), Vec<T>)| dst.copy_from_slice(&src));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_cover_everything_in_order() {
        for n in [1, 2, 3, 8] {
            with_threads(n, || {
                for len in [0usize, 1, 2, 7, 100] {
                    let items: Vec<usize> = (0..len).collect();
                    assert_eq!(map(items.clone(), |i| i * 2), items.iter().map(|i| i * 2).collect::<Vec<_>>());
                    let groups = groups(len, |k| (k + 1) * 3);
                    assert_eq!(groups.into_iter().flatten().collect::<Vec<_>>(), items);
                    let mut sums = vec![0; len];
                    pairs(&mut sums, |s, a, b| {
                        s[a] += 1;
                        s[b] += 1;
                    });
                    assert!(sums.iter().enumerate().all(|(i, &s)| s == usize::from(i > 0) + usize::from(i + 1 < len)));
                    let mut own = vec![0; len];
                    each(&mut own, |i, v| *v = i);
                    assert_eq!(own, items);
                    let parts = own.chunks(3).map(<[usize]>::to_vec).collect();
                    assert_eq!(concat(parts), items);
                }
            });
        }
    }

    #[test]
    fn cuts_move_to_a_free_place_and_never_repeat() {
        with_threads(4, || {
            // Різати можна лише перед кратними 40.
            assert_eq!(even_where(100, |e| e % 40 == 0), [40, 80, 100]);
            // Один нерозривний ланцюжок — одна частина.
            assert_eq!(even_where(100, |_| false), [100]);
            assert!(even_where(0, |_| true).is_empty());
        });
    }

    #[test]
    fn a_panicking_worker_panics_the_caller_instead_of_hanging() {
        let caught = std::panic::catch_unwind(|| {
            with_threads(4, || map((0..100).collect(), |i: i32| assert!(i != 50, "п’ятдесят")))
        });
        assert!(caught.is_err());
        FORCED.set(None);
    }
}
