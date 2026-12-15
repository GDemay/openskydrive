//! Bookkeeping for one batch of commands from the model, and the checks that stop a batch.

use osd_command::Point;

/// The failure recorded when the person starts speaking while commands are running.
pub const INTERRUPTED: &str = "the user started speaking, so the remaining commands were not run";

/// The failure recorded when the person used the keyboard while a batch was running.
pub const PERSON_TYPED: &str = "the user pressed a key, so the remaining commands were not run";

/// The failure recorded when a batch's text arrived cut off or malformed.
pub const CUT_OFF: &str =
    "the commands text was cut off or contained an invalid escape, so the lines after this point were lost";

/// A command line as it may appear in logs: typed text is replaced by its length, because
/// it can be something private the person dictated.
pub fn loggable(line: &str) -> String {
    let trimmed = line.trim_start();
    match trimmed.split_once(char::is_whitespace) {
        Some((verb, rest)) if verb.eq_ignore_ascii_case("text") => {
            format!("text <{} characters>", rest.chars().count())
        }
        _ => trimmed.to_owned(),
    }
}

/// How far, in picture pixels, the pointer may be from where the last command left it before
/// the person is assumed to have taken the mouse.
const DRIFT_TOLERANCE: f64 = 24.0;
/// Most characters of `inspect` output returned to the model for one batch.
const MAX_NOTES: usize = 20_000;

/// Bundle-identifier prefixes of apps that hold secrets. Commands are refused while one of
/// them is frontmost, so the model can never type into or read from a password store.
const PROTECTED_APPS: &[&str] = &[
    "com.apple.keychainaccess",
    "com.apple.Passwords",
    "com.apple.SecurityAgent",
    "com.1password.",
    "com.agilebits.onepassword",
    "com.bitwarden.",
    "com.dashlane.",
    "com.lastpass.",
    "com.nordsec.nordpass",
    "me.proton.pass",
    "org.keepassxc.",
];

/// True when the frontmost app must not be controlled.
pub fn is_protected_app(bundle_id: Option<&str>) -> bool {
    bundle_id.is_some_and(|id| PROTECTED_APPS.iter().any(|prefix| id.starts_with(prefix)))
}

/// The same check for an app known only by its bundle identifier.
pub fn is_protected_bundle(bundle_id: &str) -> bool {
    is_protected_app(Some(bundle_id))
}

/// Tells the model how to read an enlarged picture: which part of the full picture it shows
/// and how to turn a position in it back into full-picture coordinates.
pub fn zoom_note(region: osd_capture::Region) -> String {
    format!(
        "The last picture is enlarged {factor:.0} times. It shows the part of the full picture from {left:.0},{top:.0} to {right:.0},{bottom:.0}. \
         For a point at ZX,ZY in the enlarged picture, the full-picture position is X = {left:.0} + ZX / {factor:.0}, Y = {top:.0} + ZY / {factor:.0}. \
         Commands always use full-picture coordinates.",
        factor = osd_capture::ZOOM_FACTOR,
        left = region.left,
        top = region.top,
        right = region.right,
        bottom = region.bottom,
    )
}

/// The most recent things said, kept so a renewed session knows what the conversation was
/// about.
#[derive(Debug, Default)]
pub struct Transcript {
    lines: std::collections::VecDeque<String>,
}

impl Transcript {
    /// How many lines are kept.
    const LINES_KEPT: usize = 16;
    /// Longest single line kept, in characters.
    const MAX_LINE_CHARS: usize = 400;

    /// Adds what `speaker` said. Empty text is ignored.
    pub fn push(&mut self, speaker: &str, text: &str) {
        let text: String = text.trim().chars().take(Self::MAX_LINE_CHARS).collect();
        if text.is_empty() {
            return;
        }
        if self.lines.len() == Self::LINES_KEPT {
            self.lines.pop_front();
        }
        self.lines.push_back(format!("{speaker}: {text}"));
    }

    /// The background message for a renewed session, or `None` when nothing was said yet.
    pub fn as_context(&self) -> Option<String> {
        if self.lines.is_empty() {
            return None;
        }
        let lines: Vec<&str> = self.lines.iter().map(String::as_str).collect();
        Some(format!(
            "The connection was renewed. This is the end of the conversation so far, for context only; do not answer it again.\n{}",
            lines.join("\n")
        ))
    }
}

/// How long to wait before the next connection attempt, or `None` when it is time to give
/// up. `failures` counts attempts in a row that ended quickly.
pub fn reconnect_delay(failures: u32) -> Option<std::time::Duration> {
    const MAX_FAILURES: u32 = 5;
    (failures <= MAX_FAILURES).then(|| std::time::Duration::from_secs(u64::from(failures.max(1)) * 2 - 1))
}

/// Decides which of the regular screen checks may send a picture. A screen that keeps
/// changing (a video, a scrolling log) would otherwise send one on every check; after a few
/// in a row only every third check may.
#[derive(Debug, Default)]
pub struct WatchPace {
    sent_in_a_row: u32,
    skipped: u32,
}

