//! Deciding when a `wait` line is over: from pictures or window text taken one after another,
//! whether what it waits for has happened, is still to come, or will not come in time.
//!
//! Pure: the worker takes the pictures and reads the text, and passes the time in.

use osd_command::WaitCondition;
use std::time::Duration;

/// How often a picture is taken while waiting.
pub const PICTURE_POLL: Duration = Duration::from_millis(150);
/// How often the window text is read while waiting: reading it costs more than a picture.
pub const TEXT_POLL: Duration = Duration::from_millis(300);
/// How long the picture must not change, after it moved, for the screen to count as still.
const STILL_FOR: Duration = Duration::from_millis(450);
/// How long a screen that has not moved at all is watched before it counts as still: a page
/// asked for a moment ago may not have started to change yet.
const QUIET_START: Duration = Duration::from_millis(900);

/// What the worker has to look at for a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// A picture's thumbnail.
    Picture,
    /// The front window's text.
    Text,
}

/// Where a wait stands after a look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Not yet: look again after the poll time.
    Waiting,
    /// It happened: the text says what, for the model.
    Met(String),
    /// It did not happen in time: the text says what, for the model.
    TimedOut(String),
}

/// One `wait` line being carried out.
#[derive(Debug)]
pub struct Watch {
    kind: Kind,
    up_to: Duration,
    /// The thumbnail compared against: the first one for "changed", the latest for "still".
    previous: Vec<u8>,
    /// When the picture last changed, or was first seen, for "still".
    still_since: Duration,
    /// Whether the picture has moved since the wait began, for "still".
    has_moved: bool,
    /// Whether a picture or the window text could be looked at at all.
    has_seen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    Changed,
    Still,
    /// The text looked for, folded for comparison.
    Text(String),
}

impl Watch {
    /// Starts a wait for `condition`, given up after `up_to`. `before` is the thumbnail of
    /// the picture the model last had (empty if none): a change of the whole screen is
    /// measured from it, so a change the lines before the wait already caused counts. A
    /// region is measured from the first picture of it.
    pub fn new(condition: &WaitCondition, up_to: Duration, before: &[u8]) -> Self {
        let (kind, previous) = match condition {
            WaitCondition::Changed { region: None } => (Kind::Changed, before.to_vec()),
            WaitCondition::Changed { region: Some(_) } => (Kind::Changed, Vec::new()),
            WaitCondition::Still => (Kind::Still, Vec::new()),
            WaitCondition::Text(text) => (Kind::Text(fold(text)), Vec::new()),
        };
        Self { kind, up_to, previous, still_since: Duration::ZERO, has_moved: false, has_seen: false }
    }

    /// What has to be looked at.
    pub fn need(&self) -> Need {
        if matches!(self.kind, Kind::Text(_)) { Need::Text } else { Need::Picture }
    }

    /// How long to wait between two looks.
    pub fn poll(&self) -> Duration {
        match self.need() {
            Need::Picture => PICTURE_POLL,
            Need::Text => TEXT_POLL,
        }
    }

    /// Takes a picture's thumbnail made `elapsed` after the wait began. An empty thumbnail
    /// (the picture could not be measured, or none could be taken) tells nothing.
    pub fn observe_picture(&mut self, elapsed: Duration, thumbnail: &[u8]) -> Outcome {
        if !thumbnail.is_empty() {
            self.has_seen = true;
            match self.kind {
                Kind::Changed if self.previous.is_empty() => self.previous = thumbnail.to_vec(),
                Kind::Changed => {
                    if osd_capture::has_changed(&self.previous, thumbnail) {
                        return Outcome::Met(format!("Waited {}: the screen changed.", seconds(elapsed)));
                    }
                }
                Kind::Still => {
                    if self.previous.is_empty() {
                        self.previous = thumbnail.to_vec();
                        self.still_since = elapsed;
                    } else if osd_capture::has_changed(&self.previous, thumbnail) {
                        self.previous = thumbnail.to_vec();
                        self.still_since = elapsed;
                        self.has_moved = true;
                    }
                    // Once it moved, a short rest is enough; before, give it time to start.
                    let needed = if self.has_moved { STILL_FOR } else { QUIET_START };
                    if elapsed.saturating_sub(self.still_since) >= needed {
                        return Outcome::Met(format!("Waited {}: the screen is still.", seconds(elapsed)));
                    }
                }
                Kind::Text(_) => {}
            }
        }
        self.after(elapsed)
    }

