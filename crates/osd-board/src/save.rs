//! Writes saved notes to disk: one new folder inside the notes folder, holding `notes.md` and
//! `board.pdf`.
//!
//! The folder's name comes from a title a model wrote, so it is checked as a single plain
//! name ([`notes::is_plain_name`]) and the folder is made with `create_dir`, which fails
//! rather than reuse an existing folder; the files are made with `create_new`, which fails
//! rather than overwrite a file or follow a link. Nothing is written anywhere else.

use crate::notes;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// How many numbered names are tried when the folder exists already.
const MAX_ATTEMPTS: usize = 99;
/// The notes file's name.
pub const NOTES_FILE: &str = "notes.md";
/// The PDF's name.
pub const PDF_FILE: &str = "board.pdf";

/// Where the notes went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// The new folder.
    pub folder: PathBuf,
    /// True when the PDF was written too.
    pub has_pdf: bool,
}

/// The notes folder in the home folder `home`: `~/Documents/OpenSkyDrive Notes`.
pub fn notes_root(home: &Path) -> PathBuf {
    home.join("Documents").join(notes::NOTES_FOLDER)
}

/// Today's date on the local clock, `YYYY-MM-DD`, for a folder name.
pub fn today() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX));
    notes::date_text(seconds, local_offset_seconds())
}

/// How far the local clock is ahead of UTC, in seconds; 0 where that cannot be read.
fn local_offset_seconds() -> i64 {
    #[cfg(target_os = "macos")]
    {
        // NSTimeZone is safe to use from any thread.
        i64::try_from(objc2_foundation::NSTimeZone::localTimeZone().secondsFromGMT()).unwrap_or(0)
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

/// Makes a new folder named `base` (or `base 2`, `base 3`... when taken) inside `root`, and
/// writes `markdown` and, when given, `pdf` into it.
///
/// # Errors
/// Returns a short description when the folder or a file cannot be made; a folder already
/// made is left, with what was written to it.
pub fn save(root: &Path, base: &str, markdown: &str, pdf: Option<&[u8]>) -> Result<Saved, String> {
    if !notes::is_plain_name(base) {
        return Err("the notes folder's name is not a plain name".to_owned());
    }
    // A notes folder that is a link could send the notes anywhere the link points, so it is
    // refused rather than followed; the person can replace it with a real folder.
    if fs::symlink_metadata(root).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Err(format!(
            "the notes folder \"{}\" is a link, not a folder; notes are only saved into a real folder",
            notes::NOTES_FOLDER
        ));
    }
    fs::create_dir_all(root)
        .map_err(|error| format!("the notes folder could not be made: {}", error.kind()))?;
    let root = root
        .canonicalize()
        .map_err(|error| format!("the notes folder could not be read: {}", error.kind()))?;
    let folder = make_folder(&root, base)?;
    write_new(&folder.join(NOTES_FILE), markdown.as_bytes())?;
    let has_pdf = match pdf {
        Some(pdf) => {
            write_new(&folder.join(PDF_FILE), pdf)?;
            true
        }
        None => false,
    };
    Ok(Saved { folder, has_pdf })
}

/// Makes the first free numbered folder for `base` directly inside `root`.
fn make_folder(root: &Path, base: &str) -> Result<PathBuf, String> {
    for attempt in 1..=MAX_ATTEMPTS {
        let name = notes::numbered(base, attempt);
        if !notes::is_plain_name(&name) {
            return Err("the notes folder's name is not a plain name".to_owned());
        }
        let folder = root.join(&name);
        // A plain name joined to the root is a child of the root; checked anyway, so no
        // name can ever reach outside it.
        if folder.parent() != Some(root) {
            return Err("the notes folder's name leads outside the notes folder".to_owned());
        }
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(format!("the folder for the notes could not be made: {}", error.kind()));
            }
        }
    }
    Err(format!("{MAX_ATTEMPTS} folders with that name exist already"))
}

