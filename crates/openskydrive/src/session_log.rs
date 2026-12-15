//! A plain-text record of each live session, kept on this Mac.
//!
//! One file per session under `~/Library/Logs/OpenSkyDrive`. It holds what was said, which
//! commands ran and how each batch ended, so a session can be understood afterwards. Text the
//! model typed is recorded only as a length, and pictures and audio are never written.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// How many session files are kept; older ones are deleted when a session starts.
const FILES_KEPT: usize = 30;
/// Longest detail written for one entry, in characters.
const MAX_DETAIL_CHARS: usize = 2000;
const PREFIX: &str = "session-";
const SUFFIX: &str = ".log";

static CURRENT: OnceLock<SessionLog> = OnceLock::new();

struct SessionLog {
    file: Mutex<File>,
    started: Instant,
}

/// The folder session files live in, or `None` when the home folder is unknown.
pub fn directory() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| Path::new(&home).join("Library/Logs/OpenSkyDrive"))
}

/// Starts this session's file and removes the oldest files beyond the limit. Returns the
/// file's path.
///
/// # Errors
/// Returns an error when the folder or the file cannot be created.
pub fn start() -> std::io::Result<PathBuf> {
    let directory = directory().ok_or_else(|| std::io::Error::other("the home folder is unknown"))?;
    std::fs::create_dir_all(&directory)?;
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
    let path = directory.join(format!("{PREFIX}{}{SUFFIX}", utc_stamp(seconds)));
    let file = open_private(&path)?;
    for name in files_to_prune(&session_files(&directory), FILES_KEPT) {
        // An old file that cannot be removed only costs disk space.
        let _ = std::fs::remove_file(directory.join(name));
    }
    // Set once per process; a second call keeps writing to the first file.
    let _ = CURRENT.set(SessionLog { file: Mutex::new(file), started: Instant::now() });
    Ok(path)
}

/// Appends one entry to the session file. Does nothing when no session file is open.
pub fn record(kind: &str, detail: &str) {
    let Some(log) = CURRENT.get() else { return };
    let line = format_entry(log.started.elapsed().as_secs_f64(), kind, detail);
    if let Ok(mut file) = log.file.lock() {
        // A full disk must not stop the session; the entry is simply lost.
        let _ = file.write_all(line.as_bytes());
    }
}

/// The names of the session files in `directory`, newest first.
pub fn session_files(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.starts_with(PREFIX) && name.ends_with(SUFFIX))
                .collect()
        })
        .unwrap_or_default();
    // The timestamp in the name sorts by time.
    names.sort_unstable_by(|left, right| right.cmp(left));
    names
}

/// Creates the file readable by its owner only: it holds what was said in the session.
fn open_private(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().create(true).append(true).mode(0o600).open(path)
}

/// Of `names` sorted newest first, the ones beyond the newest `keep`.
fn files_to_prune(names: &[String], keep: usize) -> &[String] {
    names.get(keep..).unwrap_or_default()
}

/// One line of the file: seconds since the session started, the kind of entry, the detail.
/// Control characters are replaced so one entry is always one line.
fn format_entry(elapsed_seconds: f64, kind: &str, detail: &str) -> String {
    let detail: String = detail
        .chars()
        .take(MAX_DETAIL_CHARS)
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect();
    format!("{elapsed_seconds:9.3}  {kind:<10} {}\n", detail.trim_end())
}

/// `YYYYMMDD-HHMMSSZ` for a number of seconds since 1970, in UTC.
fn utc_stamp(seconds: u64) -> String {
    let days = seconds / 86_400;
    let rest = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}Z", rest / 3600, rest % 3600 / 60, rest % 60)
}

/// The calendar date of a day count since 1970-01-01 (proleptic Gregorian calendar).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    // Shift the epoch to 0000-03-01 so leap days fall at the end of each 400-year cycle.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc_calendar_dates() {
        assert_eq!(utc_stamp(0), "19700101-000000Z");
        assert_eq!(utc_stamp(951_782_400), "20000229-000000Z");
        assert_eq!(utc_stamp(1_797_379_199), "20261215-235959Z");
        assert_eq!(utc_stamp(1_797_379_200), "20261216-000000Z");
    }

    #[test]
    fn an_entry_is_always_one_line() {
        let line = format_entry(1.5, "you", "open\nSafari\u{1b}[2J");
        assert_eq!(line, "    1.500  you        open Safari [2J\n");
        assert_eq!(line.matches('\n').count(), 1);
    }

    #[test]
    fn long_details_are_cut() {
        let line = format_entry(0.0, "note", &"x".repeat(MAX_DETAIL_CHARS + 50));
        assert_eq!(line.chars().filter(|character| *character == 'x').count(), MAX_DETAIL_CHARS);
    }

    #[test]
    fn only_files_beyond_the_limit_are_pruned() {
        let names: Vec<String> = ["c", "b", "a"].iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(files_to_prune(&names, 2), ["a".to_owned()]);
        assert!(files_to_prune(&names, 3).is_empty());
        assert!(files_to_prune(&names, 10).is_empty());
    }

    #[test]
    fn recording_without_a_session_does_nothing() {
        record("note", "nothing is open in tests");
    }
}