    /// Takes the front window's text, read `elapsed` after the wait began; `None` when it
    /// could not be read.
    pub fn observe_text(&mut self, elapsed: Duration, text: Option<&str>) -> Outcome {
        if text.is_some() {
            self.has_seen = true;
        }
        // Blank text would be found in anything; the parser refuses it, and so does this.
        if let (Kind::Text(wanted), Some(text)) = (&self.kind, text)
            && !wanted.is_empty()
            && fold(text).contains(wanted.as_str())
        {
            return Outcome::Met(format!("Waited {}: the text is showing.", seconds(elapsed)));
        }
        self.after(elapsed)
    }

    /// Waiting, or timed out once the wait has lasted its longest.
    fn after(&self, elapsed: Duration) -> Outcome {
        if elapsed < self.up_to {
            return Outcome::Waiting;
        }
        let waited = seconds(self.up_to);
        if !self.has_seen {
            return Outcome::TimedOut(match self.kind {
                Kind::Text(_) => format!("the front window's text could not be read in {waited}"),
                _ => format!("no picture of the screen could be taken in {waited}"),
            });
        }
        match self.kind {
            Kind::Changed => Outcome::TimedOut(format!("the screen did not change in {waited}")),
            // A video or an animation never rests: like a sleep, the wait simply ends, and
            // the model is told so instead of the call failing on a page that has loaded.
            Kind::Still => Outcome::Met(format!("Waited {waited}: the screen was still moving, so went on.")),
            // A very large window is read only in part, which the model should know.
            Kind::Text(_) => Outcome::TimedOut(format!(
                "the text did not show in {waited} (in a very large window only the first part is read)"
            )),
        }
    }
}

