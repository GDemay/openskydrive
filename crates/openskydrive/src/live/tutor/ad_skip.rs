//! What `explain` and `board` `frame` do about a YouTube ad in the way of the video: skip it
//! when it shows a skip button, otherwise wait a little for the button or the ad's end, and
//! give up after a few seconds so the model can wait and ask again.
//!
//! Pure: [`AdSkipper`] turns each reading of the player into the next action, measured from
//! when the ad was first seen, so every rule is tested without a browser or a clock.

use osd_inspect::video::AdState;
use std::time::Duration;

/// The most skip presses in one `explain`: YouTube may chain a second ad after the first.
pub(super) const MAX_SKIPS: u32 = 2;
/// How often the page is read again after a press, while the ad goes away.
pub(super) const SETTLE_POLL: Duration = Duration::from_millis(300);
/// How long after a press the ad is given to go away before the page counts as unchanged.
pub(super) const SETTLE_TIME: Duration = Duration::from_millis(2500);
/// How often the page is read while waiting for a skip button or the ad's end.
pub(super) const WAIT_POLL: Duration = Duration::from_secs(1);
/// How long, from when the ad was first seen, it is waited for before giving up.
pub(super) const WAIT_BUDGET: Duration = Duration::from_secs(8);
/// How long the model is told to wait before calling `explain` again, after giving up.
pub(super) const RETRY_AFTER_S: u64 = 15;

/// What to do next about an ad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AdAction {
    /// Press the ad's skip button.
    Skip,
    /// Read the page again after this long.
    Wait(Duration),
    /// No ad plays: go on with the lesson.
    Proceed,
    /// The ad still plays and the time is up: no lesson now.
    GiveUp,
}

/// The skip presses made so far for one `explain`.
#[derive(Debug, Default)]
pub(super) struct AdSkipper {
    skips: u32,
    /// When the last press went, from when the ad was first seen; `None` once it failed.
    last_press_at: Option<Duration>,
}

impl AdSkipper {
    /// The next action for the player read as `ad`, `elapsed` after the ad was first seen.
    /// A `Skip` counts as made: report a press that did not go with [`Self::press_failed`].
    pub(super) fn next(&mut self, ad: AdState, elapsed: Duration) -> AdAction {
        if !ad.is_playing {
            return AdAction::Proceed;
        }
        // Right after a press the button can still be read while the ad goes away.
        if let Some(pressed_at) = self.last_press_at {
            let settled_at = pressed_at + SETTLE_TIME;
            if elapsed < settled_at {
                return AdAction::Wait(SETTLE_POLL.min(settled_at - elapsed));
            }
        }
        if elapsed >= WAIT_BUDGET {
            return AdAction::GiveUp;
        }
        if ad.has_skip_button && self.skips < MAX_SKIPS {
            self.skips += 1;
            self.last_press_at = Some(elapsed);
            return AdAction::Skip;
        }
        AdAction::Wait(WAIT_POLL.min(WAIT_BUDGET - elapsed))
    }

    /// The last `Skip` did not press the button: the page is not waited on as if it had.
    pub(super) fn press_failed(&mut self) {
        self.last_press_at = None;
    }

    /// How many presses were tried.
    pub(super) fn skips(&self) -> u32 {
        self.skips
    }
}

/// The result for the model when the ad could not be skipped in time.
pub(super) fn still_playing_result() -> String {
    format!(
        "No lesson yet: an ad is still playing and cannot be skipped yet. Tell the person you will \
         explain once it ends, {}",
        retry_directions("`explain`")
    )
}

/// The result for `board` `frame` when the ad could not be skipped in time: no board was
/// opened and nothing was pressed on the video.
pub(super) fn frame_ad_result() -> String {
    format!(
        "Not done: an ad is playing in the video and cannot be skipped yet, so no frame was taken and \
         the board was not opened. Tell the person you will show the frame once it ends, {}",
        retry_directions("`board` `frame`")
    )
}

