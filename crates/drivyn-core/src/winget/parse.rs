//! Parser for `winget list --upgrade-available` / `winget upgrade` table output.
//!
//! The parser is locale-independent and handles two real-world quirks of winget's table:
//!
//! * Normal rows align with the column starts of the header row (which is derived from the
//!   position of the header tokens, never from their localized text). This also covers rows whose
//!   Name fills the whole column and is separated from the Id by a single space only.
//! * Rows with non-ASCII names can be shifted to the right because winget mis-measures the width
//!   of wide characters. Such rows are re-parsed by splitting the line into cells on runs of two
//!   or more spaces (`Name  Id  Version  Available  [Source]`), reading the cells from the right.
//!
//! Parsing stops at the first line that is neither form (footers like `30 upgrades available.`).

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WingetRow {
    pub name: String,
    pub id: String,
    pub installed_version: Option<String>,
    pub available_version: String,
    pub source: Option<String>,
}

fn is_dash(c: char) -> bool {
    matches!(c, '-' | '─' | '—' | '–')
}

/// True for the `----------------------------------------------------------------` line under the header.
pub fn is_separator_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let dashes = trimmed.chars().filter(|c| is_dash(*c)).count();
    dashes >= 8 && trimmed.chars().all(|c| is_dash(c) || c.is_whitespace())
}

/// Splits a line into cells separated by runs of two or more spaces (or a tab), returning the
/// character index where each cell starts. Single spaces stay inside a cell.
pub fn split_cells_with_positions(line: &str) -> Vec<(usize, String)> {
    let mut cells: Vec<(usize, String)> = Vec::new();
    let mut current = String::new();
    let mut current_start = 0usize;
    let mut pending_spaces = 0usize;
    let mut started = false;

    for (index, ch) in line.chars().enumerate() {
        if ch == ' ' || ch == '\t' {
            if started {
                pending_spaces += 1;
            }
            continue;
        }
        if !started {
            started = true;
            current_start = index;
            pending_spaces = 0;
            current.push(ch);
            continue;
        }
        if pending_spaces >= 2 {
            cells.push((current_start, std::mem::take(&mut current)));
            current_start = index;
        } else if pending_spaces == 1 {
            current.push(' ');
        }
        pending_spaces = 0;
        current.push(ch);
    }
    if !current.is_empty() {
        cells.push((current_start, current));
    }
    cells
}

/// Splits a table row into cells separated by two or more spaces (or a tab).
pub fn split_cells(line: &str) -> Vec<String> {
    split_cells_with_positions(line)
        .into_iter()
        .map(|(_, cell)| cell)
        .collect()
}

/// Column start positions from the table header. Winget pads columns to their widest value, so
/// two adjacent labels can be separated by a single space (for example `Available Source` when
/// the widest available version is only as long as the label). Header labels are whitespace
/// tokens; if a localized label contains spaces, fall back to splitting on runs of two spaces.
fn header_column_starts(header: &str) -> Vec<usize> {
    let mut tokens = Vec::new();
    let mut in_token = false;
    for (index, ch) in header.chars().enumerate() {
        if ch.is_whitespace() {
            in_token = false;
        } else if !in_token {
            tokens.push(index);
            in_token = true;
        }
    }
    if (4..=5).contains(&tokens.len()) {
        return tokens;
    }
    let cells: Vec<usize> = split_cells_with_positions(header)
        .into_iter()
        .map(|(start, _)| start)
        .collect();
    if cells.len() >= 4 {
        cells
    } else {
        Vec::new()
    }
}

fn has_digit(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_digit())
}

fn is_plain_token(text: &str) -> bool {
    !text.is_empty()
        && !text.chars().any(|c| c.is_whitespace())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Package ids are single tokens; besides alphanumerics winget ids may contain `+`, `@` and `~`
/// (for example `Microsoft.VCRedist.2015+.x64`).
fn is_package_id(text: &str) -> bool {
    text.len() >= 2
        && !text.chars().any(|c| c.is_whitespace())
        && text.chars().any(|c| c.is_ascii_alphanumeric())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '@' | '~'))
}

