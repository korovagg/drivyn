//! Parser for `winget upgrade` progress output.
//!
//! Winget prints localized status lines plus an in-place progress bar (carriage-return updates on
//! a console, plain lines when redirected) such as:
//!
//! ```text
//! Downloading https://example.invalid/app.exe
//!   ███████████████░░░░░░░░░░░░░░░░░  5.1 MB / 12.0 MB
//! Successfully verified installer hash
//! Starting package install...
//! Successfully installed
//! ```
//!
//! The parser is defensive: percentages are read from any `NN%` token and from `X MB / Y MB`
//! fractions, stage transitions from a few localized-independent English phrases. When the text is
//! localized differently (or winget changes its output), the parser simply yields no updates and
//! the UI keeps showing the phase-level progress.

use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WingetStage {
    Downloading,
    Verifying,
    Installing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WingetProgress {
    pub stage: WingetStage,
    pub percent: Option<u8>,
}

#[derive(Debug, Default)]
pub struct ProgressParser {
    stage: Option<WingetStage>,
    last: Option<WingetProgress>,
}

fn percent_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)(\d{1,3})\s*%").expect("percent regex"))
}

fn size_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(\d+(?:[.,]\d+)?)\s*(B|KB|MB|GB)\s*/\s*(\d+(?:[.,]\d+)?)\s*(B|KB|MB|GB)")
            .expect("size regex")
    })
}

fn unit_scale(unit: &str) -> f64 {
    match unit.to_ascii_uppercase().as_str() {
        "GB" => 1024.0 * 1024.0 * 1024.0,
        "MB" => 1024.0 * 1024.0,
        "KB" => 1024.0,
        _ => 1.0,
    }
}

/// Extracts a 0..=100 percent from a `NN%` token or a `X MB / Y MB` fraction.
pub fn parse_percent(line: &str) -> Option<u8> {
    if let Some(caps) = percent_regex().captures(line) {
        if let Ok(value) = caps[1].parse::<u32>() {
            return Some(value.min(100) as u8);
        }
    }
    let caps = size_regex().captures(line)?;
    let done: f64 = caps[1].replace(',', ".").parse().ok()?;
    let total: f64 = caps[3].replace(',', ".").parse().ok()?;
    let total_bytes = total * unit_scale(&caps[4]);
    let done_bytes = done * unit_scale(&caps[2]);
    if total_bytes <= 0.0 || done_bytes < 0.0 {
        return None;
    }
    let percent = ((done_bytes / total_bytes) * 100.0)
        .floor()
        .clamp(0.0, 100.0);
    Some(percent as u8)
}

/// True for lines that are only an in-place progress bar and should not clutter the log.
pub fn looks_like_progress(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed
        .chars()
        .any(|ch| matches!(ch, '█' | '▓' | '▒' | '░' | '━' | '─'))
    {
        return true;
    }
    if size_regex().is_match(trimmed) {
        return true;
    }
    if let Some(caps) = percent_regex().captures(trimmed) {
        // Short lines like "42%" or "  42 %" (possibly with ANSI cursor codes) are progress.
        let rest = trimmed.replace(&caps[0], "");
        let cleaned: String = rest
            .chars()
            .filter(|ch| !ch.is_whitespace() && !ch.is_control())
            .collect();
        return cleaned.is_empty() || cleaned.chars().all(|ch| ch.is_ascii_punctuation());
    }
    false
}

fn stage_hint(lower: &str) -> Option<WingetStage> {
    if lower.contains("successfully installed")
        || lower.contains("installed successfully")
        || lower.contains("starting package install")
        || lower.contains("starting install")
        || lower.contains("installer launched")
    {
        Some(WingetStage::Installing)
    } else if lower.contains("successfully verified installer")
        || lower.contains("verified installer hash")
        || lower.contains("verifying installer")
    {
        Some(WingetStage::Verifying)
    } else if lower.contains("downloading") || lower.contains("download") {
        Some(WingetStage::Downloading)
    } else {
        None
    }
}

