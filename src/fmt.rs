//! Numbers, sizes, times and dates in the app's language.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::i18n::{english, l};
use crate::t;

/// Fixed number of decimals with the language's separators: 1.234,5 / 1,234.5.
pub fn number(value: f64, decimals: usize) -> String {
    let text = format!("{:.*}", decimals, value.abs());
    let (int, frac) = text.split_once('.').unwrap_or((&text, ""));
    let (group, point) = if english() { (',', '.') } else { ('.', ',') };
    let mut out = String::with_capacity(text.len() + 4);
    if value < 0.0 && text.bytes().any(|b| b.is_ascii_digit() && b != b'0') {
        out.push('-');
    }
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(group);
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push(point);
        out.push_str(frac);
    }
    out
}

pub fn count(value: u64) -> String {
    number(value as f64, 0)
}

/// Up to `decimals` decimals, without trailing zeros.
fn trimmed(value: f64, decimals: usize) -> String {
    let text = number(value, decimals);
    let point = if english() { '.' } else { ',' };
    if text.contains(point) { text.trim_end_matches('0').trim_end_matches(point).to_string() } else { text }
}

fn sized(bytes: f64, base: f64) -> String {
    let units = [l("bayt", "bytes"), "KB", "MB", "GB", "TB"];
    let mut value = bytes.abs();
    let mut unit = 0;
    while value >= base && unit < units.len() - 1 {
        value /= base;
        unit += 1;
    }
    let sign = if bytes < 0.0 { "-" } else { "" };
    format!("{sign}{} {}", trimmed(value, [0, 0, 1, 2, 2][unit]), units[unit])
}

/// Disk sizes in decimal units like Finder ("473,5 MB").
pub fn file_size(bytes: u64) -> String {
    sized(bytes as f64, 1000.0)
}

/// Memory sizes in binary units like Activity Monitor.
pub fn memory(bytes: u64) -> String {
    sized(bytes as f64, 1024.0)
}

/// Memory in a fixed "MB with one decimal" form, the way Task Manager's Processes page shows it.
pub fn memory_mb(bytes: u64) -> String {
    format!("{} MB", number(bytes as f64 / 1_048_576.0, 1))
}

/// Disk throughput: "0 MB/sn", "3,4 MB/sn".
pub fn rate_mb(bytes_per_sec: f64) -> String {
    let mb = bytes_per_sec / 1e6;
    let decimals = if mb > 0.0 && mb < 100.0 { 1 } else { 0 };
    let shown = if mb < 0.05 { "0".to_string() } else { number(mb, decimals) };
    format!("{shown} {}", l("MB/sn", "MB/s"))
}

/// Throughput with a unit that fits: "820 KB/sn", "3,4 MB/sn".
pub fn rate(bytes_per_sec: f64) -> String {
    let (value, unit) = if bytes_per_sec >= 1e9 {
        (bytes_per_sec / 1e9, "GB")
    } else if bytes_per_sec >= 1e6 {
        (bytes_per_sec / 1e6, "MB")
    } else {
        (bytes_per_sec / 1e3, "KB")
    };
    let decimals = if unit == "KB" { 0 } else { 1 };
    format!("{} {unit}/{}", trimmed(value, decimals), l("sn", "s"))
}

/// Network throughput in bits, as Task Manager shows it: "0 Kbps", "1,2 Mbps".
pub fn bits(bytes_per_sec: f64) -> String {
    let bits = bytes_per_sec * 8.0;
    if bits >= 1e9 {
        format!("{} Gbps", trimmed(bits / 1e9, 2))
    } else if bits >= 1e6 {
        format!("{} Mbps", trimmed(bits / 1e6, 1))
    } else {
        format!("{} Kbps", number(bits / 1e3, 0))
    }
}

/// The per-process network column always uses Mbps.
pub fn mbps(bytes_per_sec: f64) -> String {
    let m = bytes_per_sec * 8.0 / 1e6;
    let shown = if m < 0.05 { "0".to_string() } else { number(m, 1) };
    format!("{shown} Mbps")
}