impl WatchPace {
    /// Pictures sent on consecutive checks before the pace slows down.
    const FULL_PACE: u32 = 3;
    /// Checks skipped between pictures once the pace has slowed.
    const SKIPS: u32 = 2;

    /// True when this check may send a picture if the screen changed.
    pub fn may_send(&mut self) -> bool {
        if self.sent_in_a_row < Self::FULL_PACE || self.skipped >= Self::SKIPS {
            return true;
        }
        self.skipped += 1;
        false
    }

    /// Records what a check that was allowed to send found.
    pub fn record(&mut self, was_sent: bool) {
        self.skipped = 0;
        self.sent_in_a_row = if was_sent { self.sent_in_a_row.saturating_add(1) } else { 0 };
    }
}

/// True when the app now in front is the one that was asked for, or at least a different
/// one from before. App names differ from what people call them ("Code" for Visual Studio
/// Code), so a change of app also counts.
pub fn has_app_come_forward(requested: &str, before: Option<&str>, now: Option<&str>) -> bool {
    let Some(now) = now else { return false };
    let (requested, current) = (requested.to_lowercase(), now.to_lowercase());
    requested.contains(&current) || current.contains(&requested) || before != Some(now)
}

/// True when the pointer is no longer where the previous command left it.
pub fn has_pointer_drifted(expected: Option<Point>, actual: Point) -> bool {
    expected.is_some_and(|expected| (expected.x - actual.x).hypot(expected.y - actual.y) > DRIFT_TOLERANCE)
}

/// What happened while running one batch.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CallLog {
    succeeded: usize,
    failure: Option<String>,
    notes: String,
    expected_pointer: Option<Point>,
    zoom: Option<Point>,
}

impl CallLog {
    /// True once a command has failed; later commands in the batch are skipped.
    pub fn has_failed(&self) -> bool {
        self.failure.is_some()
    }

    /// Records the first failure. Later failures are ignored.
    pub fn fail(&mut self, reason: &str) {
        if self.failure.is_none() {
            self.failure = Some(reason.to_owned());
        }
    }

    /// Counts one command that ran.
    pub fn record_success(&mut self) {
        self.succeeded += 1;
    }

    /// Adds output for the model, such as an `inspect` result.
    pub fn add_note(&mut self, note: &str) {
        let room = MAX_NOTES.saturating_sub(self.notes.chars().count());
        self.notes.extend(note.chars().take(room));
    }

    /// Where the last command left the pointer.
    pub fn expected_pointer(&self) -> Option<Point> {
        self.expected_pointer
    }

    /// Remembers where a command left the pointer.
    pub fn set_expected_pointer(&mut self, point: Point) {
        self.expected_pointer = Some(point);
    }

    /// Asks for an enlarged picture around `point` with the batch's result. The last request
    /// in a batch wins.
    pub fn request_zoom(&mut self, point: Point) {
        self.zoom = Some(point);
    }

    /// The point an enlarged picture was asked for, if any.
    pub fn zoom(&self) -> Option<Point> {
        self.zoom
    }

    /// One line for the session log: how the batch ended, without any screen content.
    pub fn summary(&self) -> String {
        match &self.failure {
            None => format!("{} commands ran.", self.succeeded),
            Some(_) => format!("{} commands ran, then one failed.", self.succeeded),
        }
    }

