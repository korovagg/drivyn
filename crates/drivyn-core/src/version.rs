//! Version helpers shared by the vendor adapters.

use std::cmp::Ordering;

/// Parses the leading dotted numeric part of a version string.
/// `"32.0.101.9261 WHQL Certified"` → `[32, 0, 101, 9261]`.
pub fn parse_numeric_version(text: &str) -> Option<Vec<u64>> {
    let trimmed = text.trim();
    let prefix: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let prefix = prefix.trim_end_matches('.');
    if prefix.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in prefix.split('.') {
        if part.is_empty() {
            return None;
        }
        parts.push(part.parse::<u64>().ok()?);
    }
    Some(parts)
}

/// Compares two dotted numeric versions component by component, zero-padding the shorter one.
pub fn compare_numeric(left: &str, right: &str) -> Option<Ordering> {
    let mut a = parse_numeric_version(left)?;
    let mut b = parse_numeric_version(right)?;
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    Some(a.cmp(&b))
}

/// True when `available` is a strictly newer dotted numeric version than `installed`.
pub fn is_newer(available: &str, installed: &str) -> bool {
    matches!(
        compare_numeric(available, installed),
        Some(Ordering::Greater)
    )
}

/// True when `installed` is the same as or newer than `available` (dotted numeric versions).
/// Used to verify after an installer ran that the offered version is really in place;
/// non-numeric values never satisfy the check.
pub fn satisfies_version(installed: &str, available: &str) -> bool {
    matches!(
        compare_numeric(installed, available),
        Some(Ordering::Equal | Ordering::Greater)
    )
}

/// Parses sizes like `"895.77 MB"` (as returned by NVIDIA) into bytes.
pub fn parse_decimal_size(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let value: f64 = parts.next()?.parse().ok()?;
    let unit = parts.next()?.to_ascii_uppercase();
    let multiplier = match unit.as_str() {
        "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    if value < 0.0 {
        return None;
    }
    Some((value * multiplier) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotted_versions_and_ignores_suffixes() {
        assert_eq!(
            parse_numeric_version("32.0.101.9261 WHQL Certified"),
            Some(vec![32, 0, 101, 9261])
        );
        assert_eq!(
            parse_numeric_version("8.11.26.148"),
            Some(vec![8, 11, 26, 148])
        );
        assert_eq!(
            parse_numeric_version(" 24.90.0.3 "),
            Some(vec![24, 90, 0, 3])
        );
        assert_eq!(parse_numeric_version("no version"), None);
        assert_eq!(parse_numeric_version(""), None);
    }

    #[test]
    fn compares_versions_numerically_not_lexicographically() {
        assert!(is_newer("24.90.0.3", "24.8.0.1"));
        assert!(is_newer("8.11.26.148", "8.9.28.1124"));
        assert!(is_newer("32.0.101.9261", "32.0.101.7095"));
        assert!(!is_newer("24.90.0.3", "24.90.0.3"));
        assert!(!is_newer("24.80.0.0", "24.90.0.3"));
    }

    #[test]
    fn zero_pads_missing_components() {
        assert_eq!(compare_numeric("8.1", "8.1.0.0"), Some(Ordering::Equal));
        assert!(is_newer("8.1.0.1", "8.1"));
    }

    #[test]
    fn installed_version_satisfies_the_offered_one() {
        assert!(satisfies_version("8.11.26.148", "8.11.26.148"));
        assert!(satisfies_version("8.11.26.149", "8.11.26.148"));
        assert!(satisfies_version("8.11.26.148", "8.11"));
        assert!(!satisfies_version("7.09.23.2230", "8.11.26.148"));
        assert!(!satisfies_version("unknown", "8.11.26.148"));
        assert!(!satisfies_version("8.11.26.148", "unknown"));
    }

    #[test]
    fn non_numeric_versions_never_compare_as_newer() {
        assert!(!is_newer("unknown", "1.0"));
        assert!(!is_newer("2.0", "unknown"));
    }

    #[test]
    fn parses_nvidia_sizes() {
        assert_eq!(parse_decimal_size("895.77 MB"), Some(939_282_923)); // 895.77 * 1048576 truncated
        assert_eq!(parse_decimal_size("2 GB"), Some(2 * 1024 * 1024 * 1024));
        assert_eq!(parse_decimal_size("15 junk"), None);
    }
}