/// Turkish writes the sign first: %12 / 12%.
pub fn percent(value: f64, decimals: usize) -> String {
    let n = number(value, decimals);
    if english() { format!("{n}%") } else { format!("%{n}") }
}

pub fn watts(value: f64) -> String {
    format!("{} W", number(value, if value < 10.0 { 2 } else { 1 }))
}

/// Up time in Task Manager's d:hh:mm:ss form.
pub fn uptime(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}:{:02}:{:02}", s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60)
}

/// CPU time as h:mm:ss.
pub fn cpu_time(ns: u64) -> String {
    let s = ns / 1_000_000_000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// "2 ay önce" / "2 months ago".
pub fn relative(date: SystemTime) -> String {
    let secs = SystemTime::now().duration_since(date).map(|d| d.as_secs()).unwrap_or(0);
    let (n, unit) = match secs {
        0..=59 => return l("az önce", "just now").into(),
        60..=3599 => (secs / 60, 0),
        3600..=86_399 => (secs / 3600, 1),
        86_400..=604_799 => (secs / 86_400, 2),
        604_800..=2_629_799 => (secs / 604_800, 3),
        2_629_800..=31_557_599 => (secs / 2_629_800, 4),
        _ => (secs / 31_557_600, 5),
    };
    let tr = ["dakika", "saat", "gün", "hafta", "ay", "yıl"][unit];
    let en = ["minute", "hour", "day", "week", "month", "year"][unit];
    let s = if n == 1 { "" } else { "s" };
    t!("{n} {tr} önce", "{n} {en}{s} ago")
}

/// Local date and time: "23.12.2026 05:03" / "2026-12-23 05:03".
pub fn date_time(date: SystemTime) -> String {
    let secs = date.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    let (y, mo, d, h, mi) = (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min);
    t!("{d:02}.{mo:02}.{y} {h:02}:{mi:02}", "{y}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

/// "1 item" / "3 items" in English; Turkish doesn't change the noun.
pub fn items(n: usize, tr: &str, one: &str, many: &str) -> String {
    let number = count(n as u64);
    let noun = if n == 1 { one } else { many };
    t!("{number} {tr}", "{number} {noun}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::set_english;

    // One test, because the language is a process-wide setting and tests run in parallel.
    #[test]
    fn formats_in_both_languages() {
        set_english(false);
        assert_eq!(file_size(473_500_000), "473,5 MB");
        assert_eq!(file_size(20_850_000_000), "20,85 GB");
        assert_eq!(file_size(0), "0 bayt");
        assert_eq!(memory(8 * 1024 * 1024 * 1024), "8 GB");
        assert_eq!(memory_mb(1_610_612_736), "1.536,0 MB");
        assert_eq!(percent(12.4, 0), "%12");
        assert_eq!(number(-1234.5, 1), "-1.234,5");
        assert_eq!(number(-0.01, 1), "0,0");
        assert_eq!(rate_mb(3_400_000.0), "3,4 MB/sn");
        assert_eq!(items(1, "öğe", "item", "items"), "1 öğe");
        set_english(true);
        assert_eq!(file_size(10_280_000_000), "10.28 GB");
        assert_eq!(memory_mb(1_610_612_736), "1,536.0 MB");
        assert_eq!(percent(9.0, 0), "9%");
        assert_eq!(bits(150_000.0), "1.2 Mbps");
        assert_eq!(items(1, "öğe", "item", "items"), "1 item");
        assert_eq!(items(1200, "öğe", "item", "items"), "1,200 items");
        assert_eq!(relative(SystemTime::now() - Duration::from_secs(2 * 2_629_800 + 60)), "2 months ago");
        assert_eq!(uptime(Duration::from_secs(161_285)), "1:20:48:05");
        assert_eq!(cpu_time(3_725_000_000_000), "1:02:05");
        set_english(false);
    }
}
