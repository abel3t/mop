use std::time::{Duration, SystemTime};

/// A file name printed to a terminal or a log cannot move the cursor, change colours or start a
/// line of its own.
pub fn printable(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let e: Vec<char> = if c.is_control() {
                c.escape_default().collect()
            } else {
                vec![c]
            };
            e
        })
        .collect()
}

/// In decimal units (1 GB = 1000³ bytes), as Finder counts.
pub fn fmt_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.split('(').next().unwrap_or(s);
    let s: String = s.split_whitespace().collect();
    let num_end = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let num: f64 = s[..num_end].parse().ok()?;
    let unit = s[num_end..].trim().to_ascii_uppercase();
    let unit = unit.trim_end_matches('B').trim_end_matches('I');
    let mult = match unit {
        "" => 1.0,
        "K" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        _ => return None,
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a size a tool printed: saturates past u64, never negative"
    )]
    Some((num * mult).max(0.0) as u64)
}

pub fn age_days(t: SystemTime) -> u64 {
    SystemTime::now()
        .duration_since(t)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0)
}

pub fn fmt_age(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return "—".into() };
    let d = age_days(t);
    match d {
        0 => "today".into(),
        1..=29 => format!("{d}d ago"),
        30..=364 => format!("{}mo ago", d / 30),
        _ => format!("{}y ago", d / 365),
    }
}

pub fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    let dt = chrono::DateTime::parse_from_rfc3339(s).ok()?;
    let secs = u64::try_from(dt.timestamp()).ok()?; // before 1970: not a date we use
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

pub fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn truncate(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let total: usize = s.chars().map(|c| c.width().unwrap_or(0)).sum();
    if total <= width {
        return s.to_string();
    }
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

pub fn pad(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    let t = truncate(s, width);
    let w = t.width();
    format!("{t}{}", " ".repeat(width.saturating_sub(w)))
}

pub fn pad_left(s: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthStr;
    let t = truncate(s, width);
    let w = t.width();
    format!("{}{t}", " ".repeat(width.saturating_sub(w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_names_cannot_steer_the_terminal() {
        assert_eq!(printable("a\tb\nc\u{1b}[2Jd"), "a\\tb\\nc\\u{1b}[2Jd");
        assert_eq!(printable("Café · ok"), "Café · ok");
    }

    #[test]
    fn parses_sizes() {
        assert_eq!(parse_size("67.7MB"), Some(67_700_000));
        assert_eq!(parse_size("800MB (66%)"), Some(800_000_000));
        assert_eq!(parse_size("1.2GB"), Some(1_200_000_000));
        assert_eq!(parse_size("12 kB"), Some(12_000));
        assert_eq!(parse_size("0B"), Some(0));
        assert_eq!(parse_size("abc"), None);
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(fmt_size(999), "999 B");
        assert_eq!(fmt_size(12_000_000_000), "12.0 GB");
        assert_eq!(fmt_size(234_000_000), "234 MB");
    }

    #[test]
    fn normalizes() {
        assert_eq!(norm("Visual Studio Code"), norm("visual-studio-code"));
    }
}