    /// The report sent back to the model.
    ///
    /// `frontmost` is the name of the app that has the keyboard now. It is always stated,
    /// because typing into the wrong app is the costliest mistake the model can make.
    pub fn report(&self, pointer: Option<Point>, has_picture: bool, frontmost: Option<&str>) -> String {
        let mut report = match &self.failure {
            None => format!("All {} commands ran.", self.succeeded),
            Some(reason) => format!(
                "{} commands ran, then this failed: {reason}. The rest were skipped and all held keys and buttons were released.",
                self.succeeded
            ),
        };
        if let Some(pointer) = pointer {
            report.push_str(&format!(" Pointer at {:.0},{:.0}.", pointer.x, pointer.y));
        }
        match frontmost {
            Some(app) => report.push_str(&format!(" The frontmost app is {app}; keys and text go there.")),
            None => report.push_str(" The frontmost app is unknown."),
        }
        report.push_str(if has_picture {
            " A new picture follows; check it before continuing."
        } else {
            " No new picture is available, so earlier pictures may be out of date; do not act on their coordinates."
        });
        if !self.notes.is_empty() {
            report.push_str("\n\n");
            report.push_str(&self.notes);
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_holds_no_screen_content() {
        let mut log = CallLog::default();
        log.record_success();
        log.add_note("Password field = hunter2");
        assert_eq!(log.summary(), "1 commands ran.");
        log.fail("`text secret`: stopped");
        assert_eq!(log.summary(), "1 commands ran, then one failed.");
    }

    #[test]
    fn an_app_has_come_forward_when_it_matches_or_the_front_app_changed() {
        assert!(has_app_come_forward("Visual Studio Code", Some("Terminal"), Some("Code")));
        assert!(has_app_come_forward("safari", Some("Safari"), Some("Safari")));
        assert!(has_app_come_forward("Notes", Some("Terminal"), Some("Notes")));
        assert!(!has_app_come_forward("Notes", Some("Terminal"), Some("Terminal")));
        assert!(!has_app_come_forward("Notes", Some("Terminal"), None));
    }

    #[test]
    fn a_screen_that_keeps_changing_is_sent_less_often() {
        let mut pace = WatchPace::default();
        for _ in 0..3 {
            assert!(pace.may_send());
            pace.record(true);
        }
        // Slowed down: two checks are skipped, the third may send.
        assert!(!pace.may_send());
        assert!(!pace.may_send());
        assert!(pace.may_send());
        pace.record(true);
        assert!(!pace.may_send());
        assert!(!pace.may_send());
        assert!(pace.may_send());
        // A quiet check restores the full pace.
        pace.record(false);
        assert!(pace.may_send());
    }

    #[test]
    fn the_zoom_note_gives_the_way_back_to_full_coordinates() {
        let region = osd_capture::zoom_region(600.0, 300.0, 1200.0, 900.0);
        let note = zoom_note(region);
        assert!(note.contains("from 400,150 to 800,450"));
        assert!(note.contains("X = 400 + ZX / 3, Y = 150 + ZY / 3"));
    }

    #[test]
    fn the_transcript_keeps_the_latest_lines() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.as_context(), None);
        transcript.push("User", "   ");
        assert_eq!(transcript.as_context(), None);
        for index in 0..20 {
            transcript.push("User", &format!("line {index}"));
        }
        let context = transcript.as_context().unwrap_or_default();
        assert!(context.starts_with("The connection was renewed."));
        assert!(!context.contains("User: line 3\n"));
        assert!(context.contains("User: line 4\n"));
        assert!(context.ends_with("User: line 19"));
        transcript.push("Assistant", &"x".repeat(1000));
        assert!(transcript.as_context().unwrap_or_default().ends_with(&"x".repeat(400)));
    }

    #[test]
    fn reconnecting_backs_off_and_then_gives_up() {
        use std::time::Duration;
        assert_eq!(reconnect_delay(0), Some(Duration::from_secs(1)));
        assert_eq!(reconnect_delay(1), Some(Duration::from_secs(1)));
        assert_eq!(reconnect_delay(3), Some(Duration::from_secs(5)));
        assert_eq!(reconnect_delay(5), Some(Duration::from_secs(9)));
        assert_eq!(reconnect_delay(6), None);
    }

    #[test]
    fn typed_text_is_not_logged() {
        assert_eq!(loggable("text 4111 1111"), "text <9 characters>");
        assert_eq!(loggable("  TEXT hi"), "text <2 characters>");
        assert_eq!(loggable("click 1,2"), "click 1,2");
        assert_eq!(loggable("textual"), "textual");
    }

    #[test]
    fn password_stores_are_protected() {
        assert!(is_protected_bundle("com.bitwarden.desktop"));
        assert!(is_protected_app(Some("com.1password.1password")));
        assert!(is_protected_app(Some("com.apple.Passwords")));
        assert!(!is_protected_app(Some("com.apple.TextEdit")));
        assert!(!is_protected_app(None));
    }

    #[test]
    fn drift_needs_a_previous_position_and_a_real_move() {
        let at = Point::new(100.0, 100.0);
        assert!(!has_pointer_drifted(None, at));
        assert!(!has_pointer_drifted(Some(at), Point::new(110.0, 110.0)));
        assert!(has_pointer_drifted(Some(at), Point::new(100.0, 130.0)));
    }

    #[test]
    fn report_for_a_clean_batch() {
        let mut log = CallLog::default();
        log.record_success();
        log.record_success();
        assert_eq!(
            log.report(Some(Point::new(10.4, 20.6)), true, Some("Notes")),
            "All 2 commands ran. Pointer at 10,21. The frontmost app is Notes; keys and text go there. A new picture follows; check it before continuing."
        );
    }

    #[test]
    fn report_keeps_the_first_failure_and_the_notes() {
        let mut log = CallLog::default();
        log.record_success();
        log.fail("`click 9999,1`: outside the picture");
        log.fail("second");
        log.add_note("Frontmost app: Notes\n");
        let report = log.report(None, false, None);
        assert!(log.has_failed());
        assert!(report.starts_with("1 commands ran, then this failed: `click 9999,1`: outside the picture."));
        assert!(!report.contains("second"));
        assert!(report.ends_with("\n\nFrontmost app: Notes\n"));
        assert!(report.contains("No new picture is available"));
        assert!(report.contains("The frontmost app is unknown."));
        let named = CallLog::default().report(None, true, Some("Code"));
        assert!(named.contains("The frontmost app is Code; keys and text go there."));
        assert!(!report.contains("A new picture follows"));
    }

    #[test]
    fn notes_are_capped() {
        let mut log = CallLog::default();
        log.add_note(&"x".repeat(MAX_NOTES + 50));
        log.add_note("more");
        assert_eq!(log.notes.chars().count(), MAX_NOTES);
    }
}
