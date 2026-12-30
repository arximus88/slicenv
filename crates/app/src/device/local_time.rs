//! Час початку друку з історії Bambu Cloud: сервер каже його в UTC, а показуємо за годинником комп’ютера.

/// `2026-12-30T16:18:05Z` → `2026-12-30 18:18`. Без позначки UTC чи з незнайомим записом — як є.
pub(super) fn shown(text: &str) -> String {
    let plain = || text.chars().take(16).collect::<String>().replace('T', " ");
    let local = text.trim_end().ends_with('Z').then(|| seconds(text)).flatten().and_then(local);
    local.map_or_else(plain, |[y, mo, d, h, mi]| format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}"))
}

/// Секунди Unix із запису `РРРР-ММ-ДДTгг:хх…`.
fn seconds(text: &str) -> Option<i64> {
    let part = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (y, m, d) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    let (h, min) = (part(11, 13)?, part(14, 16)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(0..24).contains(&h) || !(0..60).contains(&min) {
        return None;
    }
    // Алгоритм days_from_civil (Howard Hinnant).
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some(days * 86_400 + h * 3600 + min * 60)
}

#[cfg(unix)]
fn local(seconds: i64) -> Option<[i64; 5]> {
    let time = seconds as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: обидва вказівники на власні змінні; `localtime_r` заповнює `tm`, коли повертає не null.
    let tm = unsafe {
        if libc::localtime_r(&time, tm.as_mut_ptr()).is_null() {
            return None;
        }
        tm.assume_init()
    };
    Some([tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min].map(i64::from))
}

#[cfg(windows)]
fn local(seconds: i64) -> Option<[i64; 5]> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME лічить по 100 нс від 1601 року.
    let ticks = u64::try_from(seconds.checked_add(11_644_473_600)?).ok()?.checked_mul(10_000_000)?;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let zero = SYSTEMTIME { wYear: 0, wMonth: 0, wDayOfWeek: 0, wDay: 0, wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0 };
    let (mut utc, mut at) = (zero, zero);
    // SAFETY: вказівники на власні змінні; null — часовий пояс системи.
    let done = unsafe {
        FileTimeToSystemTime(&file, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut at) != 0
    };
    done.then(|| [at.wYear, at.wMonth, at.wDay, at.wHour, at.wMinute].map(i64::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_is_read_and_unknown_text_is_kept() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2026-12-30T16:18:05Z"), Some(1_798_647_480));
        assert_eq!(seconds("2024-02-29T23:59:00Z"), Some(1_709_251_140));
        assert_eq!(shown("2026-12-30T16:18:05"), "2026-12-30 16:18");
        assert_eq!(shown("вчора Z"), "вчора Z");
        // Пояс машини невідомий, але хвилини й вигляд сталі.
        let text = shown("2026-12-30T16:18:05Z");
        assert_eq!((text.len(), &text[4..5], &text[13..14]), (16, "-", ":"), "{text}");
    }
}
