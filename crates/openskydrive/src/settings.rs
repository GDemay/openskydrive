//! Small setting files kept between launches in `~/Library/Application Support/OpenSkyDrive`,
//! one word each (the reply mode, the tutor mode). Paths are put together by hand: the app
//! never changes its working folder.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// The app's folder, relative to the home folder.
const FOLDER: &str = "Library/Application Support/OpenSkyDrive";

/// The setting file `name`, or `None` when the home folder is unknown.
pub(crate) fn path(name: &str) -> Option<PathBuf> {
    path_in(std::env::var_os("HOME").as_deref(), name)
}

/// The setting file `name` under `home`, which must be an absolute path.
fn path_in(home: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    home.map(Path::new).filter(|home| home.is_absolute()).map(|home| home.join(FOLDER).join(name))
}

/// The text of the setting file `name`, or `None` when it is missing or unreadable.
pub fn read(name: &str) -> Option<String> {
    path(name).and_then(|path| read_at(&path))
}

/// The text of the file at `path`, or `None` when it is missing or not readable text.
pub(crate) fn read_at(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Held while a setting is written, so saves from different threads (the menu, a model's
/// tool call) land in the order their values were taken.
static SAVES: Mutex<()> = Mutex::new(());

/// Numbers each write's temporary file, so two writes at once never share one.
static NEXT_TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Writes the text `current` gives to the setting file `name`, making the folder when needed.
///
/// `current` is called while saves are held, so it should read the value as it is now: a
/// later change then always reaches the file after an earlier one.
///
/// # Errors
/// Returns an error when the home folder is unknown or the file cannot be written.
pub fn write_current(name: &str, current: impl FnOnce() -> String) -> std::io::Result<()> {
    let path = path(name).ok_or_else(|| std::io::Error::other("the home folder is unknown"))?;
    write_current_at(&path, current)
}

/// Writes `text` to the file at `path`, making its folder when needed.
///
/// # Errors
/// Returns an error when the folder or the file cannot be written.
#[cfg(test)]
pub(crate) fn write_at(path: &Path, text: &str) -> std::io::Result<()> {
    write_current_at(path, || text.to_owned())
}

/// Writes the text `current` gives to the file at `path`, making its folder when needed;
/// `current` is called while saves are held.
///
/// The text goes to a temporary file in the same folder that is then renamed over `path`, so
/// a symlink at `path` is replaced rather than followed, and a reader never sees half a file.
///
/// # Errors
/// Returns an error when the folder or the file cannot be written.
pub(crate) fn write_current_at(path: &Path, current: impl FnOnce() -> String) -> std::io::Result<()> {
    // A save that panicked left nothing half done that the lock guards: carry on.
    let _held = SAVES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = current();
    let folder = path.parent().ok_or_else(|| std::io::Error::other("the setting path has no folder"))?;
    let name = path.file_name().ok_or_else(|| std::io::Error::other("the setting path has no file name"))?;
    std::fs::create_dir_all(folder)?;
    let mut temporary_name = std::ffi::OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        NEXT_TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = folder.join(temporary_name);
    let written = write_new(&temporary, &text).and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        // Nothing to report beyond the write's own error: a leftover is only clutter.
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Writes `text` to a new file at `path`, replacing a stale one left by an earlier failed
/// write; a symlink there is removed, not followed.
fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh, empty folder for one test, removed when dropped.
    pub(crate) struct TempHome(pub PathBuf);

    impl TempHome {
        pub(crate) fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("osd-settings-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_missing_file_reads_as_none_and_writing_makes_the_folder() {
        let home = TempHome::new("roundtrip");
        let file = home.0.join("nested/folder/mode");
        assert_eq!(read_at(&file), None);
        write_at(&file, "off\n").expect("written");
        assert_eq!(read_at(&file).as_deref(), Some("off\n"));
        write_at(&file, "").expect("overwritten");
        assert_eq!(read_at(&file).as_deref(), Some(""));
    }

    #[test]
    fn a_file_that_is_not_text_or_is_a_folder_reads_as_none() {
        let home = TempHome::new("not-text");
        let file = home.0.join("mode");
        std::fs::create_dir_all(&home.0).expect("folder");
        std::fs::write(&file, [0xff, 0xfe, 0x00, 0x80]).expect("bytes");
        assert_eq!(read_at(&file), None);
        assert_eq!(read_at(&home.0), None);
    }

    #[test]
    fn writing_under_a_file_instead_of_a_folder_is_an_error() {
        let home = TempHome::new("blocked");
        std::fs::create_dir_all(&home.0).expect("folder");
        let blocker = home.0.join("blocker");
        std::fs::write(&blocker, "x").expect("file");
        assert!(write_at(&blocker.join("mode"), "off").is_err());
    }

    #[test]
    fn a_symlink_at_the_setting_path_is_replaced_not_followed() {
        let home = TempHome::new("symlink");
        std::fs::create_dir_all(&home.0).expect("folder");
        let target = home.0.join("elsewhere");
        std::fs::write(&target, "untouched").expect("target");
        let file = home.0.join("mode");
        std::os::unix::fs::symlink(&target, &file).expect("symlink");
        write_at(&file, "off").expect("written");
        assert_eq!(read_at(&target).as_deref(), Some("untouched"));
        assert!(!std::fs::symlink_metadata(&file).expect("metadata").file_type().is_symlink());
        assert_eq!(read_at(&file).as_deref(), Some("off"));
    }

    #[test]
    fn a_write_leaves_no_temporary_file_behind() {
        let home = TempHome::new("no-leftover");
        let file = home.0.join("mode");
        write_at(&file, "always").expect("written");
        write_at(&file, "offer").expect("rewritten");
        let names: Vec<_> = std::fs::read_dir(&home.0)
            .expect("folder")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("mode")]);
        assert_eq!(read_at(&file).as_deref(), Some("offer"));
    }

    #[test]
    fn saves_from_many_threads_at_once_leave_one_whole_file_and_no_temporary_files() {
        let home = TempHome::new("concurrent");
        let file = home.0.join("mode");
        let words = ["off", "offer", "always"];
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let file = &file;
                scope.spawn(move || {
                    for round in 0..25 {
                        let word = words[(thread + round) % words.len()];
                        write_current_at(file, || format!("{word}\n")).expect("written");
                    }
                });
            }
        });
        let text = read_at(&file).expect("a file");
        assert!(words.iter().any(|word| text == format!("{word}\n")), "{text:?}");
        let names: Vec<_> = std::fs::read_dir(&home.0)
            .expect("folder")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("mode")]);
    }

    #[test]
    fn the_value_is_read_inside_the_save_so_the_last_value_taken_is_the_one_kept() {
        let home = TempHome::new("ordered");
        let file = home.0.join("mode");
        let latest = std::sync::atomic::AtomicU64::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..25 {
                        // The value changes and is saved; the file must end with the last one.
                        latest.fetch_add(1, Ordering::SeqCst);
                        write_current_at(&file, || latest.load(Ordering::SeqCst).to_string())
                            .expect("written");
                    }
                });
            }
        });
        assert_eq!(read_at(&file), Some(latest.load(Ordering::SeqCst).to_string()));
    }

    #[test]
    fn a_file_lives_in_the_apps_folder_under_an_absolute_home() {
        assert_eq!(
            path_in(Some(OsStr::new("/Users/someone")), "reply-mode"),
            Some(PathBuf::from("/Users/someone/Library/Application Support/OpenSkyDrive/reply-mode"))
        );
        assert_eq!(
            path_in(Some(OsStr::new("/Users/someone")), "tutor-mode"),
            Some(PathBuf::from("/Users/someone/Library/Application Support/OpenSkyDrive/tutor-mode"))
        );
        assert_eq!(path_in(Some(OsStr::new("relative")), "reply-mode"), None);
        assert_eq!(path_in(None, "reply-mode"), None);
    }
}