/// Writes `bytes` to a new file at `path`; an existing file or link there is an error.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("{name} could not be made: {}", error.kind()))?;
    file.write_all(bytes).map_err(|error| format!("{name} could not be written: {}", error.kind()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("osd-notes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn notes_go_into_a_new_folder_and_repeats_get_numbers() {
        let root = scratch("repeats");
        let first = save(&root, "2026-12-21 TCP", "# TCP\n", Some(b"%PDF-1.4")).expect("saved");
        assert!(first.has_pdf && first.folder.ends_with("2026-12-21 TCP"));
        assert_eq!(fs::read_to_string(first.folder.join(NOTES_FILE)).expect("notes"), "# TCP\n");
        assert_eq!(fs::read(first.folder.join(PDF_FILE)).expect("pdf"), b"%PDF-1.4");
        let second = save(&root, "2026-12-21 TCP", "# again\n", None).expect("saved");
        assert!(second.folder.ends_with("2026-12-21 TCP 2") && !second.has_pdf);
        assert!(!second.folder.join(PDF_FILE).exists());
        let third = save(&root, "2026-12-21 TCP", "x", None).expect("saved");
        assert!(third.folder.ends_with("2026-12-21 TCP 3"));
        // The first notes were not touched.
        assert_eq!(fs::read_to_string(first.folder.join(NOTES_FILE)).expect("notes"), "# TCP\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn names_that_could_leave_the_folder_are_refused() {
        let root = scratch("escape");
        for bad in ["../x", "..", ".", "a/b", "/etc", "", ".hidden", "a\0b"] {
            assert!(save(&root, bad, "x", None).is_err(), "{bad:?}");
        }
        let entries = fs::read_dir(&root).map(|entries| entries.count()).unwrap_or(0);
        assert_eq!(entries, 0, "nothing was made");
        assert!(!root.parent().expect("a parent").join("x").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_link_in_place_of_the_notes_file_is_not_followed() {
        let root = scratch("link");
        fs::create_dir_all(&root).expect("root");
        let target = root.join("target.txt");
        fs::write(&target, "keep").expect("target");
        // The folder exists with a link where the notes would go: the next number is used,
        // and the link's target is untouched.
        let taken = root.join("2026-12-21 Link");
        fs::create_dir(&taken).expect("taken");
        std::os::unix::fs::symlink(&target, taken.join(NOTES_FILE)).expect("link");
        let saved = save(&root, "2026-12-21 Link", "new", None).expect("saved");
        assert!(saved.folder.ends_with("2026-12-21 Link 2"));
        assert_eq!(fs::read_to_string(&target).expect("target"), "keep");
        assert!(write_new(&taken.join(NOTES_FILE), b"x").is_err(), "a link is never written through");
        assert_eq!(fs::read_to_string(&target).expect("target"), "keep");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_notes_root_is_in_documents() {
        assert_eq!(
            notes_root(Path::new("/Users/someone")),
            Path::new("/Users/someone/Documents/OpenSkyDrive Notes")
        );
    }
}

#[cfg(test)]
mod hardening_tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    /// A fresh, empty directory that is deleted when the test ends, even on a panic.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("osd-notes-hard-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("scratch folder");
            Self(path.canonicalize().expect("canonical scratch folder"))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Ok(meta) = fs::metadata(&self.0) {
                let mut permissions = meta.permissions();
                permissions.set_mode(0o755);
                let _ = fs::set_permissions(&self.0, permissions);
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn entry_count(path: &Path) -> usize {
        fs::read_dir(path).map(|entries| entries.count()).unwrap_or(0)
    }

    #[test]
    fn a_missing_root_is_made_with_its_parents() {
        let scratch = Scratch::new("missing-root");
        let root = scratch.path().join("Documents").join("OpenSkyDrive Notes");
        let saved = save(&root, "2026-12-21 A", "x", None).expect("saved");
        assert!(saved.folder.join(NOTES_FILE).is_file());
        assert_eq!(saved.folder.parent(), Some(root.as_path()));
    }

    #[test]
    fn a_root_that_is_a_file_is_an_error_and_the_file_is_untouched() {
        let scratch = Scratch::new("root-file");
        let root = scratch.path().join("root");
        fs::write(&root, "keep").expect("file");
        let error = save(&root, "2026-12-21 A", "x", None).expect_err("a file is no folder");
        assert!(error.contains("notes folder"), "{error}");
        assert_eq!(fs::read_to_string(&root).expect("file"), "keep");
        assert_eq!(entry_count(scratch.path()), 1);
    }

    #[test]
    fn a_dangling_link_as_root_is_an_error_and_makes_nothing() {
        let scratch = Scratch::new("dangling-root");
        let root = scratch.path().join("root");
        symlink(scratch.path().join("nowhere"), &root).expect("link");
        assert!(save(&root, "2026-12-21 A", "x", None).is_err());
        assert_eq!(entry_count(scratch.path()), 1, "only the link itself");
    }

    #[test]
    fn a_linked_root_is_refused_and_nothing_goes_through_it() {
        let scratch = Scratch::new("linked-root");
        let real = scratch.path().join("real");
        fs::create_dir(&real).expect("real");
        let root = scratch.path().join("link");
        symlink(&real, &root).expect("link");
        let error = save(&root, "2026-12-21 A", "x", Some(b"%PDF")).expect_err("a linked root");
        assert!(error.contains("is a link"), "{error}");
        assert_eq!(entry_count(&real), 0, "nothing was written into the link's target");
        assert_eq!(entry_count(scratch.path()), 2, "the link and its target, nothing else");
    }

    #[test]
    fn a_folder_inside_a_linked_parent_is_still_saved_into() {
        // Only the notes folder itself is checked: a linked folder above it (as `/tmp` is on
        // macOS) is the person's own setup.
        let scratch = Scratch::new("linked-parent");
        let real = scratch.path().join("real");
        fs::create_dir(&real).expect("real");
        let link = scratch.path().join("link");
        symlink(&real, &link).expect("link");
        let saved = save(&link.join("Notes"), "2026-12-21 A", "x", None).expect("saved");
        assert_eq!(saved.folder.parent(), Some(real.join("Notes").as_path()));
    }

    #[test]
    fn a_link_with_the_folders_name_is_never_written_through() {
        let scratch = Scratch::new("linked-target");
        let root = scratch.path().join("root");
        let outside = scratch.path().join("outside");
        fs::create_dir_all(&root).expect("root");
        fs::create_dir(&outside).expect("outside");
        symlink(&outside, root.join("2026-12-21 A")).expect("link to a folder");
        symlink(scratch.path().join("gone"), root.join("2026-12-21 A 2")).expect("dangling link");
        let saved = save(&root, "2026-12-21 A", "x", Some(b"%PDF")).expect("saved");
        assert!(saved.folder.ends_with("2026-12-21 A 3"), "{:?}", saved.folder);
        assert_eq!(entry_count(&outside), 0, "nothing went through the link");
        assert!(!scratch.path().join("gone").exists());
    }

    #[test]
    fn a_link_in_place_of_the_pdf_is_not_followed_and_notes_stay_written() {
        let scratch = Scratch::new("pdf-link");
        let target = scratch.path().join("target.txt");
        fs::write(&target, "keep").expect("target");
        let path = scratch.path().join(PDF_FILE);
        symlink(&target, &path).expect("link");
        assert!(write_new(&path, b"%PDF").is_err());
        assert_eq!(fs::read_to_string(&target).expect("target"), "keep");
    }

    #[test]
    fn an_existing_file_is_not_overwritten() {
        let scratch = Scratch::new("create-new");
        let path = scratch.path().join(NOTES_FILE);
        fs::write(&path, "old").expect("file");
        let error = write_new(&path, b"new").expect_err("exists");
        assert!(error.starts_with("notes.md could not be made"), "{error}");
        assert_eq!(fs::read_to_string(&path).expect("file"), "old");
    }

    #[test]
    fn many_existing_folders_give_the_next_free_number_up_to_the_cap() {
        let scratch = Scratch::new("many");
        let root = scratch.path().join("root");
        fs::create_dir(&root).expect("root");
        fs::create_dir(root.join("T")).expect("first");
        for number in 2..MAX_ATTEMPTS {
            fs::create_dir(root.join(format!("T {number}"))).expect("numbered");
        }
        let saved = save(&root, "T", "x", None).expect("the last free number");
        assert!(saved.folder.ends_with(format!("T {MAX_ATTEMPTS}")), "{:?}", saved.folder);
        let error = save(&root, "T", "x", None).expect_err("no number left");
        assert!(error.contains("99 folders"), "{error}");
        assert_eq!(entry_count(&root), MAX_ATTEMPTS, "nothing extra was made");
    }

    #[test]
    fn a_read_only_root_is_an_error_not_a_panic() {
        let scratch = Scratch::new("read-only");
        let root = scratch.path().join("root");
        fs::create_dir(&root).expect("root");
        let mut permissions = fs::metadata(&root).expect("meta").permissions();
        permissions.set_mode(0o555);
        fs::set_permissions(&root, permissions).expect("read-only");
        let result = save(&root, "2026-12-21 A", "x", None);
        let mut restore = fs::metadata(&root).expect("meta").permissions();
        restore.set_mode(0o755);
        fs::set_permissions(&root, restore).expect("restore");
        let error = result.expect_err("cannot write");
        assert!(error.contains("could not be made"), "{error}");
        assert_eq!(entry_count(&root), 0);
    }

    #[test]
    fn repeated_saves_keep_each_pdf_in_its_own_folder() {
        let scratch = Scratch::new("pdf-fails");
        let root = scratch.path().join("root");
        fs::create_dir(&root).expect("root");
        // Each save gets its own numbered folder; the first folder keeps what it had.
        let first = save(&root, "A", "one", Some(b"%PDF-1")).expect("saved");
        let second = save(&root, "A", "two", Some(b"%PDF-2")).expect("saved");
        assert_eq!(fs::read(first.folder.join(PDF_FILE)).expect("pdf"), b"%PDF-1");
        assert_eq!(fs::read(second.folder.join(PDF_FILE)).expect("pdf"), b"%PDF-2");
    }

    #[test]
    fn hostile_titles_end_up_as_one_child_of_the_root() {
        let scratch = Scratch::new("hostile");
        let root = scratch.path().join("root");
        let long_multibyte = "漢字".repeat(500);
        let titles = [
            "../../escape",
            "..\\..\\escape",
            "a/../../b",
            "/etc/passwd",
            "C:\\Windows",
            "nul\0byte",
            "...",
            "   ",
            "",
            "CON",
            ".DS_Store",
            "\u{202e}fdp.exe",
            "\u{200b}\u{200b}",
            "שלום עולם \u{200f}مرحبا",
            "trailing. . .",
            long_multibyte.as_str(),
        ];
        for title in titles {
            let name = notes::folder_name("2026-12-21", title);
            let saved = save(&root, &name, "x", None).unwrap_or_else(|error| panic!("{title:?}: {error}"));
            let canonical_root = root.canonicalize().expect("root");
            assert_eq!(saved.folder.parent(), Some(canonical_root.as_path()), "{title:?}");
            let leaf = saved.folder.file_name().expect("name").to_string_lossy().into_owned();
            assert!(leaf.len() <= 255 && !leaf.ends_with(['.', ' ']), "{title:?} gave {leaf:?}");
        }
        assert_eq!(entry_count(&root), titles.len());
        assert_eq!(entry_count(scratch.path()), 1, "nothing beside the root");
    }

    #[test]
    fn a_long_multibyte_title_is_cut_on_a_character_boundary() {
        for unit in ["é", "漢", "😀", "e\u{301}", "👨\u{200d}👩\u{200d}👧"] {
            let name = notes::folder_name("2026-12-21", &unit.repeat(300));
            assert!(name.len() <= 255 - 3, "{unit:?}: {} bytes", name.len());
            assert!(notes::is_plain_name(&name), "{unit:?}");
            // `String` cannot hold a split character, so reaching here proves the cut was clean.
            assert!(name.starts_with("2026-12-21 "));
        }
    }

    #[test]
    fn the_longest_folder_name_still_takes_a_number() {
        let name = notes::folder_name("2026-12-21", &"😀".repeat(100));
        for attempt in [2, 10, 99] {
            assert!(notes::is_plain_name(&notes::numbered(&name, attempt)), "attempt {attempt}");
        }
    }

    #[test]
    fn a_name_at_the_byte_limit_gets_a_clear_error_for_its_number() {
        let scratch = Scratch::new("long-name");
        let root = scratch.path().join("root");
        let base = "a".repeat(255);
        save(&root, &base, "x", None).expect("exactly 255 bytes is allowed");
        let error = save(&root, &base, "x", None).expect_err("the numbered name is too long");
        assert!(error.contains("plain name"), "{error}");
        assert_eq!(entry_count(&root), 1);
    }
}
