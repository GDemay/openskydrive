//! Where low-level input events go.

use crate::{InputError, ScreenPoint};
use osd_command::{Modifiers, MouseButton};
use std::time::Duration;

/// What a mouse event does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    /// The pointer moved with no button held.
    Move,
    /// The pointer moved while `button` is held.
    Drag,
    /// `button` went down.
    Down,
    /// `button` went up.
    Up,
}

/// Receives the low-level events the executor produces.
///
/// The real implementation posts them to macOS; [`RecordingSink`] stores them for tests.
pub trait EventSink {
    /// Current pointer position in global screen points.
    ///
    /// # Errors
    /// Returns [`InputError::PointerUnavailable`] if the position cannot be read.
    fn pointer_position(&mut self) -> Result<ScreenPoint, InputError>;

    /// Posts one mouse event. `click_count` is 1 for a single click, 2 for the second click of a
    /// double click, and so on.
    ///
    /// # Errors
    /// Returns an [`InputError`] if the event could not be created.
    fn mouse(
        &mut self,
        action: MouseAction,
        button: MouseButton,
        at: ScreenPoint,
        click_count: u8,
        modifiers: Modifiers,
    ) -> Result<(), InputError>;

    /// Posts a key down or key up for a virtual keycode.
    ///
    /// # Errors
    /// Returns an [`InputError`] if the event could not be created.
    fn key(&mut self, keycode: u16, is_down: bool, modifiers: Modifiers) -> Result<(), InputError>;

    /// Types one character as Unicode, independent of the keyboard layout.
    ///
    /// # Errors
    /// Returns an [`InputError`] if the event could not be created.
    fn type_character(&mut self, character: char) -> Result<(), InputError>;

    /// Posts a pixel scroll. Positive `dy` scrolls the content down.
    ///
    /// # Errors
    /// Returns an [`InputError`] if the event could not be created.
    fn scroll(&mut self, dy: i32, dx: i32, modifiers: Modifiers) -> Result<(), InputError>;

    /// Waits before the next event.
    fn pause(&mut self, duration: Duration);
}

/// One event captured by [`RecordingSink`].
#[derive(Debug, Clone, PartialEq)]
pub enum RecordedEvent {
    /// A mouse event.
    Mouse {
        /// What happened.
        action: MouseAction,
        /// The button involved.
        button: MouseButton,
        /// Where it happened.
        at: ScreenPoint,
        /// Click sequence number.
        click_count: u8,
        /// Modifiers held at the time.
        modifiers: Modifiers,
    },
    /// A key event.
    Key {
        /// Virtual keycode.
        keycode: u16,
        /// True for key down.
        is_down: bool,
        /// Modifiers held at the time.
        modifiers: Modifiers,
    },
    /// A typed character.
    Character(char),
    /// A scroll.
    Scroll {
        /// Vertical pixels.
        dy: i32,
        /// Horizontal pixels.
        dx: i32,
    },
}

/// An [`EventSink`] that records events and never waits. For tests.
#[derive(Debug, Default)]
pub struct RecordingSink {
    /// Events in the order they were posted.
    pub events: Vec<RecordedEvent>,
    /// Total time the executor asked to wait.
    pub paused: Duration,
    position: Option<ScreenPoint>,
}

impl RecordingSink {
    /// Creates a sink whose pointer starts at `position`.
    pub fn starting_at(position: ScreenPoint) -> Self {
        Self { position: Some(position), ..Self::default() }
    }
}

impl EventSink for RecordingSink {
    fn pointer_position(&mut self) -> Result<ScreenPoint, InputError> {
        self.position.ok_or(InputError::PointerUnavailable)
    }

    fn mouse(
        &mut self,
        action: MouseAction,
        button: MouseButton,
        at: ScreenPoint,
        click_count: u8,
        modifiers: Modifiers,
    ) -> Result<(), InputError> {
        self.position = Some(at);
        self.events.push(RecordedEvent::Mouse { action, button, at, click_count, modifiers });
        Ok(())
    }

    fn key(&mut self, keycode: u16, is_down: bool, modifiers: Modifiers) -> Result<(), InputError> {
        self.events.push(RecordedEvent::Key { keycode, is_down, modifiers });
        Ok(())
    }

    fn type_character(&mut self, character: char) -> Result<(), InputError> {
        self.events.push(RecordedEvent::Character(character));
        Ok(())
    }

    fn scroll(&mut self, dy: i32, dx: i32, _modifiers: Modifiers) -> Result<(), InputError> {
        self.events.push(RecordedEvent::Scroll { dy, dx });
        Ok(())
    }

    fn pause(&mut self, duration: Duration) {
        self.paused += duration;
    }
}
