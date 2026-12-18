//! Turns [`osd_command::Command`] values into mouse and keyboard input.
//!
//! The logic (pointer timing, key mapping, hold tracking) is written against the [`EventSink`]
//! trait so it can be tested without touching the real machine. On macOS the [`macos`] module
//! provides the sink that posts real `CGEvent`s.

mod executor;
mod geometry;
mod key_watch;
mod keymap;
mod motion;
mod sink;

#[cfg(target_os = "macos")]
pub mod macos;

pub use executor::{Executor, ExecutorConfig, KEY_GAP};
pub use geometry::{PictureGeometry, ScreenPoint, WindowOnScreen, owners_under};
pub use key_watch::{
    ESCAPE_KEY_CODE, KeyDown, KeyWatch, PersonKey, RIGHT_OPTION_KEY_CODE, STOP_GESTURE_WINDOW,
    on_modifier_change,
};
pub use motion::CursorSpeed;
pub use sink::{EventSink, MouseAction, RecordedEvent, RecordingSink};

/// Why a command could not be turned into input. Messages are written to be sent back to the model.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum InputError {
    /// The command does not produce mouse or keyboard input (for example `inspect`).
    #[error("This command is not a mouse or keyboard command.")]
    NotInput,
    /// A coordinate was outside the picture the model was shown.
    #[error("Coordinates {x},{y} are outside the {width}x{height} picture.")]
    OutsidePicture {
        /// Requested x.
        x: f64,
        /// Requested y.
        y: f64,
        /// Picture width in pixels.
        width: f64,
        /// Picture height in pixels.
        height: f64,
    },
    /// The hotkey name is not in the table.
    #[error("Unsupported hotkey `{0}`.")]
    UnknownHotkey(String),
    /// The character has no key on the keyboard map.
    #[error("`{0}` has no key in the keyboard map. Use text for literal characters.")]
    UnmappedKey(char),
    /// The key or button is already held.
    #[error("That key or mouse button is already held. Use release first.")]
    AlreadyHeld,
    /// Text or a hotkey was requested while something is held.
    #[error("Use release before {0} when keys or mouse buttons are held.")]
    ReleaseFirst(&'static str),
    /// A step that is not a mouse or keyboard event failed; the text says what happened.
    #[error("{0}")]
    Other(String),
    /// The operating system refused to create or post an event.
    #[error("macOS could not create {0}.")]
    EventCreation(&'static str),
    /// The pointer position could not be read, so pointer commands cannot be placed safely.
    #[error("macOS could not report the pointer position.")]
    PointerUnavailable,
    /// The frontmost app holds secrets and is never controlled or read.
    #[error("{0} is protected; OpenSkyDrive does not control or read it.")]
    ProtectedApp(String),
    /// The session was cancelled; nothing further is executed.
    #[error("Input was cancelled.")]
    Cancelled,
    /// Accessibility permission is missing.
    #[error(
        "Input permission is missing. Allow this app in System Settings > Privacy & Security > Accessibility."
    )]
    PermissionDenied,
}
