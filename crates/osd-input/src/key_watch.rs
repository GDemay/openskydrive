//! Decides what the person's own key presses mean while the assistant has the keyboard.
//!
//! Any physical key press is the person taking the keyboard back. Pressing Escape twice in
//! quick succession is the stop gesture. Events the app posted itself are ignored.

use std::time::{Duration, Instant};

/// Virtual key code of the Escape key.
pub const ESCAPE_KEY_CODE: u16 = 53;
/// Two Escape presses this close together are the stop gesture.
pub const STOP_GESTURE_WINDOW: Duration = Duration::from_millis(600);

/// One key going down, as seen by the system-wide key monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyDown {
    /// The virtual key code.
    pub key_code: u16,
    /// True when the app posted this event itself.
    pub is_synthetic: bool,
    /// True when the key is being held and macOS is repeating it.
    pub is_repeat: bool,
}

/// What a key press by the person means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PersonKey {
    /// The person pressed a key: they are using the keyboard themselves.
    Pressed,
    /// The person made the stop gesture: stop talking and acting now.
    Stop,
}

/// Tracks key presses to recognise the stop gesture.
#[derive(Debug, Default)]
pub struct KeyWatch {
    last_escape: Option<Instant>,
}

impl KeyWatch {
    /// Classifies one key press at time `now`. Returns `None` for the app's own events and for
    /// repeats of a held key.
    pub fn on_key_down(&mut self, key: KeyDown, now: Instant) -> Option<PersonKey> {
        if key.is_synthetic || key.is_repeat {
            return None;
        }
        if key.key_code != ESCAPE_KEY_CODE {
            self.last_escape = None;
            return Some(PersonKey::Pressed);
        }
        let is_second = self
            .last_escape
            .is_some_and(|earlier| now.saturating_duration_since(earlier) <= STOP_GESTURE_WINDOW);
        // After a stop the gesture starts over, so a third press is not a second stop.
        self.last_escape = if is_second { None } else { Some(now) };
        Some(if is_second { PersonKey::Stop } else { PersonKey::Pressed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A_KEY: u16 = 0;

    fn physical(key_code: u16) -> KeyDown {
        KeyDown { key_code, is_synthetic: false, is_repeat: false }
    }

    #[test]
    fn a_physical_key_is_the_person_typing() {
        let mut watch = KeyWatch::default();
        assert_eq!(watch.on_key_down(physical(A_KEY), Instant::now()), Some(PersonKey::Pressed));
    }

    #[test]
    fn the_apps_own_keys_and_repeats_are_ignored() {
        let mut watch = KeyWatch::default();
        let now = Instant::now();
        let synthetic = KeyDown { key_code: ESCAPE_KEY_CODE, is_synthetic: true, is_repeat: false };
        assert_eq!(watch.on_key_down(synthetic, now), None);
        assert_eq!(watch.on_key_down(synthetic, now), None, "two synthetic escapes are not a stop");
        let repeat = KeyDown { key_code: A_KEY, is_synthetic: false, is_repeat: true };
        assert_eq!(watch.on_key_down(repeat, now), None);
    }

    #[test]
    fn two_quick_escapes_stop() {
        let mut watch = KeyWatch::default();
        let start = Instant::now();
        assert_eq!(watch.on_key_down(physical(ESCAPE_KEY_CODE), start), Some(PersonKey::Pressed));
        let second = start + Duration::from_millis(300);
        assert_eq!(watch.on_key_down(physical(ESCAPE_KEY_CODE), second), Some(PersonKey::Stop));
        // The gesture starts over.
        let third = second + Duration::from_millis(100);
        assert_eq!(watch.on_key_down(physical(ESCAPE_KEY_CODE), third), Some(PersonKey::Pressed));
    }

    #[test]
    fn slow_escapes_do_not_stop() {
        let mut watch = KeyWatch::default();
        let start = Instant::now();
        watch.on_key_down(physical(ESCAPE_KEY_CODE), start);
        let late = start + STOP_GESTURE_WINDOW + Duration::from_millis(1);
        assert_eq!(watch.on_key_down(physical(ESCAPE_KEY_CODE), late), Some(PersonKey::Pressed));
        // That late press starts a new gesture.
        let again = late + Duration::from_millis(100);
        assert_eq!(watch.on_key_down(physical(ESCAPE_KEY_CODE), again), Some(PersonKey::Stop));
    }

    #[test]
    fn another_key_between_escapes_breaks_the_gesture() {
        let mut watch = KeyWatch::default();
        let start = Instant::now();
        watch.on_key_down(physical(ESCAPE_KEY_CODE), start);
        watch.on_key_down(physical(A_KEY), start + Duration::from_millis(50));
        let second = start + Duration::from_millis(100);
        assert_eq!(watch.on_key_down(physical(ESCAPE_KEY_CODE), second), Some(PersonKey::Pressed));
    }

    #[test]
    fn a_synthetic_escape_between_does_not_break_or_complete_the_gesture() {
        let mut watch = KeyWatch::default();
        let start = Instant::now();
        watch.on_key_down(physical(ESCAPE_KEY_CODE), start);
        let synthetic = KeyDown { key_code: ESCAPE_KEY_CODE, is_synthetic: true, is_repeat: false };
        assert_eq!(watch.on_key_down(synthetic, start + Duration::from_millis(50)), None);
        let second = start + Duration::from_millis(100);
        assert_eq!(watch.on_key_down(physical(ESCAPE_KEY_CODE), second), Some(PersonKey::Stop));
    }
}