/// How long to wait and what to call again, as the end of a sentence.
fn retry_directions(call: &str) -> String {
    format!("wait about {RETRY_AFTER_S} seconds (`sleep {}`), then call {call} again.", RETRY_AFTER_S * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AD: AdState = AdState { is_playing: true, has_skip_button: false };
    const SKIPPABLE: AdState = AdState { is_playing: true, has_skip_button: true };
    const VIDEO: AdState = AdState { is_playing: false, has_skip_button: false };

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    #[test]
    fn no_ad_goes_on_with_the_lesson() {
        assert_eq!(AdSkipper::default().next(VIDEO, Duration::ZERO), AdAction::Proceed);
    }

    #[test]
    fn a_skip_button_is_pressed_at_once_then_the_page_is_watched_closely() {
        let mut skipper = AdSkipper::default();
        assert_eq!(skipper.next(SKIPPABLE, Duration::ZERO), AdAction::Skip);
        // The button can still be read just after the press: no second press yet.
        assert_eq!(skipper.next(SKIPPABLE, ms(300)), AdAction::Wait(SETTLE_POLL));
        assert_eq!(skipper.next(AD, ms(2400)), AdAction::Wait(ms(100)));
        assert_eq!(skipper.next(VIDEO, ms(2700)), AdAction::Proceed);
        assert_eq!(skipper.skips(), 1);
    }

    #[test]
    fn a_chained_second_ad_is_skipped_once_its_button_shows() {
        let mut skipper = AdSkipper::default();
        assert_eq!(skipper.next(SKIPPABLE, Duration::ZERO), AdAction::Skip);
        // `Ad 2 of 2` counts down with no button after the first settles.
        assert_eq!(skipper.next(AD, ms(2600)), AdAction::Wait(WAIT_POLL));
        assert_eq!(skipper.next(SKIPPABLE, ms(3600)), AdAction::Skip);
        assert_eq!(skipper.next(VIDEO, ms(3900)), AdAction::Proceed);
        assert_eq!(skipper.skips(), 2);
    }

    #[test]
    fn at_most_two_presses_are_made() {
        let mut skipper = AdSkipper::default();
        assert_eq!(skipper.next(SKIPPABLE, Duration::ZERO), AdAction::Skip);
        assert_eq!(skipper.next(SKIPPABLE, ms(2500)), AdAction::Skip);
        assert_eq!(skipper.next(SKIPPABLE, ms(5000)), AdAction::Wait(WAIT_POLL));
        assert_eq!(skipper.next(SKIPPABLE, ms(7500)), AdAction::Wait(ms(500)));
        assert_eq!(skipper.next(SKIPPABLE, ms(8000)), AdAction::GiveUp);
        assert_eq!(skipper.skips(), MAX_SKIPS);
    }

    #[test]
    fn a_countdown_is_waited_on_each_second_until_its_button_shows() {
        let mut skipper = AdSkipper::default();
        assert_eq!(skipper.next(AD, Duration::ZERO), AdAction::Wait(WAIT_POLL));
        assert_eq!(skipper.next(AD, ms(1000)), AdAction::Wait(WAIT_POLL));
        assert_eq!(skipper.next(SKIPPABLE, ms(5100)), AdAction::Skip);
        assert_eq!(skipper.next(VIDEO, ms(5400)), AdAction::Proceed);
    }

    #[test]
    fn an_ad_that_never_ends_or_offers_a_skip_is_given_up_after_the_budget() {
        let mut skipper = AdSkipper::default();
        assert_eq!(skipper.next(AD, ms(7600)), AdAction::Wait(ms(400)));
        assert_eq!(skipper.next(AD, WAIT_BUDGET), AdAction::GiveUp);
        assert_eq!(skipper.next(AD, ms(9000)), AdAction::GiveUp);
        assert_eq!(skipper.skips(), 0);
    }

    #[test]
    fn a_press_late_in_the_budget_still_gets_its_time_to_settle() {
        let mut skipper = AdSkipper::default();
        assert_eq!(skipper.next(SKIPPABLE, ms(7000)), AdAction::Skip);
        assert_eq!(skipper.next(SKIPPABLE, ms(8500)), AdAction::Wait(SETTLE_POLL));
        assert_eq!(skipper.next(AD, ms(9500)), AdAction::GiveUp);
    }

    #[test]
    fn a_failed_press_goes_back_to_waiting_and_counts_as_a_try() {
        let mut skipper = AdSkipper::default();
        assert_eq!(skipper.next(SKIPPABLE, Duration::ZERO), AdAction::Skip);
        skipper.press_failed();
        assert_eq!(skipper.next(AD, ms(100)), AdAction::Wait(WAIT_POLL));
        assert_eq!(skipper.next(SKIPPABLE, ms(1100)), AdAction::Skip);
        skipper.press_failed();
        assert_eq!(skipper.next(SKIPPABLE, ms(2100)), AdAction::Wait(WAIT_POLL));
        assert_eq!(skipper.skips(), MAX_SKIPS);
    }

    #[test]
    fn the_give_up_result_says_to_wait_and_call_again() {
        let result = still_playing_result();
        assert!(result.contains("an ad is still playing and cannot be skipped yet"));
        assert!(result.contains("wait about 15 seconds (`sleep 15000`)"));
        assert!(result.ends_with("then call `explain` again."));
    }

    #[test]
    fn the_frame_give_up_result_says_nothing_was_shown_and_to_call_frame_again() {
        let result = frame_ad_result();
        assert!(result.starts_with("Not done: an ad is playing"), "{result}");
        assert!(result.contains("no frame was taken and the board was not opened"), "{result}");
        assert!(result.contains("wait about 15 seconds (`sleep 15000`)"), "{result}");
        assert!(result.ends_with("then call `board` `frame` again."), "{result}");
        assert!(!result.contains("explain"), "{result}");
    }
}
