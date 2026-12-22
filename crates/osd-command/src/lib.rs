//! The OpenSkyDrive command language.
//!
//! The engine controls the Mac by emitting plain text, one command per line.
//! This crate turns those lines into typed [`Command`] values. It is pure and
//! platform independent, so it can be tested anywhere.
//!
//! Coordinates are pixels in the picture the model was last shown, with the
//! origin at the top-left corner.
//!
//! ```
//! use osd_command::{parse_line, Command, MouseButton};
//!
//! let command = parse_line("click right 640,360").unwrap();
//! assert!(matches!(command, Command::Click { button: MouseButton::Right, .. }));
//! ```

mod color;
mod draw;
pub mod grid;
mod key;
mod parse;
pub mod web_address;

pub use color::Color;
pub use draw::{Shape, ShapeKind, Style};
pub use key::{Key, KeyChord, Modifiers, NamedKey};
/// What `window` does to the frontmost window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    /// Fill the left half of the screen.
    Left,
    /// Fill the right half of the screen.
    Right,
    /// Fill the top half of the screen.
    Top,
    /// Fill the bottom half of the screen.
    Bottom,
    /// Fill the top-left quarter of the screen.
    TopLeft,
    /// Fill the top-right quarter of the screen.
    TopRight,
    /// Fill the bottom-left quarter of the screen.
    BottomLeft,
    /// Fill the bottom-right quarter of the screen.
    BottomRight,
    /// Center the window comfortably inside the usable screen area.
    Center,
    /// Fill the left third of the screen.
    LeftThird,
    /// Fill the middle third of the screen.
    CenterThird,
    /// Fill the right third of the screen.
    RightThird,
    /// Move the window onto the next connected display.
    NextDisplay,
    /// Fill the screen, below the menu bar and beside the Dock.
    Maximize,
    /// Send the window to the Dock.
    Minimize,
    /// Close the window.
    Close,
}

/// Which display a `display` command inspects or switches to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayTarget {
    /// List connected displays and mark the active one.
    List,
    /// Switch to the primary display.
    Main,
    /// Switch to the next display in order.
    Next,
    /// Switch to the display holding the frontmost window.
    Front,
    /// Switch to display `N` (1-based).
    Index(usize),
}

pub use parse::{
    MAX_ELEMENT_TEXT_CHARS, MAX_KEY_PRESSES, MAX_TARGETS, MAX_WAIT_TEXT_CHARS, ParseError, parse_batch,
    parse_line,
};

/// What a `wait` line waits for.
#[derive(Debug, Clone, PartialEq)]
pub enum WaitCondition {
    /// Until the picture changes, or only the part between two corners when given.
    Changed {
        /// Top-left and bottom-right corners, in picture pixels; `None` watches all of it.
        region: Option<(Point, Point)>,
    },
    /// Until the picture stops changing.
    Still,
    /// Until this text shows in the front window, as Accessibility reads it.
    Text(String),
}

/// A point in picture pixels, origin top-left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Horizontal position in picture pixels.
    pub x: f64,
    /// Vertical position in picture pixels.
    pub y: f64,
}

impl Point {
    /// Creates a point from its two coordinates.
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Where a pointer move ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MoveTarget {
    /// An absolute position in the picture.
    Absolute(Point),
    /// An offset from the current pointer position, in picture pixels.
    Relative {
        /// Horizontal offset.
        dx: f64,
        /// Vertical offset.
        dy: f64,
    },
}

/// A mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    /// The primary button.
    Left,
    /// The secondary button.
    Right,
    /// The middle button.
    Middle,
}

/// Something that can be held down until `release`.
#[derive(Debug, Clone, PartialEq)]
pub enum HoldTarget {
    /// A mouse button.
    Button(MouseButton),
    /// A key or a modifier chord.
    Key(KeyChord),
}

/// What a pointer command aimed by description does once its positions are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimedAction {
    /// Move the pointer to the one target.
    Move,
    /// Click the one target.
    Click {
        /// Which button to click.
        button: MouseButton,
        /// Number of clicks: 1 single, 2 double, 3 triple.
        count: u8,
    },
    /// Drag from the first target through the rest.
    Drag {
        /// Which button is held during the drag.
        button: MouseButton,
    },
}

impl AimedAction {
    /// The command with coordinates that carries this action out at `points`, one per
    /// target and in the same order. `None` when the number of points does not fit.
    pub fn at(self, points: &[Point]) -> Option<Command> {
        match (self, points) {
            (Self::Move, [point]) => {
                Some(Command::Move { target: MoveTarget::Absolute(*point), speed: None })
            }
            (Self::Click { button, count }, [point]) => {
                Some(Command::Click { button, count, at: Some(*point) })
            }
            (Self::Drag { button }, [_, _, ..]) => Some(Command::Drag { button, path: points.to_vec() }),
            _ => None,
        }
    }
}