/// `Unknown` is localized by winget ("Неизвестно", "Unbekannt", ...). Versions always contain
/// a digit, so any installed version without digits is treated as unknown.
pub fn normalize_installed_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !has_digit(trimmed) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn validate_row(
    name: &str,
    id: &str,
    installed_raw: &str,
    available: &str,
    source: Option<&str>,
) -> Option<WingetRow> {
    let name = name.trim();
    let id = id.trim();
    let available = available.trim();
    if name.is_empty() || !is_package_id(id) || !has_digit(available) {
        return None;
    }
    if let Some(source) = source {
        if !is_plain_token(source) {
            return None;
        }
    }
    Some(WingetRow {
        name: name.to_string(),
        id: id.to_string(),
        installed_version: normalize_installed_version(installed_raw),
        available_version: available.to_string(),
        source: source.map(str::to_string),
    })
}

/// Parses a row using the character positions of the header cells: the tail columns (Version,
/// Available, Source) sit at fixed positions, while the prefix before the Version column is split
/// at its last whitespace into `Name... Id`. The Id is always a single token, so this also handles
/// names that fill (or overflow by one character) the Name column and touch the Id with a single
/// space. Shifted rows fail validation here and are retried with [`row_from_cells`].
fn row_from_positions(line: &str, starts: &[usize]) -> Option<WingetRow> {
    let cols = starts.len();
    if cols < 4 {
        return None;
    }
    let chars: Vec<char> = line.chars().collect();
    let cell_text = |index: usize| -> String {
        let start = starts[index].min(chars.len());
        let end = if index + 1 < cols {
            starts[index + 1].min(chars.len())
        } else {
            chars.len()
        };
        if start >= end {
            String::new()
        } else {
            chars[start..end]
                .iter()
                .collect::<String>()
                .trim()
                .to_string()
        }
    };

    let installed = cell_text(2);
    let available = cell_text(3);
    let source = if cols >= 5 {
        let value = cell_text(4);
        if value.is_empty() {
            None
        } else {
            Some(value)
        }
    } else {
        None
    };

    let version_start = starts[2].min(chars.len());
    let prefix: String = chars[..version_start].iter().collect();
    let prefix = prefix.trim_end();
    let split = prefix.rfind(char::is_whitespace)?;
    let name = prefix[..split].trim();
    let id = prefix[split..].trim();
    validate_row(name, id, &installed, &available, source.as_deref())
}

/// Parses a row from cells split on runs of two or more spaces, reading from the right.
fn row_from_cells(cells: &[String]) -> Option<WingetRow> {
    let n = cells.len();
    if n < 4 {
        return None;
    }
    if n >= 5 {
        let name = cells[..n - 4].join("  ");
        if let Some(row) = validate_row(
            &name,
            &cells[n - 4],
            &cells[n - 3],
            &cells[n - 2],
            Some(cells[n - 1].as_str()),
        ) {
            return Some(row);
        }
    }
    if n == 4 {
        return validate_row(&cells[0], &cells[1], &cells[2], &cells[3], None);
    }
    None
}

/// Parses the table that follows the separator line. Returns `None` when the text contains no
/// table at all (empty output, error message, ...).
pub fn parse_upgrade_rows(text: &str) -> Option<Vec<WingetRow>> {
    let lines: Vec<&str> = text.lines().collect();
    let separator = lines.iter().position(|line| is_separator_line(line))?;

    // Column start positions come from the header row (the closest non-empty line above the
    // separator). Header text is never interpreted, only the token positions matter.
    let header_starts: Vec<usize> = (0..separator)
        .rev()
        .map(|index| lines[index])
        .find(|line| !line.trim().is_empty())
        .map(header_column_starts)
        .unwrap_or_default();

    let mut rows = Vec::new();
    for line in &lines[separator + 1..] {
        if line.trim().is_empty() {
            if rows.is_empty() {
                continue;
            }
            break;
        }
        let row = if header_starts.is_empty() {
            None
        } else {
            row_from_positions(line, &header_starts)
        }
        .or_else(|| row_from_cells(&split_cells(line)));
        if let Some(row) = row {
            rows.push(row);
        }
    }
    Some(rows)
}

/// One row of `winget list` (the full installed-packages table, without `--upgrade-available`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WingetInstalledRow {
    pub name: String,
    pub id: String,
    pub installed_version: Option<String>,
    pub source: Option<String>,
}