/// Text folded for a forgiving comparison: lower case, with runs of white space as one space.
fn fold(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// A duration as seconds with one decimal, for example `1.2 s`.
fn seconds(duration: Duration) -> String {
    format!("{:.1} s", duration.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;
    use osd_command::Point;

    const LARGE: &str = "(in a very large window only the first part is read)";
    const CELLS: usize = osd_capture::THUMBNAIL_COLUMNS * osd_capture::THUMBNAIL_ROWS;

    fn screen(brightness: u8) -> Vec<u8> {
        vec![brightness; CELLS]
    }

    fn millis(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn changed() -> WaitCondition {
        WaitCondition::Changed { region: None }
    }

    #[test]
    fn a_change_is_met_once_the_picture_differs_from_the_first_one() {
        let mut watch = Watch::new(&changed(), millis(5000), &[]);
        assert_eq!(watch.need(), Need::Picture);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(150), &screen(12)), Outcome::Waiting, "too small to count");
        assert_eq!(
            watch.observe_picture(millis(300), &screen(200)),
            Outcome::Met("Waited 0.3 s: the screen changed.".to_owned())
        );
    }

    #[test]
    fn a_region_change_waits_the_same_way() {
        let region = WaitCondition::Changed { region: Some((Point::new(0.0, 0.0), Point::new(10.0, 10.0))) };
        let mut watch = Watch::new(&region, millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert!(matches!(watch.observe_picture(millis(150), &screen(90)), Outcome::Met(_)));
    }

    #[test]
    fn a_change_that_never_comes_times_out() {
        let mut watch = Watch::new(&changed(), millis(1000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(
            watch.observe_picture(millis(1000), &screen(10)),
            Outcome::TimedOut("the screen did not change in 1.0 s".to_owned())
        );
    }

    #[test]
    fn a_picture_that_could_not_be_measured_is_not_a_change() {
        let mut watch = Watch::new(&changed(), millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &[]), Outcome::Waiting, "no baseline from nothing");
        assert_eq!(watch.observe_picture(millis(150), &screen(10)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(300), &[]), Outcome::Waiting);
    }

    #[test]
    fn still_is_met_once_the_picture_stops_changing_for_long_enough() {
        let mut watch = Watch::new(&WaitCondition::Still, millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(150), &screen(80)), Outcome::Waiting, "still loading");
        assert_eq!(watch.observe_picture(millis(300), &screen(80)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(450), &screen(81)), Outcome::Waiting, "a blink is still");
        assert_eq!(
            watch.observe_picture(millis(600), &screen(80)),
            Outcome::Met("Waited 0.6 s: the screen is still.".to_owned())
        );
    }

    #[test]
    fn a_screen_that_keeps_moving_ends_the_wait_without_failing_it() {
        let mut watch = Watch::new(&WaitCondition::Still, millis(600), &[]);
        for (step, brightness) in [10_u8, 90, 170, 250, 90].into_iter().enumerate() {
            let elapsed = millis(150 * step as u64);
            let outcome = watch.observe_picture(elapsed, &screen(brightness));
            if elapsed < millis(600) {
                assert_eq!(outcome, Outcome::Waiting);
            } else {
                assert_eq!(
                    outcome,
                    Outcome::Met("Waited 0.6 s: the screen was still moving, so went on.".to_owned())
                );
            }
        }
    }

    #[test]
    fn a_screen_that_has_not_moved_yet_is_given_time_to_start() {
        let mut watch = Watch::new(&WaitCondition::Still, millis(5000), &[]);
        // Just after `press return` the old page is still: that is not the end of the wait.
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(600), &screen(10)), Outcome::Waiting);
        assert_eq!(
            watch.observe_picture(millis(900), &screen(10)),
            Outcome::Met("Waited 0.9 s: the screen is still.".to_owned()),
            "nothing started in 900 ms"
        );
    }

    #[test]
    fn a_page_that_starts_loading_late_is_waited_for() {
        let mut watch = Watch::new(&WaitCondition::Still, millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(750), &screen(200)), Outcome::Waiting, "the load began");
        assert_eq!(watch.observe_picture(millis(1050), &screen(200)), Outcome::Waiting);
        assert!(matches!(watch.observe_picture(millis(1200), &screen(200)), Outcome::Met(_)));
    }

    #[test]
    fn a_whole_screen_change_counts_from_the_picture_the_model_had() {
        // The click before the wait already changed the screen: that is the change.
        let mut watch = Watch::new(&changed(), millis(5000), &screen(10));
        assert_eq!(
            watch.observe_picture(millis(0), &screen(200)),
            Outcome::Met("Waited 0.0 s: the screen changed.".to_owned())
        );
        // A region is compared from its own first picture.
        let region = WaitCondition::Changed { region: Some((Point::new(0.0, 0.0), Point::new(9.0, 9.0))) };
        let mut watch = Watch::new(&region, millis(5000), &screen(10));
        assert_eq!(watch.observe_picture(millis(0), &screen(200)), Outcome::Waiting);
    }

    #[test]
    fn text_is_found_whatever_its_case_and_spacing() {
        let mut watch = Watch::new(&WaitCondition::Text("Top  Results".to_owned()), millis(5000), &[]);
        assert_eq!(watch.need(), Need::Text);
        assert_eq!(watch.poll(), TEXT_POLL);
        assert_eq!(watch.observe_text(millis(0), Some("Loading…")), Outcome::Waiting);
        assert_eq!(
            watch.observe_text(millis(300), None),
            Outcome::Waiting,
            "an unreadable window tells nothing"
        );
        assert_eq!(
            watch.observe_text(millis(600), Some("heading \"TOP\nresults\" [10,20]")),
            Outcome::Met("Waited 0.6 s: the text is showing.".to_owned())
        );
    }

    #[test]
    fn text_that_never_shows_times_out() {
        let mut watch = Watch::new(&WaitCondition::Text("Done".to_owned()), millis(900), &[]);
        assert_eq!(
            watch.observe_text(millis(900), Some("Working")),
            Outcome::TimedOut(format!("the text did not show in 0.9 s {LARGE}"))
        );
    }

    #[test]
    fn the_time_limit_is_reached_exactly_at_up_to_and_not_just_before() {
        let mut changed_watch = Watch::new(&changed(), millis(1000), &[]);
        assert_eq!(changed_watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(changed_watch.observe_picture(millis(999), &screen(10)), Outcome::Waiting);
        assert!(matches!(changed_watch.observe_picture(millis(1000), &screen(10)), Outcome::TimedOut(_)));
        assert!(matches!(changed_watch.observe_picture(millis(1500), &screen(10)), Outcome::TimedOut(_)));

        let mut text_watch = Watch::new(&WaitCondition::Text("x".to_owned()), millis(1000), &[]);
        assert_eq!(text_watch.observe_text(millis(999), Some("y")), Outcome::Waiting);
        assert!(matches!(text_watch.observe_text(millis(1000), Some("y")), Outcome::TimedOut(_)));
        assert_eq!(text_watch.observe_text(millis(999), None), Outcome::Waiting);
        assert!(matches!(text_watch.observe_text(millis(1000), None), Outcome::TimedOut(_)));
    }

    #[test]
    fn a_change_seen_at_the_last_moment_beats_the_time_out() {
        let mut watch = Watch::new(&changed(), millis(1000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert!(matches!(watch.observe_picture(millis(1000), &screen(200)), Outcome::Met(_)));

        let mut text = Watch::new(&WaitCondition::Text("ok".to_owned()), millis(1000), &[]);
        assert!(matches!(text.observe_text(millis(1000), Some("OK")), Outcome::Met(_)));

        let mut still = Watch::new(&WaitCondition::Still, millis(450), &[]);
        assert_eq!(still.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert!(matches!(still.observe_picture(millis(450), &screen(10)), Outcome::Met(_)));
    }

    #[test]
    fn a_time_out_of_one_millisecond_ends_at_the_first_look() {
        let mut watch = Watch::new(&changed(), millis(1), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert!(matches!(watch.observe_picture(millis(1), &screen(10)), Outcome::TimedOut(_)));
    }

    #[test]
    fn a_thumbnail_of_another_size_counts_as_a_change_from_the_baseline() {
        let mut watch = Watch::new(&changed(), millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        let smaller = vec![10_u8; CELLS - 1];
        assert!(matches!(watch.observe_picture(millis(150), &smaller), Outcome::Met(_)));

        let mut larger_watch = Watch::new(&changed(), millis(5000), &[]);
        assert_eq!(larger_watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        let larger = vec![10_u8; CELLS + 1];
        assert!(matches!(larger_watch.observe_picture(millis(150), &larger), Outcome::Met(_)));
    }

    #[test]
    fn a_thumbnail_of_another_size_restarts_the_stillness_clock() {
        let mut watch = Watch::new(&WaitCondition::Still, millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(300), &screen(10)), Outcome::Waiting);
        let other = vec![10_u8; CELLS / 2];
        assert_eq!(watch.observe_picture(millis(400), &other), Outcome::Waiting, "a new size is a change");
        assert_eq!(watch.observe_picture(millis(700), &other), Outcome::Waiting, "only 300 ms still");
        assert!(matches!(watch.observe_picture(millis(850), &other), Outcome::Met(_)));
    }

    #[test]
    fn still_starts_counting_from_the_first_picture_that_could_be_measured() {
        let mut watch = Watch::new(&WaitCondition::Still, millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &[]), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(150), &[]), Outcome::Waiting);
        assert_eq!(
            watch.observe_picture(millis(600), &screen(10)),
            Outcome::Waiting,
            "the clock starts here"
        );
        assert_eq!(watch.observe_picture(millis(1350), &screen(10)), Outcome::Waiting, "750 ms still");
        assert_eq!(
            watch.observe_picture(millis(1500), &screen(10)),
            Outcome::Met("Waited 1.5 s: the screen is still.".to_owned())
        );
    }

    #[test]
    fn a_gap_of_empty_pictures_does_not_make_the_screen_still() {
        let mut watch = Watch::new(&WaitCondition::Still, millis(5000), &[]);
        assert_eq!(watch.observe_picture(millis(0), &screen(10)), Outcome::Waiting);
        assert_eq!(watch.observe_picture(millis(300), &[]), Outcome::Waiting);
        // The empty look is skipped, so the time is measured between real pictures.
        assert_eq!(watch.observe_picture(millis(450), &screen(10)), Outcome::Waiting);
        assert!(matches!(watch.observe_picture(millis(900), &screen(10)), Outcome::Met(_)));
    }

    #[test]
    fn a_screen_that_is_never_measured_times_out_instead_of_being_still() {
        let mut still = Watch::new(&WaitCondition::Still, millis(1000), &[]);
        let mut changed_watch = Watch::new(&changed(), millis(1000), &[]);
        for step in 0..6_u64 {
            let elapsed = millis(150 * step);
            assert_eq!(still.observe_picture(elapsed, &[]), Outcome::Waiting);
            assert_eq!(changed_watch.observe_picture(elapsed, &[]), Outcome::Waiting);
        }
        assert_eq!(
            still.observe_picture(millis(1000), &[]),
            Outcome::TimedOut("no picture of the screen could be taken in 1.0 s".to_owned())
        );
        assert_eq!(
            changed_watch.observe_picture(millis(1000), &[]),
            Outcome::TimedOut("no picture of the screen could be taken in 1.0 s".to_owned())
        );
    }

    #[test]
    fn text_is_found_across_unicode_case() {
        let mut upper_wanted =
            Watch::new(&WaitCondition::Text("\u{c9}T\u{c9}".to_owned()), millis(5000), &[]);
        assert!(matches!(
            upper_wanted.observe_text(millis(0), Some("un bel \u{e9}t\u{e9}")),
            Outcome::Met(_)
        ));
        let mut lower_wanted =
            Watch::new(&WaitCondition::Text("\u{e9}t\u{e9}".to_owned()), millis(5000), &[]);
        assert!(matches!(
            lower_wanted.observe_text(millis(0), Some("UN BEL \u{c9}T\u{c9}")),
            Outcome::Met(_)
        ));
        let mut accent_matters = Watch::new(&WaitCondition::Text("ete".to_owned()), millis(5000), &[]);
        assert_eq!(accent_matters.observe_text(millis(0), Some("\u{e9}t\u{e9}")), Outcome::Waiting);
    }

    #[test]
    fn text_matches_across_line_breaks_tabs_and_no_break_spaces() {
        let mut watch = Watch::new(&WaitCondition::Text("all   done".to_owned()), millis(5000), &[]);
        assert!(matches!(watch.observe_text(millis(0), Some("ALL\t\n DONE")), Outcome::Met(_)));
        let mut nbsp = Watch::new(&WaitCondition::Text("all done".to_owned()), millis(5000), &[]);
        assert!(matches!(nbsp.observe_text(millis(0), Some("all\u{a0}done")), Outcome::Met(_)));
        let mut inside_word = Watch::new(&WaitCondition::Text("done".to_owned()), millis(5000), &[]);
        assert!(
            matches!(inside_word.observe_text(millis(0), Some("undone")), Outcome::Met(_)),
            "a substring is enough"
        );
    }

    #[test]
    fn text_watches_ignore_pictures_and_picture_watches_ignore_text() {
        let mut text = Watch::new(&WaitCondition::Text("x".to_owned()), millis(1000), &[]);
        assert_eq!(text.observe_picture(millis(0), &screen(1)), Outcome::Waiting);
        assert_eq!(text.observe_picture(millis(150), &screen(250)), Outcome::Waiting);
        assert!(matches!(text.observe_picture(millis(1000), &screen(1)), Outcome::TimedOut(_)));

        let mut picture = Watch::new(&changed(), millis(1000), &[]);
        assert_eq!(picture.observe_text(millis(0), Some("changed")), Outcome::Waiting);
        assert!(matches!(picture.observe_text(millis(1000), Some("anything")), Outcome::TimedOut(_)));
    }

    #[test]
    fn a_blank_needle_cannot_come_from_a_wait_line() {
        for line in ["wait for \" \"", "wait for \"   \"", "wait for \"\t \"", "wait for \"\""] {
            assert!(osd_command::parse_line(line).is_err(), "{line:?}");
        }
    }

    #[test]
    fn a_blank_needle_is_never_found() {
        let mut watch = Watch::new(&WaitCondition::Text("   ".to_owned()), millis(5000), &[]);
        assert_eq!(watch.observe_text(millis(0), Some("whatever")), Outcome::Waiting);
        assert_eq!(
            watch.observe_text(millis(5000), Some("whatever")),
            Outcome::TimedOut(format!("the text did not show in 5.0 s {LARGE}"))
        );
    }

    #[test]
    fn a_window_whose_text_is_never_read_says_so_when_it_times_out() {
        let mut watch = Watch::new(&WaitCondition::Text("Done".to_owned()), millis(600), &[]);
        assert_eq!(
            watch.observe_text(millis(600), None),
            Outcome::TimedOut("the front window's text could not be read in 0.6 s".to_owned())
        );
    }

    #[test]
    fn each_kind_of_wait_looks_at_its_own_thing_at_its_own_pace() {
        let region = WaitCondition::Changed { region: Some((Point::new(0.0, 0.0), Point::new(5.0, 5.0))) };
        for condition in [changed(), region, WaitCondition::Still] {
            let watch = Watch::new(&condition, millis(1000), &[]);
            assert_eq!(watch.need(), Need::Picture);
            assert_eq!(watch.poll(), PICTURE_POLL);
            assert_eq!(watch.poll(), millis(150));
        }
        let text = Watch::new(&WaitCondition::Text("x".to_owned()), millis(1000), &[]);
        assert_eq!(text.need(), Need::Text);
        assert_eq!(text.poll(), TEXT_POLL);
        assert_eq!(text.poll(), millis(300));
        assert!(TEXT_POLL > PICTURE_POLL);
    }

    #[test]
    fn a_zero_time_limit_times_out_at_the_first_look() {
        let mut watch = Watch::new(&WaitCondition::Text("x".to_owned()), Duration::ZERO, &[]);
        assert!(matches!(watch.observe_text(Duration::ZERO, Some("y")), Outcome::TimedOut(_)));
        let mut met = Watch::new(&WaitCondition::Text("x".to_owned()), Duration::ZERO, &[]);
        assert!(matches!(met.observe_text(Duration::ZERO, Some("x")), Outcome::Met(_)));
    }

    #[test]
    fn times_are_told_in_seconds_with_one_decimal() {
        let mut watch = Watch::new(&WaitCondition::Text("x".to_owned()), millis(30000), &[]);
        assert_eq!(
            watch.observe_text(millis(30000), Some("x")),
            Outcome::Met("Waited 30.0 s: the text is showing.".to_owned())
        );
        let mut short = Watch::new(&WaitCondition::Text("x".to_owned()), millis(1), &[]);
        assert_eq!(
            short.observe_text(millis(1), Some("y")),
            Outcome::TimedOut(format!("the text did not show in 0.0 s {LARGE}"))
        );
    }
}