/// One parsed command.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Move the pointer. `speed` is screen points per second; `None` uses the session preset.
    Move {
        /// Where the move ends.
        target: MoveTarget,
        /// Optional speed override in screen points per second.
        speed: Option<f64>,
    },
    /// Click a mouse button, optionally moving to `at` first.
    Click {
        /// Which button to click.
        button: MouseButton,
        /// Number of clicks: 1 single, 2 double, 3 triple.
        count: u8,
        /// Optional position to click at; `None` clicks where the pointer is.
        at: Option<Point>,
    },
    /// Press at the first point, move through the rest, release at the last.
    Drag {
        /// Which button is held during the drag.
        button: MouseButton,
        /// At least two points.
        path: Vec<Point>,
    },
    /// Scroll by whole pixels. Positive `dy` scrolls the content down.
    Scroll {
        /// Vertical amount in pixels.
        dy: i32,
        /// Horizontal amount in pixels.
        dx: i32,
    },
    /// Press and release a key chord.
    Press(KeyChord),
    /// Press several key chords one after another, the whole row `times` times over.
    Keys {
        /// The chords, in the order they are pressed. Never empty.
        chords: Vec<KeyChord>,
        /// How many times the row is pressed. At least 1.
        times: u32,
    },
    /// Hold a key, modifier chord or mouse button until `release`.
    Hold(HoldTarget),
    /// Release everything currently held.
    Release,
    /// Type literal text.
    Text(String),
    /// Trigger a named system shortcut, for example `spotlight`.
    Hotkey(String),
    /// Pause for the given number of milliseconds.
    Sleep {
        /// Pause length in milliseconds.
        milliseconds: u64,
    },
    /// Wait until something happens on the screen, at most `up_to_milliseconds`. Not
    /// happening in that time fails the line, so the rest of the batch does not run.
    Wait {
        /// What is waited for.
        condition: WaitCondition,
        /// The longest wait in milliseconds.
        up_to_milliseconds: u64,
    },
    /// Watch the screen over `milliseconds` (1 000 to 10 000), capturing up to 4 frames across
    /// that span so the model can observe motion, progress bars, or animations.
    Watch {
        /// Observation span in milliseconds.
        milliseconds: u64,
    },
    /// Bring an app to the front by name, starting it if it is not running.
    Open(String),
    /// Open a web page (http or https only) in the default browser.
    OpenAddress(String),
    /// Arrange the frontmost window.
    Window(WindowAction),
    /// List connected displays or switch which display OpenSkyDrive watches and controls.
    Display(DisplayTarget),
    /// Ask where things are in the picture: descriptions separated by `;`.
    Find(String),
    /// A pointer command aimed at things described in words instead of at coordinates. The
    /// positions are looked up when it runs.
    Aimed {
        /// What to do at the positions.
        action: AimedAction,
        /// One description for a move or a click; two or more for a drag.
        targets: Vec<String>,
    },
    /// Ask for an enlarged picture of the area around a point.
    Zoom(Point),
    /// Ask for a text snapshot of the accessibility tree.
    Inspect,
    /// Ask for the front window as a short page of text, with its controls numbered.
    Read,
    /// Act on a control numbered by the last `read`.
    Element {
        /// The control's number, `#N`.
        number: usize,
        /// What to do with it.
        action: ElementAction,
    },
    /// Name a grid of cells on the screen, so its cells can be used as positions.
    Grid {
        /// The grid's name, used as `NAME:e4`.
        name: String,
        /// Where it is and how it is cut.
        grid: grid::Grid,
    },
    /// End the current turn.
    Stop,
    /// Draw or replace an annotation on the overlay.
    Draw(Shape),
    /// Remove annotations: one by id, or all when `id` is `None`.
    Clear {
        /// The annotation to remove; `None` removes all of them.
        id: Option<String>,
    },
}

/// What to do with a control numbered by `read`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementAction {
    /// Click it.
    Press,
    /// Click it, select what it holds, and type this text in its place.
    Fill(String),
    /// Click it to open its list, then choose the option with this name.
    Pick(String),
}

impl Command {
    /// True for commands that only change the overlay and never touch input.
    pub fn is_annotation(&self) -> bool {
        matches!(self, Command::Draw(_) | Command::Clear { .. })
    }
}
