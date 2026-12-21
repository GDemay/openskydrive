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
    directory_in(std::env::var_os("HOME").as_deref())
}

fn directory_in(home: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    home.map(Path::new).filter(|home| home.is_absolute()).map(|home| home.join("Library/Logs/OpenSkyDrive"))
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
    let (name, path, file) = create_log_in(&directory, seconds)?;
    prune(&directory, &name, FILES_KEPT);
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

/// Creates a new file readable by its owner only: it holds what was said in the session.
fn open_private(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

/// Creates a unique session file for `seconds` in `directory`, adding a suffix when a file
/// for that second already exists.
fn create_log_in(directory: &Path, seconds: u64) -> std::io::Result<(String, PathBuf, File)> {
    let stamp = utc_stamp(seconds);
    for attempt in 0..1000_u32 {
        let name = if attempt == 0 {
            format!("{PREFIX}{stamp}{SUFFIX}")
        } else {
            format!("{PREFIX}{stamp}_{attempt:03}{SUFFIX}")
        };
        let path = directory.join(&name);
        match open_private(&path) {
            Ok(file) => return Ok((name, path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "too many session logs in one second"))
}

/// Of `names` sorted newest first, the ones beyond the newest `keep`.
fn files_to_prune(names: &[String], keep: usize) -> &[String] {
    names.get(keep..).unwrap_or_default()
}

/// Removes the oldest session files beyond `keep`, never removing `current`.
fn prune(directory: &Path, current: &str, keep: usize) {
    let mut others = session_files(directory);
    others.retain(|name| name != current);
    for name in files_to_prune(&others, keep.saturating_sub(1)) {
        // An old file that cannot be removed only costs disk space.
        let _ = std::fs::remove_file(directory.join(name));
    }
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

    #[test]
    fn leap_days_are_counted_for_2024_and_not_for_2100() {
        // 2024-02-29 00:00:00 UTC and the first moment of March.
        assert_eq!(utc_stamp(1_709_164_800), "20240229-000000Z");
        assert_eq!(utc_stamp(1_709_251_200), "20240301-000000Z");
        // 2100 is not a leap year: Feb 28 is followed by Mar 1.
        assert_eq!(utc_stamp(4_107_456_000), "21000228-000000Z");
        assert_eq!(utc_stamp(4_107_542_400), "21000301-000000Z");
        // 2000 is a leap year (divisible by 400).
        assert_eq!(utc_stamp(951_868_800), "20000301-000000Z");
    }

    #[test]
    fn stamps_roll_over_year_boundaries() {
        assert_eq!(utc_stamp(1_704_067_199), "20231231-235959Z");
        assert_eq!(utc_stamp(1_704_067_200), "20240101-000000Z");
        assert_eq!(utc_stamp(86_399), "19700101-235959Z");
        assert_eq!(utc_stamp(86_400), "19700102-000000Z");
    }

    #[test]
    fn civil_dates_match_known_day_counts() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(59), (1970, 3, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn stamps_sort_in_time_order_as_text() {
        assert!(utc_stamp(1_000_000_000) < utc_stamp(1_700_000_000));
        assert!(utc_stamp(86_399) < utc_stamp(86_400));
    }

    #[test]
    fn the_largest_second_count_does_not_overflow() {
        assert_eq!(utc_stamp(u64::MAX).len(), "584554051223-11-09-070615Z".len() - 2);
    }

    #[test]
    fn an_empty_detail_still_makes_one_line() {
        let line = format_entry(0.0, "note", "");
        assert!(line.starts_with("    0.000  note"));
        assert_eq!(line.matches('\n').count(), 1);
    }

    #[test]
    fn trailing_whitespace_and_control_characters_in_detail_are_trimmed() {
        let line = format_entry(2.0, "you", "hello \t\r\n");
        assert_eq!(line, "    2.000  you        hello\n");
    }

    #[test]
    fn a_long_kind_is_not_cut_and_unicode_is_kept() {
        let line = format_entry(12.3456, "a-very-long-kind", "caf\u{e9} \u{1f600}");
        assert_eq!(line, "   12.346  a-very-long-kind caf\u{e9} \u{1f600}\n");
    }

    #[test]
    fn the_detail_limit_counts_characters_not_bytes() {
        let line = format_entry(0.0, "note", &"\u{e9}".repeat(MAX_DETAIL_CHARS + 5));
        assert_eq!(line.matches('\u{e9}').count(), MAX_DETAIL_CHARS);
    }

    #[test]
    fn pruning_nothing_from_an_empty_list_or_with_zero_kept() {
        assert!(files_to_prune(&[], 30).is_empty());
        let names: Vec<String> = vec!["b".to_owned(), "a".to_owned()];
        assert_eq!(files_to_prune(&names, 0), names.as_slice());
        assert_eq!(files_to_prune(&names, 1), ["a".to_owned()]);
        assert!(files_to_prune(&names, usize::MAX).is_empty());
    }

    #[test]
    fn pruning_never_deletes_the_current_session_file_when_the_clock_jumps_back() {
        let dir = std::env::temp_dir().join(format!("osd-session-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let mut future = Vec::new();
        for second in 1..=FILES_KEPT {
            let name = format!("{PREFIX}20990101-0000{second:02}Z{SUFFIX}");
            open_private(&dir.join(&name)).expect("create future log");
            future.push(name);
        }
        let current = format!("{PREFIX}{}{SUFFIX}", utc_stamp(0));
        open_private(&dir.join(&current)).expect("create current log");

        prune(&dir, &current, FILES_KEPT);
        let remaining = session_files(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(remaining.len(), FILES_KEPT);
        assert!(remaining.contains(&current), "the newly opened log must survive: {remaining:?}");
        assert!(!remaining.contains(&future[0]), "the oldest other log should be pruned");
    }

    #[test]
    fn pruning_keeps_the_newest_files_in_normal_order() {
        let dir = std::env::temp_dir().join(format!("osd-session-log-normal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        for second in 1..=3_u64 {
            open_private(&dir.join(format!("{PREFIX}{}{SUFFIX}", utc_stamp(second)))).expect("create log");
        }
        let current = format!("{PREFIX}{}{SUFFIX}", utc_stamp(4));
        open_private(&dir.join(&current)).expect("create current");

        prune(&dir, &current, 3);
        let remaining = session_files(&dir);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(
            remaining,
            vec![
                format!("{PREFIX}{}{SUFFIX}", utc_stamp(4)),
                format!("{PREFIX}{}{SUFFIX}", utc_stamp(3)),
                format!("{PREFIX}{}{SUFFIX}", utc_stamp(2)),
            ]
        );
    }

    #[test]
    fn empty_or_relative_home_never_returns_a_log_directory() {
        use std::ffi::OsStr;
        assert_eq!(directory_in(None), None);
        for home in ["", ".", "relative/home"] {
            assert_eq!(directory_in(Some(OsStr::new(home))), None, "{home:?}");
        }
        assert_eq!(
            directory_in(Some(OsStr::new("/Users/example"))),
            Some(PathBuf::from("/Users/example/Library/Logs/OpenSkyDrive"))
        );
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("osd-session-log-{label}-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn create_log_in_skips_symlinks_sets_0600_and_orders_collisions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("unique");
        let seconds = 1_797_379_199;
        let stamp = utc_stamp(seconds);

        let target = dir.0.join("target.txt");
        std::fs::write(&target, b"keep").expect("write target");
        let symlink_path = dir.0.join(format!("{PREFIX}{stamp}{SUFFIX}"));
        std::os::unix::fs::symlink(&target, &symlink_path).expect("create symlink");

        let (first_name, first_path, mut first_file) =
            create_log_in(&dir.0, seconds).expect("create first log");
        assert_eq!(first_name, format!("{PREFIX}{stamp}_001{SUFFIX}"));
        assert_eq!(first_path, dir.0.join(&first_name));
        first_file.write_all(b"secret").expect("write first log");
        assert_eq!(std::fs::read(&target).expect("read target"), b"keep");
        let mode = first_file.metadata().expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let (second_name, second_path, _) = create_log_in(&dir.0, seconds).expect("create second log");
        assert_eq!(second_name, format!("{PREFIX}{stamp}_002{SUFFIX}"));
        assert_eq!(second_path, dir.0.join(&second_name));

        assert_eq!(
            session_files(&dir.0),
            vec![
                format!("{PREFIX}{stamp}_002{SUFFIX}"),
                format!("{PREFIX}{stamp}_001{SUFFIX}"),
                format!("{PREFIX}{stamp}{SUFFIX}"),
            ]
        );

        prune(&dir.0, &second_name, 2);
        assert_eq!(
            session_files(&dir.0),
            vec![format!("{PREFIX}{stamp}_002{SUFFIX}"), format!("{PREFIX}{stamp}_001{SUFFIX}")]
        );
    }
}
