//! Mouse and keyboard control mode (`AllowInput` vs `ObserveOnly`), plus the one-way
//! `pause_input` tool.
//!
//! Safety property: the model may switch a session into [`ControlMode::ObserveOnly`] when the
//! person asks it to stop touching the mouse and keyboard, but the model can NEVER switch
//! control back on itself. Only the person can re-enable input from the menu bar.

use crate::protocol::ToolSpec;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// The name of the one-way tool that puts the session into observe-only mode.
pub const TOOL_NAME: &str = "pause_input";

/// Whether OpenSkyDrive may send mouse, keyboard, app, or window control events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ControlMode {
    /// Normal mode: mouse, keyboard, app launching, and window commands are allowed.
    #[default]
    AllowInput,
    /// Hands-off mode: viewing, drawing, reading, inspecting, watching, zooming, switching
    /// displays, and teaching on the board stay enabled; all input and control is refused.
    ObserveOnly,
}

impl ControlMode {
    /// Short identifier for logs.
    pub fn word(self) -> &'static str {
        match self {
            Self::AllowInput => "allow-input",
            Self::ObserveOnly => "observe-only",
        }
    }

    /// True when mouse and keyboard control is disabled.
    pub fn is_observe_only(self) -> bool {
        self == Self::ObserveOnly
    }

    /// What the model is told about the current control mode.
    pub fn note(self) -> &'static str {
        match self {
            Self::AllowInput => {
                "Mouse and keyboard control is enabled. If the person asks you to stop touching the mouse or \
                 keyboard (hands-off or observe-only mode), call `pause_input`."
            }
            Self::ObserveOnly => {
                "Observe-only mode is ON: mouse, keyboard, app-launching, window, and added-tool actions \
                 are disabled. You can still see the screen, draw annotations on the overlay, read, \
                 inspect, zoom, watch, switch displays, and teach on the board. Only the person can \
                 re-enable mouse and keyboard control from the menu bar."
            }
        }
    }

    /// Error returned to the model when it attempts an input command while observe-only is on.
    pub const REFUSED_RESULT: &str = "Not done: observe-only mode is on (mouse and keyboard control is disabled). \
        You can draw on the screen, read, inspect, zoom, watch, or switch displays; only the person can \
        re-enable mouse and keyboard control from the menu bar.";

    fn to_bits(self) -> u8 {
        match self {
            Self::AllowInput => 0,
            Self::ObserveOnly => 1,
        }
    }

    fn from_bits(bits: u8) -> Self {
        match bits {
            1 => Self::ObserveOnly,
            _ => Self::AllowInput,
        }
    }
}

/// Control mode shared between the menu bar, conductor, worker, and network config builder.
#[derive(Debug, Clone)]
pub struct SharedControlMode(Arc<AtomicU8>);

impl Default for SharedControlMode {
    fn default() -> Self {
        Self::new(ControlMode::default())
    }
}

impl SharedControlMode {
    /// Creates a shared control mode starting at `mode`.
    pub fn new(mode: ControlMode) -> Self {
        Self(Arc::new(AtomicU8::new(mode.to_bits())))
    }

    /// Current control mode.
    pub fn get(&self) -> ControlMode {
        ControlMode::from_bits(self.0.load(Ordering::SeqCst))
    }

    /// True when observe-only mode is active.
    pub fn is_observe_only(&self) -> bool {
        self.get().is_observe_only()
    }

    /// Updates the control mode. Returns `true` if it changed.
    pub fn set(&self, mode: ControlMode) -> bool {
        self.0.swap(mode.to_bits(), Ordering::SeqCst) != mode.to_bits()
    }
}

/// The one-way `pause_input` tool offered to the model.
pub fn tool_spec() -> ToolSpec {
    ToolSpec {
        name: TOOL_NAME.to_owned(),
        description: "Turn on observe-only (hands-off) mode when the person asks you to stop touching \
                      the mouse and keyboard and only watch, talk, or draw. This is one-way: only \
                      the person can re-enable input from the menu bar."
            .to_owned(),
        parameters: json!({
            "type": "object",
            "properties": {},
            "required": [],
            "additionalProperties": false,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_control_mode_switches_and_reports_changes() {
        let shared = SharedControlMode::default();
        assert_eq!(shared.get(), ControlMode::AllowInput);
        assert!(!shared.is_observe_only());
        assert!(shared.set(ControlMode::ObserveOnly));
        assert!(shared.is_observe_only());
        assert!(!shared.set(ControlMode::ObserveOnly));
        assert!(shared.set(ControlMode::AllowInput));
        assert!(!shared.is_observe_only());
    }

    #[test]
    fn tool_spec_is_one_way_with_closed_empty_schema() {
        let spec = tool_spec();
        assert_eq!(spec.name, TOOL_NAME);
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert!(spec.description.contains("one-way"));
        assert!(ControlMode::ObserveOnly.note().contains("Only the person can re-enable"));
        assert!(ControlMode::AllowInput.note().contains("`pause_input`"));
        assert!(ControlMode::REFUSED_RESULT.starts_with("Not done: observe-only"));
    }
}
