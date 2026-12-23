//! Прототип (docs/research/v020-perf.md): поділ роботи за шарами між потоками без зміни
//! результату. `SLICENV_THREADS=1` — послідовно.
use std::ops::Range;

pub fn threads() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("SLICENV_THREADS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
            .clamp(1, 16)
    })
}

/// Групи сусідніх шарів приблизно однакової ваги: `ends[k]` — зростаюча кількість роботи
/// після шару `k`. Груп більше, ніж потоків, щоб нерівні шари не лишали потоки без діла.
pub fn groups(count: usize, end: impl Fn(usize) -> usize) -> Vec<Range<usize>> {
    if count == 0 {
        return Vec::new();
    }
    let parts = if threads() == 1 { 1 } else { threads() * 4 };
    let step = end(count - 1).div_ceil(parts).max(1);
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

/// `f` для кожного елемента на пулі потоків; результати — у порядку елементів.
pub fn map<T: Send, R: Send>(items: Vec<T>, f: impl Fn(T) -> R + Sync) -> Vec<R> {
    let n = threads().min(items.len());
    if n <= 1 {
        return items.into_iter().map(f).collect();
    }
    let count = items.len();
    let queue = std::sync::Mutex::new(items.into_iter().enumerate());
    let mut found: Vec<Option<R>> = (0..count).map(|_| None).collect();
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..n)
            .map(|_| {
                scope.spawn(|| {
                    let mut own = Vec::new();
                    loop {
                        let next = queue.lock().unwrap().next();
                        let Some((i, item)) = next else { break own };
                        own.push((i, f(item)));
                    }
                })
            })
            .collect();
        for h in handles {
            for (i, r) in h.join().expect("потік побудови траєкторії") {
                found[i] = Some(r);
            }
        }
    });
    found.into_iter().map(|r| r.unwrap()).collect()
}

/// Ріже зріз на частини з межами `ends` (зростають, остання — довжина зрізу).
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

/// Рівні шматки для поелементної роботи.
pub fn even(len: usize) -> Vec<usize> {
    let step = len.div_ceil(threads() * 2).max(4096);
    (0..len).step_by(step).map(|a| (a + step).min(len)).collect()
}

/// Незалежні пари сусідів (i − 1, i) по всьому зрізу: частини паралельно, стики — потім.
pub fn pairs<T: Send>(items: &mut [T], f: impl Fn(&mut [T], usize, usize) + Sync) {
    let ends = even(items.len());
    map(split(items, &ends), |(_, part)| {
        for i in 1..part.len() {
            f(part, i - 1, i);
        }
    });
    for &e in &ends {
        if e < items.len() {
            f(items, e - 1, e);
        }
    }
}

/// Склеює частини у один вектор (копії паралельно).
pub fn concat<T: Copy + Send + Sync>(parts: Vec<Vec<T>>) -> Vec<T> {
    if parts.len() == 1 {
        return parts.into_iter().next().unwrap();
    }
    let total = parts.iter().map(Vec::len).sum();
    let mut out: Vec<T> = Vec::with_capacity(total);
    let mut spare = &mut out.spare_capacity_mut()[..total];
    let mut jobs = Vec::with_capacity(parts.len());
    for p in &parts {
        let (head, tail) = spare.split_at_mut(p.len());
        jobs.push((head, p));
        spare = tail;
    }
    map(jobs, |(dst, src)| {
        dst.write_copy_of_slice(src);
    });
    // SAFETY: кожен із `total` елементів записано частиною вище (довжини складаються в total).
    unsafe { out.set_len(total) };
    out
}