fn non_empty(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// Character positions of the header cells (the closest non-empty line above the separator).
fn header_positions(lines: &[&str], separator: usize) -> Vec<usize> {
    (0..separator)
        .rev()
        .map(|index| lines[index])
        .find(|line| !line.trim().is_empty())
        .map(header_column_starts)
        .unwrap_or_default()
}

/// Parses an installed-packages row by header positions. Layout: `Name  Id  Version  [Available]
///  Source`; `Available` and `Source` may be empty. The Id may contain backslashes
/// (`ARP\Machine\…`, `MSIX\…`), so it is taken as the last token before the Version column.
fn installed_row_from_positions(line: &str, starts: &[usize]) -> Option<WingetInstalledRow> {
    let cols = starts.len();
    if cols < 4 {
        return None;
    }
    let chars: Vec<char> = line.chars().collect();
    let cell_text = |index: usize| -> String {
        let start = starts[index].min(chars.len());
        let end = if index + 1 < cols {
            starts[index + 1].min(chars.len())
        } else {
            chars.len()
        };
        if start >= end {
            String::new()
        } else {
            chars[start..end]
                .iter()
                .collect::<String>()
                .trim()
                .to_string()
        }
    };
    let installed = cell_text(2);
    let source = if cols >= 5 {
        non_empty(cell_text(4))
    } else {
        non_empty(cell_text(3))
    };
    if let Some(value) = &source {
        if !is_plain_token(value) {
            return None;
        }
    }
    let version_start = starts[2].min(chars.len());
    let prefix: String = chars[..version_start].iter().collect();
    let prefix = prefix.trim_end();
    let split = prefix.rfind(char::is_whitespace)?;
    let name = prefix[..split].trim();
    let id = prefix[split..].trim();
    if name.is_empty() || id.len() < 2 || id.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    Some(WingetInstalledRow {
        name: name.to_string(),
        id: id.to_string(),
        installed_version: normalize_installed_version(&installed),
        source,
    })
}

/// Fallback for misaligned installed rows: `Name…  Id  Version  Source` (the Source is a known
/// plain token, `Available` is empty and therefore absent from the cell list).
fn installed_row_from_cells(cells: &[String]) -> Option<WingetInstalledRow> {
    let n = cells.len();
    if n < 4 {
        return None;
    }
    let source = cells[n - 1].as_str();
    if !is_plain_token(source) {
        return None;
    }
    let id = cells[n - 3].trim();
    if id.len() < 2 {
        return None;
    }
    let name = cells[..n - 3].join("  ");
    if name.trim().is_empty() {
        return None;
    }
    Some(WingetInstalledRow {
        name: name.trim().to_string(),
        id: id.to_string(),
        installed_version: normalize_installed_version(&cells[n - 2]),
        source: Some(source.to_string()),
    })
}

/// Parses the installed-packages table printed by `winget list` (all installed packages, with
/// an optional Available column and a Source column that is filled only for known sources).
/// Returns `None` when there is no table in the text.
pub fn parse_installed_rows(text: &str) -> Option<Vec<WingetInstalledRow>> {
    let lines: Vec<&str> = text.lines().collect();
    let separator = lines.iter().position(|line| is_separator_line(line))?;
    let starts = header_positions(&lines, separator);
    let mut rows = Vec::new();
    for line in &lines[separator + 1..] {
        if line.trim().is_empty() {
            if rows.is_empty() {
                continue;
            }
            break;
        }
        let row = if starts.is_empty() {
            None
        } else {
            installed_row_from_positions(line, &starts)
        }
        .or_else(|| installed_row_from_cells(&split_cells(line)));
        if let Some(row) = row {
            rows.push(row);
        }
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_RU_CAPTURE: &str = include_str!("../../tests/fixtures/winget-list-ru.txt");
    const INSTALLED_FIXTURE: &str = include_str!("../../tests/fixtures/winget-list-installed.txt");

    /// Renders an aligned winget-style table (columns padded to their widest cell + 2 spaces).
    fn render_table(header: &[&str], rows: &[&[&str]]) -> String {
        let cols = header.len();
        let mut widths: Vec<usize> = header.iter().map(|cell| cell.chars().count()).collect();
        for row in rows {
            for (index, cell) in row.iter().enumerate().take(cols) {
                widths[index] = widths[index].max(cell.chars().count());
            }
        }
        let format_row = |cells: &[&str]| -> String {
            let mut line = String::new();
            for (index, width) in widths.iter().enumerate() {
                let cell = cells.get(index).copied().unwrap_or("");
                line.push_str(cell);
                if index + 1 < cols {
                    let pad = (width + 2).saturating_sub(cell.chars().count());
                    line.push_str(&" ".repeat(pad));
                }
            }
            line.trim_end().to_string()
        };
        let mut out = String::new();
        out.push_str(&format_row(header));
        out.push('\n');
        let total: usize = widths
            .iter()
            .map(|width| width + 2)
            .sum::<usize>()
            .saturating_sub(2)
            .max(20);
        out.push_str(&"-".repeat(total));
        out.push('\n');
        for row in rows {
            out.push_str(&format_row(row));
            out.push('\n');
        }
        out
    }

    #[test]
    fn splits_cells_on_two_or_more_spaces() {
        assert_eq!(
            split_cells("7-Zip 24.09 (x64)      7zip.7zip      24.09   25.01   winget"),
            vec!["7-Zip 24.09 (x64)", "7zip.7zip", "24.09", "25.01", "winget"]
        );
        assert_eq!(
            split_cells("   Mozilla Firefox    Mozilla.Firefox  1.0  2.0  winget  "),
            vec!["Mozilla Firefox", "Mozilla.Firefox", "1.0", "2.0", "winget"]
        );
    }

    #[test]
    fn split_cells_reports_character_positions() {
        let cells = split_cells_with_positions("Имя      ИД     Версия");
        assert_eq!(
            cells,
            vec![
                (0, "Имя".to_string()),
                (9, "ИД".to_string()),
                (16, "Версия".to_string())
            ]
        );
    }

    #[test]
    fn detects_separator_lines() {
        assert!(is_separator_line(
            "------------------------------------------------------------"
        ));
        assert!(is_separator_line(
            "  ----------------------------------------  "
        ));
        assert!(!is_separator_line(
            "7-Zip 24.09 (x64)  7zip.7zip  24.09  25.01  winget"
        ));
        assert!(!is_separator_line("---"));
        assert!(!is_separator_line(""));
    }

    #[test]
    fn parses_real_winget_capture_including_full_width_and_shifted_rows_and_footer() {
        let rows = parse_upgrade_rows(REAL_RU_CAPTURE).expect("table must be found");
        assert_eq!(
            rows.len(),
            30,
            "all rows must be parsed and footer lines ignored"
        );

        let first = &rows[0];
        assert_eq!(first.name, "Antigravity 2.42.0");
        assert_eq!(first.id, "Google.Antigravity");
        assert_eq!(first.installed_version.as_deref(), Some("2.42.0"));
        assert_eq!(first.available_version, "2.43.1");
        assert_eq!(first.source.as_deref(), Some("winget"));

        // Name fills the whole column: separated from the Id by a single space.
        let vcredist = rows
            .iter()
            .find(|r| r.id == "Microsoft.VCRedist.2015+.x64")
            .expect("full-width name row must parse");
        assert_eq!(
            vcredist.name,
            "Microsoft Visual C++ v14 Redistributable (x64) - 14.52.37025"
        );
        assert_eq!(vcredist.installed_version.as_deref(), Some("14.52.37025.0"));
        assert_eq!(vcredist.available_version, "14.52.37029.0");

        // Cyrillic name: winget shifted the row to the right; the cell fallback handles it.
        let physx = rows
            .iter()
            .find(|r| r.id == "Nvidia.PhysX")
            .expect("PhysX row");
        assert_eq!(
            physx.name,
            "NVIDIA Системное программное обеспечение PhysX 9.23.1019"
        );
        assert_eq!(physx.installed_version.as_deref(), Some("9.23.1019"));
        assert_eq!(physx.available_version, "9.26.0703");
        assert_eq!(physx.source.as_deref(), Some("winget"));

        let last = rows.last().unwrap();
        assert_eq!(last.id, "AntibodySoftware.WizTree");
        assert_eq!(last.available_version, "4.35");

        // Footer lines never become rows.
        assert!(rows.iter().all(|r| !r.name.contains("upgrades available")));
    }

    #[test]
    fn parses_localized_header_without_knowing_the_language() {
        let text = render_table(
            &["Имя", "ИД", "Версия", "Доступно", "Источник"],
            &[
                &["7-Zip 24.09 (x64)", "7zip.7zip", "24.09", "25.01", "winget"],
                &[
                    "Яндекс Браузер",
                    "Yandex.Browser",
                    "24.10.0",
                    "24.12.0",
                    "winget",
                ],
            ],
        ) + "Доступно обновлений: 2.\n";
        let rows = parse_upgrade_rows(&text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].name, "Яндекс Браузер");
        assert_eq!(rows[1].id, "Yandex.Browser");
        assert_eq!(rows[1].available_version, "24.12.0");
    }

    #[test]
    fn unknown_installed_version_is_none_for_any_locale() {
        let text = render_table(
            &["Name", "Id", "Version", "Available", "Source"],
            &[
                &["Some App", "Vendor.SomeApp", "Unknown", "2.0.0", "winget"],
                &["Other App", "Vendor.Other", "Неизвестно", "3.1.0", "winget"],
            ],
        );
        let rows = parse_upgrade_rows(&text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].installed_version, None);
        assert_eq!(rows[1].installed_version, None);
        assert_eq!(rows[0].available_version, "2.0.0");
    }

    #[test]
    fn table_without_source_column_is_supported() {
        let text = render_table(
            &["Name", "Id", "Version", "Available"],
            &[&["7-Zip 24.09 (x64)", "7zip.7zip", "24.09", "25.01"]],
        );
        let rows = parse_upgrade_rows(&text).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source, None);
        assert_eq!(rows[0].id, "7zip.7zip");
    }

    #[test]
    fn name_with_double_spaces_is_supported() {
        let text = render_table(
            &["Name", "Id", "Version", "Available", "Source"],
            &[&[
                "Visual  Studio  Code 1.0",
                "Microsoft.VSCode",
                "1.0.0",
                "1.2.0",
                "winget",
            ]],
        );
        let rows = parse_upgrade_rows(&text).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Visual  Studio  Code 1.0");
        assert_eq!(rows[0].id, "Microsoft.VSCode");
    }

    #[test]
    fn shifted_row_with_double_spaces_in_name_falls_back_to_cells() {
        // No usable header alignment: only the cell parser can succeed.
        let text = "X\n----------\nVisual  Studio  Code 1.0    Microsoft.VSCode    1.0.0    1.2.0    winget\n";
        let rows = parse_upgrade_rows(text).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Visual  Studio  Code 1.0");
        assert_eq!(rows[0].id, "Microsoft.VSCode");
    }

    #[test]
    fn misaligned_row_after_aligned_rows_falls_back_to_cells() {
        let header = "Name                 Id                  Version   Available  Source\n";
        let separator =
            "--------------------------------------------------------------------------\n";
        let normal = "7-Zip 24.09 (x64)    7zip.7zip           24.09     25.01      winget\n";
        // Shifted far to the right, as if the renderer mis-measured wide characters.
        let shifted = "NVIDIA PhysX 9.0                     Nvidia.PhysX                       9.0           9.1           winget\n";
        let text = format!("{header}{separator}{normal}{shifted}");
        let rows = parse_upgrade_rows(&text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "7zip.7zip");
        assert_eq!(rows[1].name, "NVIDIA PhysX 9.0");
        assert_eq!(rows[1].id, "Nvidia.PhysX");
        assert_eq!(rows[1].available_version, "9.1");
        assert_eq!(rows[1].source.as_deref(), Some("winget"));
    }

    #[test]
    fn empty_or_error_output_has_no_table() {
        assert!(parse_upgrade_rows("").is_none());
        assert!(
            parse_upgrade_rows("No installed package found matching input criteria.\n").is_none()
        );
        assert!(parse_upgrade_rows("Имя  ИД  Версия\n").is_none());
    }

    #[test]
    fn table_without_rows_is_some_empty() {
        let text = render_table(&["Name", "Id", "Version", "Available", "Source"], &[])
            + "30 upgrades available.\n";
        assert_eq!(parse_upgrade_rows(&text), Some(vec![]));
    }

    #[test]
    fn parses_compact_table_with_single_space_between_header_columns() {
        let header = "Name                Id                          Version Available Source\n";
        let separator =
            "------------------------------------------------------------------------\n";
        let rows_text = concat!(
            "Epic Games Launcher EpicGames.EpicGamesLauncher 0.139.0 1.3.210.0 winget\n",
            "FFmpeg              Gyan.FFmpeg                 9.0.1   9.1       winget\n",
            "OBS Studio          OBSProject.OBSStudio        33.0.1  33.0.3    winget\n",
            "RipGrep MSVC        BurntSushi.ripgrep.MSVC     15.2.0  16.0.0    winget\n",
        );
        let text = format!("{header}{separator}{rows_text}");

        let upgrades = parse_upgrade_rows(&text).expect("upgrade table");
        assert_eq!(upgrades.len(), 4);
        assert_eq!(upgrades[0].name, "Epic Games Launcher");
        assert_eq!(upgrades[0].id, "EpicGames.EpicGamesLauncher");
        assert_eq!(upgrades[0].installed_version.as_deref(), Some("0.139.0"));
        assert_eq!(upgrades[0].available_version, "1.3.210.0");
        assert_eq!(upgrades[0].source.as_deref(), Some("winget"));
        assert_eq!(upgrades[3].id, "BurntSushi.ripgrep.MSVC");
        assert_eq!(upgrades[3].available_version, "16.0.0");

        let installed = parse_installed_rows(&text).expect("installed table");
        assert_eq!(installed.len(), 4);
        assert_eq!(installed[0].source.as_deref(), Some("winget"));
        assert_eq!(installed[1].id, "Gyan.FFmpeg");
        assert_eq!(installed[1].installed_version.as_deref(), Some("9.0.1"));
    }

    #[test]
    fn installed_version_normalization() {
        assert_eq!(normalize_installed_version(" 1.2.3 "), Some("1.2.3".into()));
        assert_eq!(normalize_installed_version("Unknown"), None);
        assert_eq!(normalize_installed_version("Неизвестно"), None);
        assert_eq!(normalize_installed_version(""), None);
    }

    #[test]
    fn parses_real_installed_list_fixture() {
        let rows = parse_installed_rows(INSTALLED_FIXTURE).expect("installed table must be found");
        // 43 data rows: 40 leading winget-source packages + 4 notable ones (7zip? no: PhysX, WizTree, …).
        assert_eq!(rows.len(), INSTALLED_FIXTURE.lines().count() - 2);

        let first = &rows[0];
        assert_eq!(first.name, "Antigravity 2.42.0");
        assert_eq!(first.id, "Google.Antigravity");
        assert_eq!(first.installed_version.as_deref(), Some("2.42.0"));
        assert_eq!(first.source.as_deref(), Some("winget"));

        let app_installer = rows
            .iter()
            .find(|r| r.id == "Microsoft.AppInstaller")
            .expect("App Installer row");
        assert_eq!(
            app_installer.installed_version.as_deref(),
            Some("1.30.319.0")
        );
        assert_eq!(app_installer.source.as_deref(), Some("winget"));

        let wiztree = rows
            .iter()
            .find(|r| r.id == "AntibodySoftware.WizTree")
            .expect("WizTree row");
        assert_eq!(wiztree.name, "WizTree v4.35");
        assert_eq!(wiztree.installed_version.as_deref(), Some("4.35"));
        assert_eq!(wiztree.source.as_deref(), Some("winget"));

        let physx = rows
            .iter()
            .find(|r| r.id == "Nvidia.PhysX")
            .expect("PhysX row");
        assert_eq!(
            physx.name,
            "NVIDIA Системное программное обеспечение PhysX 9.23.1019"
        );
        assert_eq!(physx.installed_version.as_deref(), Some("9.23.1019"));
    }

    #[test]
    fn installed_rows_keep_foreign_ids_and_empty_sources() {
        let text = concat!(
            "Name                     Id                                     Version    Available     Source\n",
            "---------------------------------------------------------------------------------------------------\n",
            "Steam                    Valve.Steam                            1.0                      winget\n",
            "Some Tool                ARP\\Machine\\X86\\SomeTool                2.5                                    \n",
            "Store App                MSIX\\Vendor.App_1.0_x64__abc            1.0.0                                  \n",
        );
        let rows = parse_installed_rows(text).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].id, r"ARP\Machine\X86\SomeTool");
        assert_eq!(rows[1].source, None);
        assert_eq!(rows[1].installed_version.as_deref(), Some("2.5"));
        assert_eq!(rows[2].source, None);
    }

    #[test]
    fn installed_parse_returns_none_without_table() {
        assert!(
            parse_installed_rows("No installed package found matching input criteria.\n").is_none()
        );
        assert!(parse_installed_rows("").is_none());
    }
}