impl ProgressParser {
    /// Feeds one output line and returns an update when the displayed stage or percentage
    /// changed. Returns `None` for unrelated lines and duplicate states.
    pub fn feed(&mut self, line: &str) -> Option<WingetProgress> {
        let lower = line.to_ascii_lowercase();
        let hinted = stage_hint(&lower);
        let raw_percent = parse_percent(line);
        let completed =
            lower.contains("successfully installed") || lower.contains("installed successfully");
        if let Some(stage) = hinted {
            self.stage = Some(stage);
        }
        if self.stage.is_none() {
            // A bare percentage line before any recognised header usually belongs to downloading.
            if raw_percent.is_some() {
                self.stage = Some(WingetStage::Downloading);
            } else {
                return None;
            }
        }
        let stage = self.stage?;
        let percent = if completed {
            Some(100)
        } else if raw_percent.is_some() {
            raw_percent
        } else {
            // Keep the last known percentage within the same stage when a text-only line arrives.
            match self.last {
                Some(last) if last.stage == stage => last.percent,
                _ => None,
            }
        };
        if let Some(last) = self.last {
            if last.stage == stage && last.percent == percent {
                return None;
            }
        }
        let progress = WingetProgress { stage, percent };
        self.last = Some(progress);
        Some(progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_percentages_and_size_fractions() {
        assert_eq!(parse_percent("  42%"), Some(42));
        assert_eq!(parse_percent("Downloading ... 100%"), Some(100));
        assert_eq!(parse_percent("150%"), Some(100));
        assert_eq!(parse_percent("  5.0 MB / 10.0 MB"), Some(50));
        assert_eq!(parse_percent("512 KB / 1 MB"), Some(50));
        assert_eq!(parse_percent("1,5 GB / 3 GB"), Some(50));
        assert_eq!(parse_percent("no progress here"), None);
        assert_eq!(parse_percent("0 MB / 0 MB"), None);
    }

    #[test]
    fn progress_lines_are_detected_but_status_text_is_not() {
        assert!(looks_like_progress("  ███████░░░░  42%"));
        assert!(looks_like_progress("42%"));
        assert!(looks_like_progress("  5.0 MB / 10.0 MB"));
        assert!(!looks_like_progress(
            "Downloading https://example.invalid/app.exe"
        ));
        assert!(!looks_like_progress("Installer failed with exit code: 6"));
        assert!(!looks_like_progress("42% of the installer failed"));
    }

    #[test]
    fn parser_tracks_stages_and_emits_only_changes() {
        let mut parser = ProgressParser::default();
        assert_eq!(parser.feed("Found App [Vendor.App] Version 1.0"), None);
        assert_eq!(
            parser.feed("Downloading https://example.invalid/app.exe"),
            Some(WingetProgress {
                stage: WingetStage::Downloading,
                percent: None,
            })
        );
        assert_eq!(
            parser.feed("  10%"),
            Some(WingetProgress {
                stage: WingetStage::Downloading,
                percent: Some(10),
            })
        );
        assert_eq!(parser.feed("  10%"), None);
        assert_eq!(
            parser.feed("  2.0 MB / 10.0 MB"),
            Some(WingetProgress {
                stage: WingetStage::Downloading,
                percent: Some(20),
            })
        );
        assert_eq!(
            parser.feed("Successfully verified installer hash"),
            Some(WingetProgress {
                stage: WingetStage::Verifying,
                percent: None,
            })
        );
        assert_eq!(
            parser.feed("Starting package install..."),
            Some(WingetProgress {
                stage: WingetStage::Installing,
                percent: None,
            })
        );
        assert_eq!(
            parser.feed("Successfully installed"),
            Some(WingetProgress {
                stage: WingetStage::Installing,
                percent: Some(100),
            })
        );
        assert_eq!(parser.feed("Successfully installed"), None);
    }

    #[test]
    fn bare_percent_without_header_is_assumed_downloading() {
        let mut parser = ProgressParser::default();
        assert_eq!(
            parser.feed("  55%"),
            Some(WingetProgress {
                stage: WingetStage::Downloading,
                percent: Some(55),
            })
        );
    }
}
