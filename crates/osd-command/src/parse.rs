//! Text → [`Command`] parsing.

use crate::{
    AimedAction, Color, Command, DisplayTarget, ElementAction, HoldTarget, KeyChord, MouseButton, MoveTarget,
    Point, Shape, ShapeKind, Style, WaitCondition, WindowAction, grid, web_address,
};

/// Longest wait a single `wait` may ask for.
const MAX_WAIT_MILLISECONDS: u64 = 30_000;
/// Wait used when `up to` is not given.
const DEFAULT_WAIT_MILLISECONDS: u64 = 5_000;
/// Shortest observation span a `watch` line may ask for (1 second).
const MIN_WATCH_MILLISECONDS: u64 = 1_000;
/// Longest observation span a `watch` line may ask for (10 seconds).
const MAX_WATCH_MILLISECONDS: u64 = 10_000;
/// Most characters of text a `wait for` may look for.
pub const MAX_WAIT_TEXT_CHARS: usize = 200;

/// Longest pause a single `sleep` may request, so a bad command cannot stall a session.
const MAX_SLEEP_MILLISECONDS: u64 = 60_000;
/// Pause used by a bare `sleep`.
const DEFAULT_SLEEP_MILLISECONDS: u64 = 250;
/// Font size used by `label` when no size is given.
const DEFAULT_LABEL_SIZE: f64 = 18.0;

/// Why a line could not be parsed. The messages are written to be sent back to the model.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ParseError {
    /// The line had no command on it.
    #[error("Expected a command.")]
    Empty,
    /// The first word is not a known command.
    #[error("Unsupported command `{0}`.")]
    UnknownCommand(String),
    /// The command is known but its arguments are wrong.
    #[error("Invalid `{command}` command. Usage: {usage}")]
    Usage {
        /// The command that was being parsed.
        command: &'static str,
        /// The accepted form of the command.
        usage: &'static str,
    },
    /// A line inside a batch failed; nothing in the batch should be executed.
    #[error("Line {line}: {source}")]
    Batch {
        /// One-based line number inside the batch.
        line: usize,
        /// The underlying error.
        #[source]
        source: Box<ParseError>,
    },
}

/// Parses several commands, one per line. Blank lines are skipped.
///
/// # Errors
/// Returns [`ParseError::Batch`] for the first invalid line. The batch is all-or-nothing so a
/// half-understood reply is never partly executed.
pub fn parse_batch(text: &str) -> Result<Vec<Command>, ParseError> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            parse_line(line).map_err(|source| ParseError::Batch { line: index + 1, source: Box::new(source) })
        })
        .collect()
}

/// Parses one command line.
///
/// # Errors
/// Returns a [`ParseError`] describing what was wrong and the accepted usage.
pub fn parse_line(line: &str) -> Result<Command, ParseError> {
    let line = line.trim_start();
    let (verb, raw_rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    if verb.is_empty() {
        return Err(ParseError::Empty);
    }
    if verb.eq_ignore_ascii_case("text") {
        // Text is typed exactly as written after the one separator, so indentation and
        // trailing spaces survive. Only a line ending is removed.
        return parse_text(raw_rest.trim_end_matches(['\r', '\n']));
    }
    let rest = raw_rest.trim();
    match verb.to_ascii_lowercase().as_str() {
        "move" => parse_move(rest),
        "click" => parse_click(rest),
        "drag" => parse_drag(rest),
        "scroll" => parse_scroll(rest),
        // `press #` alone, or `# x3`, is the hash key.
        "press"
            if rest
                .strip_prefix('#')
                .is_some_and(|after| after.starts_with(|character: char| character.is_ascii_digit())) =>
        {
            parse_element(rest, "press")
        }
        "press" => parse_press(rest),
        "fill" => parse_element(raw_rest.trim_start().trim_end_matches(['\r', '\n']), "fill"),
        "pick" => parse_element(rest, "pick"),
        "hold" => parse_hold(rest),
        "release" => no_arguments(rest, Command::Release, "release", "release"),
        "hotkey" => parse_hotkey(rest),
        "sleep" => parse_sleep(rest),
        "wait" => parse_wait(rest),
        "watch" => parse_watch(rest),
        "open" => parse_open(rest),
        "window" => parse_window(rest),
        "display" => parse_display(rest),
        "find" => parse_find(rest),
        "zoom" => parse_point(rest)
            .map(Command::Zoom)
            .ok_or_else(|| usage("zoom", "zoom X,Y, for example zoom 640,400")),
        "inspect" => no_arguments(rest, Command::Inspect, "inspect", "inspect"),
        "read" => no_arguments(rest, Command::Read, "read", "read"),
        "grid" => parse_grid(rest),
        "stop" => no_arguments(rest, Command::Stop, "stop", "stop"),
        "clear" => parse_clear(rest),
        "rect" => parse_rect(rest),
        "circle" => parse_circle(rest),
        "line" => parse_line_shape(rest),
        "polyline" => parse_polyline(rest),
        "arc" => parse_arc(rest),
        "label" => parse_label(rest),
        _ => Err(ParseError::UnknownCommand(verb.to_owned())),
    }
}

fn usage(command: &'static str, usage: &'static str) -> ParseError {
    ParseError::Usage { command, usage }
}

fn no_arguments(
    rest: &str,
    command: Command,
    name: &'static str,
    form: &'static str,
) -> Result<Command, ParseError> {
    if rest.is_empty() { Ok(command) } else { Err(usage(name, form)) }
}

/// Largest magnitude accepted for any coordinate, radius, angle or speed. Far beyond any
/// screen, and small enough that later arithmetic can never overflow to infinity.
const MAX_NUMBER: f64 = 100_000.0;
/// Largest stroke width or text size accepted.
const MAX_SIZE: f64 = 400.0;
/// Most characters accepted in a label.
const MAX_LABEL_CHARS: usize = 400;

/// Parses comma-separated finite numbers such as `10,20.5`.
fn parse_numbers(token: &str) -> Option<Vec<f64>> {
    token
        .split(',')
        .map(|part| part.trim().parse::<f64>().ok().filter(|value| value.abs() <= MAX_NUMBER))
        .collect()
}

/// Parses `X,Y` as a point inside the picture (both coordinates non-negative).
fn parse_point(token: &str) -> Option<Point> {
    match parse_numbers(token)?.as_slice() {
        [x, y] if *x >= 0.0 && *y >= 0.0 => Some(Point::new(*x, *y)),
        _ => None,
    }
}

fn parse_button(token: &str) -> Option<MouseButton> {
    match token.to_ascii_lowercase().as_str() {
        "left" => Some(MouseButton::Left),
        "right" => Some(MouseButton::Right),
        "middle" => Some(MouseButton::Middle),
        _ => None,
    }
}

fn parse_move(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "move X,Y [SPEED], or a signed offset such as move +40,-10 or move 0,-50, or move on DESCRIPTION; SPEED is at least 1 screen point per second";
    let error = || usage("move", USAGE);
    if let Some((options, description)) = split_description(rest) {
        if !options.is_empty() {
            return Err(error());
        }
        return aimed(AimedAction::Move, description).ok_or_else(error);
    }
    let mut tokens = rest.split_whitespace();
    let target_token = tokens.next().ok_or_else(error)?;
    // A sign on either number marks an offset; picture positions are never negative.
    let is_relative = target_token.split(',').any(|part| part.trim().starts_with(['+', '-']));
    let target = if is_relative {
        match parse_numbers(target_token).ok_or_else(error)?.as_slice() {
            [dx, dy] => MoveTarget::Relative { dx: *dx, dy: *dy },
            _ => return Err(error()),
        }
    } else {
        MoveTarget::Absolute(parse_point(target_token).ok_or_else(error)?)
    };
    let speed = match tokens.next() {
        None => None,
        Some(token) => {
            let value: f64 = token.parse().map_err(|_| error())?;
            if !value.is_finite() || value < 1.0 {
                return Err(error());
            }
            Some(value)
        }
    };
    if tokens.next().is_some() {
        return Err(error());
    }
    Ok(Command::Move { target, speed })
}

fn parse_click(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "click [left|right|middle] [double|triple] [X,Y], or click [left|right|middle] [double|triple] on DESCRIPTION";
    let error = || usage("click", USAGE);
    let (rest, description) = match split_description(rest) {
        Some((options, description)) => (options, Some(description)),
        None => (rest, None),
    };
    let mut button = None;
    let mut count = None;
    let mut at = None;
    for token in rest.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        if let Some(parsed) = parse_button(&lower) {
            if button.replace(parsed).is_some() {
                return Err(error());
            }
        } else if lower == "double" || lower == "triple" {
            let clicks = if lower == "double" { 2 } else { 3 };
            if count.replace(clicks).is_some() {
                return Err(error());
            }
        } else if at.replace(parse_point(token).ok_or_else(error)?).is_some() {
            return Err(error());
        }
    }
    let (button, count) = (button.unwrap_or(MouseButton::Left), count.unwrap_or(1));
    match description {
        None => Ok(Command::Click { button, count, at }),
        // A position and a description together would leave it unclear which one counts.
        Some(_) if at.is_some() => Err(error()),
        Some(description) => aimed(AimedAction::Click { button, count }, description).ok_or_else(error),
    }
}

fn parse_drag(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str =
        "drag [left|right|middle] X1,Y1 X2,Y2 [X3,Y3 ...], or drag [left|right|middle] on FIRST; SECOND";
    let error = || usage("drag", USAGE);
    if let Some((options, description)) = split_description(rest) {
        let button = match options {
            "" => MouseButton::Left,
            option => parse_button(&option.to_ascii_lowercase()).ok_or_else(error)?,
        };
        return aimed(AimedAction::Drag { button }, description).ok_or_else(error);
    }
    let mut tokens = rest.split_whitespace().peekable();
    let button = match tokens.peek().and_then(|token| parse_button(token)) {
        Some(button) => {
            tokens.next();
            button
        }
        None => MouseButton::Left,
    };
    let path = tokens.map(parse_point).collect::<Option<Vec<_>>>().ok_or_else(error)?;
    if path.len() < 2 {
        return Err(error());
    }
    Ok(Command::Drag { button, path })
}

fn parse_scroll(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "scroll DY or scroll DY,DX with whole pixels; positive DY scrolls down";
    let error = || usage("scroll", USAGE);
    let amounts = rest
        .split(',')
        .map(|part| part.trim().parse::<i32>().ok())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(error)?;
    match amounts.as_slice() {
        [dy] => Ok(Command::Scroll { dy: *dy, dx: 0 }),
        [dy, dx] => Ok(Command::Scroll { dy: *dy, dx: *dx }),
        _ => Err(error()),
    }
}

/// The most key presses one `press` line may ask for, so a mistaken count cannot run away.
pub const MAX_KEY_PRESSES: u32 = 100;

/// Parses `press KEY`, and the row form `press KEY KEY ... [xN]`: the keys are pressed in
/// order and the whole row N times over.
fn parse_press(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "press KEY, for example press return or press cmd+shift+s; several keys are pressed in order and xN repeats them, as in press down left x10 (at most 100 presses a line)";
    let error = || usage("press", USAGE);
    let key_chord = |text: &str| KeyChord::parse(text).filter(|chord| chord.key.is_some());
    // One chord first, so that a chord written with spaces (`cmd + c`) stays one chord.
    if let Some(chord) = key_chord(rest) {
        return Ok(Command::Press(chord));
    }
    let mut tokens: Vec<&str> = rest.split_whitespace().collect();
    let times = match tokens.last().and_then(|token| repeat_count(token)) {
        Some(times) => {
            tokens.pop();
            times
        }
        None => 1,
    };
    if looks_like_a_bare_count(&tokens) {
        return Err(usage(
            "press",
            "press KEY xN repeats a key, as in press down x3; a digit after a named key is not a count",
        ));
    }
    let chords = tokens.into_iter().map(key_chord).collect::<Option<Vec<_>>>().ok_or_else(error)?;
    let presses = u32::try_from(chords.len()).ok().and_then(|count| count.checked_mul(times));
    if chords.is_empty() || times == 0 || !presses.is_some_and(|presses| presses <= MAX_KEY_PRESSES) {
        return Err(error());
    }
    Ok(Command::Keys { chords, times })
}

/// True for a row such as `down 3`: a digit key after a named key is almost always a count
/// written without its `x`. A row of only characters, such as `1 2 3`, is typed as it is.
fn looks_like_a_bare_count(tokens: &[&str]) -> bool {
    let Some((last, before)) = tokens.split_last() else { return false };
    let is_digit = last.len() == 1 && last.bytes().all(|byte| byte.is_ascii_digit());
    is_digit && before.iter().any(|token| token.chars().count() > 1)
}

/// Reads a repeat count written `xN`, as in `x10`. A bare `x` is the key, not a count.
fn repeat_count(token: &str) -> Option<u32> {
    let digits = token.strip_prefix(['x', 'X'])?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // A count too large to read is still a count; the limit check then refuses it.
    Some(digits.parse().unwrap_or(u32::MAX))
}

fn parse_hold(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "hold KEY or hold left|right|middle, for example hold shift";
    if let Some(button) = parse_button(rest) {
        return Ok(Command::Hold(HoldTarget::Button(button)));
    }
    KeyChord::parse(rest)
        .map(|chord| Command::Hold(HoldTarget::Key(chord)))
        .ok_or_else(|| usage("hold", USAGE))
}

fn parse_text(rest: &str) -> Result<Command, ParseError> {
    if rest.is_empty() {
        return Err(usage("text", "text TEXT"));
    }
    Ok(Command::Text(rest.to_owned()))
}

/// The most characters `fill` types or `pick` looks for.
pub const MAX_ELEMENT_TEXT_CHARS: usize = 2000;

/// Parses `press #N`, `fill #N TEXT` and `pick #N OPTION`.
fn parse_element(rest: &str, verb: &'static str) -> Result<Command, ParseError> {
    let error = || {
        usage(
            verb,
            match verb {
                "press" => "press #N clicks control N from the last read",
                "fill" => "fill #N TEXT replaces what field N from the last read holds with TEXT",
                _ => "pick #N OPTION opens menu N from the last read and chooses OPTION",
            },
        )
    };
    let rest = rest.strip_prefix('#').ok_or_else(error)?;
    let digits = rest.find(|character: char| !character.is_ascii_digit()).unwrap_or(rest.len());
    let number = rest[..digits]
        .parse::<usize>()
        .ok()
        .filter(|number| (1..=9999).contains(number))
        .ok_or_else(error)?;
    let text = &rest[digits..];
    let action = match verb {
        "press" if text.trim().is_empty() => ElementAction::Press,
        "fill" | "pick" => {
            // One separating space; the rest is the text, as written.
            let text = text.strip_prefix(' ').ok_or_else(error)?;
            let is_valid = !text.trim().is_empty()
                && text.chars().count() <= MAX_ELEMENT_TEXT_CHARS
                && !text.chars().any(char::is_control);
            if !is_valid {
                return Err(error());
            }
            if verb == "fill" {
                ElementAction::Fill(text.to_owned())
            } else {
                ElementAction::Pick(text.trim().to_owned())
            }
        }
        _ => return Err(error()),
    };
    Ok(Command::Element { number, action })
}

fn parse_hotkey(rest: &str) -> Result<Command, ParseError> {
    let is_name = !rest.is_empty()
        && rest.chars().all(|character| character.is_ascii_alphanumeric() || character == '_');
    if !is_name {
        return Err(usage("hotkey", "hotkey NAME, for example hotkey spotlight"));
    }
    Ok(Command::Hotkey(rest.to_ascii_lowercase()))
}

/// The most things one command may describe.
pub const MAX_TARGETS: usize = 8;

/// Splits the arguments of a pointer command at the word `on`: the options before it and the
/// description after it. `None` when the word is not there, so the arguments are coordinates.
/// No option or coordinate is spelled `on`, so its first use always starts the description.
fn split_description(rest: &str) -> Option<(&str, &str)> {
    let mut offset = 0;
    for word in rest.split_inclusive(char::is_whitespace) {
        if word.trim_end().eq_ignore_ascii_case("on") {
            return Some((rest[..offset].trim(), rest[offset + word.len()..].trim()));
        }
        offset += word.len();
    }
    None
}

/// True for text that may be sent as a description of what to look for: anything printable,
/// up to a length limit.
fn is_description(text: &str) -> bool {
    !text.is_empty()
        && text.chars().count() <= MAX_FIND_CHARS
        && text.chars().all(|character| !character.is_control())
}

/// Builds a pointer command aimed at the things `description` names, separated by `;`. A move
/// or a click takes exactly one; a drag takes two or more.
fn aimed(action: AimedAction, description: &str) -> Option<Command> {
    if !is_description(description) {
        return None;
    }
    let targets: Vec<String> =
        description.split(';').map(str::trim).filter(|part| !part.is_empty()).map(str::to_owned).collect();
    // `click on 640,400` is a position, not a description: looking it up would send a
    // picture away to find the text "640,400".
    if targets.iter().any(|target| parse_point(target).is_some()) {
        return None;
    }
    let is_count_right = match action {
        AimedAction::Drag { .. } => (2..=MAX_TARGETS).contains(&targets.len()),
        AimedAction::Move | AimedAction::Click { .. } => targets.len() == 1,
    };
    is_count_right.then_some(Command::Aimed { action, targets })
}

/// Most characters accepted in an app name.
const MAX_APP_NAME_CHARS: usize = 80;
/// The longest description `find` and the pointer commands accept.
const MAX_FIND_CHARS: usize = 400;

/// Parses `open APP NAME`. Only a plain name is accepted: nothing that could be read as an
/// option or a path, so the command can only ever name an installed app.
fn parse_open(rest: &str) -> Result<Command, ParseError> {
    let lowered = rest.get(..8).unwrap_or(rest).to_ascii_lowercase();
    if lowered.starts_with("http://") || lowered.starts_with("https://") {
        return web_address::web_address(rest).map(Command::OpenAddress).ok_or_else(|| {
            usage(
                "open",
                "open https://ADDRESS opens a web page in the default browser: http or https only, no spaces, nothing before the host such as name@",
            )
        });
    }
    let is_name = !rest.is_empty()
        && rest.chars().count() <= MAX_APP_NAME_CHARS
        && !rest.starts_with(['-', '.', '~'])
        && rest.chars().all(|character| !character.is_control() && !matches!(character, '/' | ':' | '\\'));
    if !is_name {
        return Err(usage(
            "open",
            "open APP NAME, for example open Safari, or open https://ADDRESS for a web page",
        ));
    }
    Ok(Command::Open(rest.to_owned()))
}

/// Parses `window ACTION` for tiling, moving across displays, minimizing, or closing.
fn parse_window(rest: &str) -> Result<Command, ParseError> {
    let action = match rest.to_ascii_lowercase().as_str() {
        "left" => WindowAction::Left,
        "right" => WindowAction::Right,
        "top" => WindowAction::Top,
        "bottom" => WindowAction::Bottom,
        "top-left" | "topleft" => WindowAction::TopLeft,
        "top-right" | "topright" => WindowAction::TopRight,
        "bottom-left" | "bottomleft" => WindowAction::BottomLeft,
        "bottom-right" | "bottomright" => WindowAction::BottomRight,
        "center" | "centre" => WindowAction::Center,
        "left-third" | "leftthird" => WindowAction::LeftThird,
        "center-third" | "centre-third" | "centerthird" | "middle-third" => WindowAction::CenterThird,
        "right-third" | "rightthird" => WindowAction::RightThird,
        "next-display" | "nextdisplay" => WindowAction::NextDisplay,
        "maximize" | "maximise" => WindowAction::Maximize,
        "minimize" | "minimise" => WindowAction::Minimize,
        "close" => WindowAction::Close,
        _ => {
            return Err(usage(
                "window",
                "window left|right|top|bottom|top-left|top-right|bottom-left|bottom-right|center|left-third|center-third|right-third|next-display|maximize|minimize|close; it acts on the frontmost window",
            ));
        }
    };
    Ok(Command::Window(action))
}

/// Parses `display list|main|next|front|N`.
fn parse_display(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "display list|main|next|front|N (1 to 16)";
    let target = match rest.to_ascii_lowercase().as_str() {
        "list" => DisplayTarget::List,
        "main" | "primary" => DisplayTarget::Main,
        "next" => DisplayTarget::Next,
        "front" => DisplayTarget::Front,
        other => match other.parse::<usize>() {
            Ok(index) if (1..=16).contains(&index) => DisplayTarget::Index(index),
            _ => return Err(usage("display", USAGE)),
        },
    };
    Ok(Command::Display(target))
}

/// Parses `find DESCRIPTION; DESCRIPTION`. The text is only ever sent as a description of
/// what to look for, so anything printable is accepted, up to a length limit.
fn parse_find(rest: &str) -> Result<Command, ParseError> {
    let parts: Vec<&str> = rest.split(';').map(str::trim).filter(|part| !part.is_empty()).collect();
    if !is_description(rest)
        || !(1..=MAX_TARGETS).contains(&parts.len())
        || parts.iter().any(|part| parse_point(part).is_some())
    {
        return Err(usage("find", "find DESCRIPTION, for example find the e4 square; the Send button"));
    }
    Ok(Command::Find(rest.to_owned()))
}

fn parse_sleep(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "sleep [MILLISECONDS] with at most 60000 milliseconds";
    if rest.is_empty() {
        return Ok(Command::Sleep { milliseconds: DEFAULT_SLEEP_MILLISECONDS });
    }
    match rest.parse::<u64>() {
        Ok(milliseconds) if milliseconds <= MAX_SLEEP_MILLISECONDS => Ok(Command::Sleep { milliseconds }),
        _ => Err(usage("sleep", USAGE)),
    }
}

fn parse_grid(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "grid NAME X1,Y1 X2,Y2 COLSxROWS [flipped], for example grid board 100,50 900,850 8x8; the corners are the grid's outer corners, a1 is the bottom-left cell (top-right when flipped), and its cells are then used as NAME:e4";
    let error = || usage("grid", USAGE);
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let (name, first, second, size, is_flipped) = match tokens.as_slice() {
        [name, first, second, size] => (name, first, second, size, false),
        [name, first, second, size, flipped] if flipped.eq_ignore_ascii_case("flipped") => {
            (name, first, second, size, true)
        }
        _ => return Err(error()),
    };
    if !grid::is_grid_name(name) {
        return Err(error());
    }
    let (Some(top_left), Some(bottom_right)) = (parse_point(first), parse_point(second)) else {
        return Err(error());
    };
    if bottom_right.x <= top_left.x || bottom_right.y <= top_left.y {
        return Err(error());
    }
    let (columns, rows) = size
        .to_ascii_lowercase()
        .split_once('x')
        .map_or((None, None), |(columns, rows)| (columns.parse::<u32>().ok(), rows.parse::<u32>().ok()));
    let side = 1..=grid::MAX_SIDE;
    let (Some(columns), Some(rows)) =
        (columns.filter(|value| side.contains(value)), rows.filter(|value| side.contains(value)))
    else {
        return Err(error());
    };
    Ok(Command::Grid {
        name: (*name).to_ascii_lowercase(),
        grid: grid::Grid { top_left, bottom_right, columns, rows, is_flipped },
    })
}

fn parse_wait(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "wait until changed [X1,Y1,X2,Y2] [up to MS], wait until still [up to MS], or wait for \"TEXT\" [up to MS]; MS is at most 30000 and 5000 when left out";
    let error = || usage("wait", USAGE);
    // The text is cut out first, so its own words are never read as options.
    let (head, text) = match rest.find(['"', '“']) {
        Some(start) => {
            let quote_length = rest[start..].chars().next().map_or(1, char::len_utf8);
            let inside = &rest[start + quote_length..];
            let end = inside.find(['"', '”']).ok_or_else(error)?;
            let closing_length = inside[end..].chars().next().map_or(1, char::len_utf8);
            let tail = &inside[end + closing_length..];
            (format!("{} {}", &rest[..start], tail), Some(inside[..end].trim()))
        }
        None => (rest.to_owned(), None),
    };
    let lowered = head.to_ascii_lowercase();
    let mut tokens: Vec<&str> = lowered.split_whitespace().collect();
    let up_to_milliseconds = match tokens.as_slice() {
        [.., "up", "to", amount] => {
            let amount =
                amount.parse::<u64>().ok().filter(|amount| (1..=MAX_WAIT_MILLISECONDS).contains(amount));
            let amount = amount.ok_or_else(error)?;
            tokens.truncate(tokens.len() - 3);
            amount
        }
        _ => DEFAULT_WAIT_MILLISECONDS,
    };
    let condition = match (tokens.as_slice(), text) {
        (["for"], Some(text)) => {
            if text.is_empty()
                || text.chars().count() > MAX_WAIT_TEXT_CHARS
                || text.chars().any(char::is_control)
            {
                return Err(error());
            }
            WaitCondition::Text(text.to_owned())
        }
        (["until", "changed"], None) => WaitCondition::Changed { region: None },
        (["until", "changed", corners], None) => match parse_numbers(corners).as_deref() {
            Some([left, top, right, bottom])
                if *left >= 0.0 && *top >= 0.0 && right > left && bottom > top =>
            {
                WaitCondition::Changed {
                    region: Some((Point::new(*left, *top), Point::new(*right, *bottom))),
                }
            }
            _ => return Err(error()),
        },
        (["until", "still"], None) => WaitCondition::Still,
        _ => return Err(error()),
    };
    Ok(Command::Wait { condition, up_to_milliseconds })
}

fn parse_watch(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "watch SECONDS, for example watch 3 or watch 2.5 (1 to 10 seconds)";
    let error = || usage("watch", USAGE);
    if rest.is_empty() || rest.split_whitespace().count() != 1 {
        return Err(error());
    }
    let seconds: f64 = rest.parse().map_err(|_| error())?;
    if !seconds.is_finite() || seconds < 1.0 || seconds > 10.0 {
        return Err(error());
    }
    let milliseconds = (seconds * 1000.0).round() as u64;
    let milliseconds = milliseconds.clamp(MIN_WATCH_MILLISECONDS, MAX_WATCH_MILLISECONDS);
    Ok(Command::Watch { milliseconds })
}

fn parse_clear(rest: &str) -> Result<Command, ParseError> {
    if rest.is_empty() {
        return Ok(Command::Clear { id: None });
    }
    if rest.split_whitespace().count() != 1 {
        return Err(usage("clear", "clear or clear ID"));
    }
    Ok(Command::Clear { id: Some(rest.to_owned()) })
}

/// Style options that follow a shape's geometry.
struct Options {
    id: Option<String>,
    style: Style,
    size: Option<f64>,
}

/// Parses `[COLOR] [fill C] [stroke C] [width N] [size N] [id NAME]` in any order.
fn parse_options<'a>(tokens: impl Iterator<Item = &'a str>) -> Option<Options> {
    let mut options = Options { id: None, style: Style::default(), size: None };
    let mut tokens = tokens;
    while let Some(token) = tokens.next() {
        match token.to_ascii_lowercase().as_str() {
            "fill" => options.style.fill = Some(Color::parse(tokens.next()?)?),
            "stroke" => options.style.stroke = Some(Color::parse(tokens.next()?)?),
            "width" => options.style.width = parse_positive(tokens.next()?)?,
            "size" => options.size = Some(parse_positive(tokens.next()?)?),
            "id" => options.id = Some(tokens.next()?.to_owned()),
            _ => options.style.stroke = Some(Color::parse(token)?),
        }
    }
    Some(options)
}

fn parse_positive(token: &str) -> Option<f64> {
    token.parse::<f64>().ok().filter(|value| *value > 0.0 && *value <= MAX_SIZE)
}

/// Splits `rest` into a leading geometry token and the style options after it.
fn geometry_and_options(rest: &str) -> Option<(Vec<f64>, Options)> {
    let mut tokens = rest.split_whitespace();
    let numbers = parse_numbers(tokens.next()?)?;
    if numbers.iter().any(|value| *value < 0.0) {
        return None;
    }
    Some((numbers, parse_options(tokens)?))
}

fn shape(kind: ShapeKind, options: Options) -> Command {
    Command::Draw(Shape { id: options.id, kind, style: options.style })
}

fn parse_rect(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str =
        "rect X1,Y1,X2,Y2 [COLOR] [fill C] [stroke C] [width N] [id NAME] with top-left before bottom-right";
    let (numbers, options) = geometry_and_options(rest).ok_or_else(|| usage("rect", USAGE))?;
    match numbers.as_slice() {
        [x1, y1, x2, y2] if x2 > x1 && y2 > y1 => Ok(shape(
            ShapeKind::Rect { top_left: Point::new(*x1, *y1), bottom_right: Point::new(*x2, *y2) },
            options,
        )),
        _ => Err(usage("rect", USAGE)),
    }
}

fn parse_circle(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "circle CX,CY,R [COLOR] [fill C] [stroke C] [width N] [id NAME]";
    let (numbers, options) = geometry_and_options(rest).ok_or_else(|| usage("circle", USAGE))?;
    match numbers.as_slice() {
        [cx, cy, radius] if *radius > 0.0 => {
            Ok(shape(ShapeKind::Circle { center: Point::new(*cx, *cy), radius: *radius }, options))
        }
        _ => Err(usage("circle", USAGE)),
    }
}

fn parse_line_shape(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "line X1,Y1,X2,Y2 [COLOR] [stroke C] [width N] [id NAME] with distinct endpoints";
    let (numbers, options) = geometry_and_options(rest).ok_or_else(|| usage("line", USAGE))?;
    match numbers.as_slice() {
        [x1, y1, x2, y2] if (x1, y1) != (x2, y2) => {
            Ok(shape(ShapeKind::Line { from: Point::new(*x1, *y1), to: Point::new(*x2, *y2) }, options))
        }
        _ => Err(usage("line", USAGE)),
    }
}

fn parse_polyline(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "polyline X1,Y1 X2,Y2 [X3,Y3 ...] [COLOR] [stroke C] [width N] [id NAME]";
    let error = || usage("polyline", USAGE);
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    let point_count = tokens.iter().take_while(|token| parse_point(token).is_some()).count();
    if point_count < 2 {
        return Err(error());
    }
    let points = tokens[..point_count].iter().filter_map(|token| parse_point(token)).collect();
    let options = parse_options(tokens[point_count..].iter().copied()).ok_or_else(error)?;
    Ok(shape(ShapeKind::Polyline { points }, options))
}

fn parse_arc(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "arc CX,CY,R,START,END [COLOR] [stroke C] [width N] [id NAME] with angles in degrees";
    let error = || usage("arc", USAGE);
    let mut tokens = rest.split_whitespace();
    // Angles may be negative, so this cannot use the non-negative geometry helper.
    let numbers = tokens.next().and_then(parse_numbers).ok_or_else(error)?;
    let options = parse_options(tokens).ok_or_else(error)?;
    match numbers.as_slice() {
        [cx, cy, radius, start, end] if *cx >= 0.0 && *cy >= 0.0 && *radius > 0.0 => Ok(shape(
            ShapeKind::Arc {
                center: Point::new(*cx, *cy),
                radius: *radius,
                start_degrees: *start,
                end_degrees: *end,
            },
            options,
        )),
        _ => Err(error()),
    }
}

fn parse_label(rest: &str) -> Result<Command, ParseError> {
    const USAGE: &str = "label X,Y [COLOR] [size N] [id NAME] : TEXT";
    let error = || usage("label", USAGE);
    let (head, text) = rest.split_once(':').ok_or_else(error)?;
    let text = text.trim();
    if text.chars().count() > MAX_LABEL_CHARS {
        return Err(error());
    }
    if text.is_empty() {
        return Err(error());
    }
    let mut tokens = head.split_whitespace();
    let origin = tokens.next().and_then(parse_point).ok_or_else(error)?;
    let options = parse_options(tokens).ok_or_else(error)?;
    let size = options.size.unwrap_or(DEFAULT_LABEL_SIZE);
    Ok(shape(ShapeKind::Label { origin, text: text.to_owned(), size }, options))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Key, NamedKey};

    fn parse(line: &str) -> Command {
        parse_line(line).unwrap_or_else(|error| panic!("`{line}` should parse: {error}"))
    }

    fn is_usage_error(line: &str, command: &str) -> bool {
        matches!(parse_line(line), Err(ParseError::Usage { command: name, .. }) if name == command)
    }

    fn wait(condition: WaitCondition, up_to_milliseconds: u64) -> Command {
        Command::Wait { condition, up_to_milliseconds }
    }

    #[test]
    fn wait_lines_name_what_they_wait_for_and_for_how_long() {
        assert_eq!(parse("wait until changed"), wait(WaitCondition::Changed { region: None }, 5000));
        assert_eq!(
            parse("wait until changed 10,20,300,400 up to 3000"),
            wait(
                WaitCondition::Changed { region: Some((Point::new(10.0, 20.0), Point::new(300.0, 400.0))) },
                3000
            )
        );
        assert_eq!(parse("Wait Until Still up to 800"), wait(WaitCondition::Still, 800));
        assert_eq!(parse("wait for \"Results\""), wait(WaitCondition::Text("Results".to_owned()), 5000));
        assert_eq!(
            parse("wait for “Up To Date” up to 30000"),
            wait(WaitCondition::Text("Up To Date".to_owned()), 30000),
            "words inside the text are not options, and curly quotes work"
        );
    }

    #[test]
    fn wait_lines_that_cannot_be_read_say_how_to_write_them() {
        for line in [
            "wait",
            "wait until",
            "wait until soon",
            "wait until still 10,10,20,20",
            "wait until changed 10,10,5,20",
            "wait until changed 10,10,20",
            "wait until changed up to 0",
            "wait until changed up to 30001",
            "wait until still up to",
            "wait for Results",
            "wait for \"\"",
            "wait for \"unclosed",
            "wait until \"Results\"",
            "wait for \"a\" \"b\" extra",
        ] {
            assert!(is_usage_error(line, "wait"), "{line}");
        }
        let long = format!("wait for \"{}\"", "a".repeat(MAX_WAIT_TEXT_CHARS + 1));
        assert!(is_usage_error(&long, "wait"));
    }

    fn text_wait(text: &str, up_to_milliseconds: u64) -> Command {
        wait(WaitCondition::Text(text.to_owned()), up_to_milliseconds)
    }

    #[test]
    fn wait_lines_ignore_the_case_of_every_word_but_keep_the_case_of_the_text() {
        assert_eq!(parse("WAIT FOR \"X\" UP TO 10"), text_wait("X", 10));
        assert_eq!(parse("Wait For \"Mixed Case\" Up To 7"), text_wait("Mixed Case", 7));
        assert_eq!(
            parse("WAIT UNTIL CHANGED 1,2,3,4 UP TO 9"),
            wait(WaitCondition::Changed { region: Some((Point::new(1.0, 2.0), Point::new(3.0, 4.0))) }, 9)
        );
    }

    #[test]
    fn wait_lines_accept_tabs_and_extra_spaces_between_words() {
        assert_eq!(parse("wait\tfor\t\"X\"\tup\tto\t10"), text_wait("X", 10));
        assert_eq!(parse("   wait    until    still    up    to    20   "), wait(WaitCondition::Still, 20));
        assert_eq!(
            parse("wait  until \t changed  \t 1,2,3,4 \t"),
            wait(WaitCondition::Changed { region: Some((Point::new(1.0, 2.0), Point::new(3.0, 4.0))) }, 5000)
        );
        assert_eq!(parse("wait for \"  padded  \""), text_wait("padded", 5000), "the text is trimmed");
        assert_eq!(
            parse("wait for \"two  spaces\""),
            text_wait("two  spaces", 5000),
            "inner spacing is kept"
        );
    }

    #[test]
    fn wait_regions_may_have_decimals_but_not_negatives_or_spaces_inside() {
        assert_eq!(
            parse("wait until changed 0.5,10.25,100.75,200.5"),
            wait(
                WaitCondition::Changed { region: Some((Point::new(0.5, 10.25), Point::new(100.75, 200.5))) },
                5000
            )
        );
        for line in [
            "wait until changed -1,0,10,10",
            "wait until changed 0,-1,10,10",
            "wait until changed 0,0,-5,10",
            "wait until changed -10,-10,-5,-5",
            "wait until changed 1, 2, 3, 4",
            "wait until changed 10,10,10,20",
            "wait until changed 10,10,20,10",
            "wait until changed a,b,c,d",
            "wait until changed 1,2,3,4,5",
            "wait until changed NaN,0,10,10",
            "wait until changed 0,0,inf,10",
        ] {
            assert!(is_usage_error(line, "wait"), "{line}");
        }
    }

    #[test]
    fn wait_up_to_comes_last_so_it_before_the_region_is_refused() {
        assert!(is_usage_error("wait until changed up to 100 10,10,20,20", "wait"));
        assert!(is_usage_error("wait up to 100 until still", "wait"));
        assert!(is_usage_error("wait until still up to 100 up to 200", "wait"));
    }

    #[test]
    fn wait_amounts_stop_at_one_and_thirty_thousand_milliseconds() {
        assert_eq!(parse("wait until still up to 1"), wait(WaitCondition::Still, 1));
        assert_eq!(parse("wait until still up to 30000"), wait(WaitCondition::Still, 30000));
        assert_eq!(
            parse("wait until still up to 0030"),
            wait(WaitCondition::Still, 30),
            "leading zeros are fine"
        );
        for line in [
            "wait until still up to 0",
            "wait until still up to 30001",
            "wait until still up to -5",
            "wait until still up to 1.5",
            "wait until still up to 1e3",
            "wait until still up to soon",
            "wait until still up to 5s",
            "wait until still up to 99999999999999999999999",
            "wait for \"x\" up to many",
            "wait for \"x\" up to",
            "wait for \"x\" up",
            "wait for \"x\" to 10",
        ] {
            assert!(is_usage_error(line, "wait"), "{line}");
        }
    }

    #[test]
    fn wait_text_may_hold_options_words_and_apostrophes() {
        assert_eq!(parse("wait for \"Wait up to 99\" up to 12"), text_wait("Wait up to 99", 12));
        assert_eq!(parse("wait for \"until still\""), text_wait("until still", 5000));
        assert_eq!(parse("wait for \"it\u{2019}s done\""), text_wait("it\u{2019}s done", 5000));
        assert_eq!(parse("wait for \u{201c}it's done\u{201d}"), text_wait("it's done", 5000));
        assert_eq!(
            parse("wait for \"caf\u{e9} \u{65e5}\u{672c}\" up to 3"),
            text_wait("caf\u{e9} \u{65e5}\u{672c}", 3)
        );
    }

    #[test]
    fn wait_text_with_a_quote_inside_ends_at_the_first_closing_quote() {
        // Curly quotes inside curly quotes: the first closing quote ends the text, and what
        // follows is left over, so the line is refused rather than read wrongly.
        assert!(is_usage_error("wait for \u{201c}say \u{201c}hi\u{201d} now\u{201d}", "wait"));
        // A straight quote inside curly quotes closes it too.
        assert!(is_usage_error("wait for \u{201c}say \"hi\" now\u{201d}", "wait"));
        // Mixed styles are paired loosely: opening curly, closing straight.
        assert_eq!(parse("wait for \u{201c}Done\""), text_wait("Done", 5000));
        // A different quote kind inside is plain text.
        assert_eq!(parse("wait for \u{201c}say \u{201d}"), text_wait("say", 5000));
        assert_eq!(parse("wait for \"a \u{201c} b\""), text_wait("a \u{201c} b", 5000));
    }

    #[test]
    fn wait_text_stops_at_two_hundred_characters() {
        let exactly = "a".repeat(MAX_WAIT_TEXT_CHARS);
        assert_eq!(MAX_WAIT_TEXT_CHARS, 200);
        assert_eq!(parse(&format!("wait for \"{exactly}\"")), text_wait(&exactly, 5000));
        let wide = "\u{e9}".repeat(MAX_WAIT_TEXT_CHARS);
        assert_eq!(
            parse(&format!("wait for \"{wide}\" up to 5")),
            text_wait(&wide, 5),
            "counted in characters"
        );
        assert!(is_usage_error(&format!("wait for \"{exactly}a\""), "wait"));
        assert!(is_usage_error(&format!("wait for \"{wide}\u{e9}\""), "wait"));
        let padded = format!("wait for \"  {exactly}  \"");
        assert_eq!(parse(&padded), text_wait(&exactly, 5000), "padding does not count");
    }

    #[test]
    fn wait_text_is_refused_when_blank_or_holding_control_characters() {
        for line in [
            "wait for \" \"",
            "wait for \"     \"",
            "wait for \"\t\"",
            "wait for \u{201c} \u{201d}",
            "wait for \"a\u{7}b\"",
            "wait for \"a\tb\"",
            "wait for \"a\rb\"",
            "wait for \"a\u{0}b\"",
            "wait for \"a\u{1b}[31mb\"",
            "wait for \"a\u{85}b\"",
        ] {
            assert!(is_usage_error(line, "wait"), "{line:?}");
        }
        assert_eq!(
            parse("wait for \"a\u{a0}b\""),
            text_wait("a\u{a0}b", 5000),
            "a no-break space is not a control"
        );
    }

    #[test]
    fn wait_lines_in_a_batch_report_their_line_number() {
        let commands = parse_batch("click 1,1\n\nwait for \"X\" up to 10\nwait until still\n")
            .unwrap_or_else(|error| panic!("should parse: {error}"));
        assert_eq!(commands.len(), 3);
        assert_eq!(commands[1], text_wait("X", 10));
        assert_eq!(commands[2], wait(WaitCondition::Still, 5000));
        let error =
            parse_batch("wait until still\nwait for \"X\" up to 0").expect_err("a zero time-out is refused");
        assert!(
            matches!(&error, ParseError::Batch { line: 2, source } if matches!(**source, ParseError::Usage { .. })),
            "{error}"
        );
        assert!(parse_batch("wait for \"a\nb\"").is_err(), "text cannot span lines");
    }

    #[test]
    fn parses_absolute_and_relative_moves() {
        assert_eq!(
            parse("move 100,200"),
            Command::Move { target: MoveTarget::Absolute(Point::new(100.0, 200.0)), speed: None }
        );
        assert_eq!(
            parse("move +10,-5 800"),
            Command::Move { target: MoveTarget::Relative { dx: 10.0, dy: -5.0 }, speed: Some(800.0) }
        );
        assert_eq!(
            parse("move 0,-50"),
            Command::Move { target: MoveTarget::Relative { dx: 0.0, dy: -50.0 }, speed: None }
        );
    }

    #[test]
    fn rejects_bad_moves() {
        for line in ["move", "move 10", "move 10,20 0.5", "move 10,20 fast", "move 1,2 3 4", "move 10,nan"] {
            assert!(is_usage_error(line, "move"), "{line}");
        }
    }

    #[test]
    fn parses_click_variants() {
        assert_eq!(parse("click"), Command::Click { button: MouseButton::Left, count: 1, at: None });
        assert_eq!(
            parse("click right 5,6"),
            Command::Click { button: MouseButton::Right, count: 1, at: Some(Point::new(5.0, 6.0)) }
        );
        assert_eq!(
            parse("CLICK double 5,6"),
            Command::Click { button: MouseButton::Left, count: 2, at: Some(Point::new(5.0, 6.0)) }
        );
    }

    #[test]
    fn parses_pointer_commands_aimed_by_description() {
        let aimed = |action, targets: &[&str]| Command::Aimed {
            action,
            targets: targets.iter().map(|&target| target.to_owned()).collect(),
        };
        let left = MouseButton::Left;
        assert_eq!(
            parse("click on the search field of the page"),
            aimed(AimedAction::Click { button: left, count: 1 }, &["the search field of the page"])
        );
        assert_eq!(
            parse("click right double ON  the Trash icon "),
            aimed(AimedAction::Click { button: MouseButton::Right, count: 2 }, &["the Trash icon"])
        );
        // Only the first `on` starts the description.
        assert_eq!(
            parse("click on the knight on g1"),
            aimed(AimedAction::Click { button: left, count: 1 }, &["the knight on g1"])
        );
        assert_eq!(parse("move on the list of results"), aimed(AimedAction::Move, &["the list of results"]));
        assert_eq!(
            parse("drag on the pawn on e2; the e4 square"),
            aimed(AimedAction::Drag { button: left }, &["the pawn on e2", "the e4 square"])
        );
        assert_eq!(
            parse("drag right on a; b; c"),
            aimed(AimedAction::Drag { button: MouseButton::Right }, &["a", "b", "c"])
        );
    }

    #[test]
    fn rejects_bad_descriptions() {
        for bad in [
            "click on",
            "click on ;",
            "click on a; b",
            "click 10,20 on the button",
            "click sideways on the button",
            "click on a\u{7}b",
            "click on 640,400",
            "click right on 640, 400",
            "move on 10,20",
            "drag on 10,20; 30,40",
            "drag on the file; 30,40",
            "move on",
            "move 10,20 on the button",
            "move on a; b",
            "drag on only one thing",
            "drag double on a; b",
            "drag on a; b; c; d; e; f; g; h; i",
        ] {
            assert!(parse_line(bad).is_err(), "accepted: {bad}");
        }
        assert!(parse_line(&format!("click on {}", "a".repeat(401))).is_err());
        assert!(parse_line(&format!("click on {}", "a".repeat(400))).is_ok());
    }

    #[test]
    fn coordinates_still_work_beside_descriptions() {
        assert_eq!(
            parse("click 10,20"),
            Command::Click { button: MouseButton::Left, count: 1, at: Some(Point::new(10.0, 20.0)) }
        );
        // Typed text that mentions a command is never read as one.
        assert_eq!(parse("text click on the button"), Command::Text("click on the button".to_owned()));
    }

    #[test]
    fn an_aimed_action_becomes_a_command_with_coordinates() {
        let (first, second) = (Point::new(1.0, 2.0), Point::new(3.0, 4.0));
        let left = MouseButton::Left;
        assert_eq!(
            AimedAction::Move.at(&[first]),
            Some(Command::Move { target: MoveTarget::Absolute(first), speed: None })
        );
        assert_eq!(
            AimedAction::Click { button: left, count: 2 }.at(&[first]),
            Some(Command::Click { button: left, count: 2, at: Some(first) })
        );
        assert_eq!(
            AimedAction::Drag { button: left }.at(&[first, second]),
            Some(Command::Drag { button: left, path: vec![first, second] })
        );
        assert_eq!(AimedAction::Click { button: left, count: 1 }.at(&[]), None);
        assert_eq!(AimedAction::Click { button: left, count: 1 }.at(&[first, second]), None);
        assert_eq!(AimedAction::Drag { button: left }.at(&[first]), None);
    }

    #[test]
    fn the_word_on_is_found_only_as_a_whole_word() {
        let left = MouseButton::Left;
        // Words that merely contain `on` never start a description.
        for line in ["click online", "click button 1,2", "move onward", "drag on"] {
            assert!(!matches!(parse_line(line), Ok(Command::Aimed { .. })), "{line}");
        }
        assert!(is_usage_error("click online", "click"));
        assert!(is_usage_error("move on", "move"));
        assert_eq!(
            parse("click on online button"),
            Command::Aimed {
                action: AimedAction::Click { button: left, count: 1 },
                targets: vec!["online button".to_owned()]
            }
        );
        // `ON` and `On` count; a trailing `on` with nothing after it does not.
        assert!(matches!(parse("move ON the thing"), Command::Aimed { .. }));
        assert!(matches!(parse("move On the thing"), Command::Aimed { .. }));
        assert!(parse_line("click ON").is_err());
    }

    #[test]
    fn descriptions_survive_odd_and_multibyte_whitespace() {
        let one = |line: &str| match parse(line) {
            Command::Aimed { targets, .. } => targets,
            other => panic!("`{line}` parsed as {other:?}"),
        };
        assert_eq!(one("click\ton\tthe button"), vec!["the button"]);
        // No-break space, ideographic space and a line separator are whitespace too.
        assert_eq!(one("click\u{a0}on\u{a0}the button"), vec!["the button"]);
        assert_eq!(one("click \u{3000}on\u{3000} the button"), vec!["the button"]);
        assert_eq!(one("move on\u{2028}the button"), vec!["the button"]);
        assert_eq!(one("drag on 保存 ボタン; é😀"), vec!["保存 ボタン", "é😀"]);
        assert!(is_usage_error("click 😀 on é😀", "click"));
    }

    #[test]
    fn the_description_limit_counts_characters_not_bytes() {
        // 400 two-byte characters are 800 bytes but still within the limit.
        assert!(parse_line(&format!("click on {}", "é".repeat(400))).is_ok());
        assert!(parse_line(&format!("click on {}", "é".repeat(401))).is_err());
        assert!(parse_line(&format!("find {}", "😀".repeat(400))).is_ok());
        assert!(parse_line(&format!("find {}", "😀".repeat(401))).is_err());
        // The limit covers the whole description, separators included.
        let long_drag = format!("drag on {}; {}", "a".repeat(200), "b".repeat(200));
        assert!(parse_line(&long_drag).is_err());
    }

    #[test]
    fn empty_parts_between_separators_are_ignored() {
        let targets = |line: &str| match parse(line) {
            Command::Aimed { targets, .. } => targets,
            other => panic!("`{line}` parsed as {other:?}"),
        };
        assert_eq!(targets("drag on ;a;; ;b;"), vec!["a", "b"]);
        assert_eq!(targets("click on ; the one ;"), vec!["the one"]);
        assert!(parse_line("drag on a;;").is_err());
        assert!(parse_line("click on ;;").is_err());
    }

    #[test]
    fn a_drag_takes_at_most_the_maximum_number_of_targets() {
        let line = |count: usize| {
            let names: Vec<String> = (0..count).map(|index| format!("t{index}")).collect();
            format!("drag on {}", names.join("; "))
        };
        assert!(matches!(parse(&line(MAX_TARGETS)), Command::Aimed { targets, .. } if targets.len() == 8));
        assert!(is_usage_error(&line(MAX_TARGETS + 1), "drag"));
        assert!(is_usage_error(&line(1), "drag"));
    }

    #[test]
    fn click_options_may_come_in_any_order_before_on() {
        let expected = Command::Aimed {
            action: AimedAction::Click { button: MouseButton::Middle, count: 3 },
            targets: vec!["x".to_owned()],
        };
        assert_eq!(parse("click middle triple on x"), expected);
        assert_eq!(parse("click triple middle on x"), expected);
        assert_eq!(parse("CLICK Triple MIDDLE ON x"), expected);
        for bad in ["click double triple on x", "click left right on x", "click double on", "click 1,2 on x"]
        {
            assert!(is_usage_error(bad, "click"), "{bad}");
        }
        assert!(is_usage_error("drag left right on a; b", "drag"));
        assert!(is_usage_error("drag 1,2 on a; b", "drag"));
    }

    #[test]
    fn aimed_actions_reject_the_wrong_number_of_points() {
        let point = Point::new(1.0, 1.0);
        assert_eq!(AimedAction::Move.at(&[]), None);
        assert_eq!(AimedAction::Move.at(&[point, point]), None);
        assert_eq!(AimedAction::Drag { button: MouseButton::Left }.at(&[]), None);
        let eight = [point; 8];
        assert!(AimedAction::Drag { button: MouseButton::Left }.at(&eight).is_some());
    }

    #[test]
    fn rejects_bad_clicks() {
        for line in ["click up", "click left right", "click 1,2 3,4", "click -1,5", "click double triple"] {
            assert!(is_usage_error(line, "click"), "{line}");
        }
    }

    #[test]
    fn parses_drag_with_waypoints() {
        assert_eq!(
            parse("drag 1,2 3,4 5,6"),
            Command::Drag {
                button: MouseButton::Left,
                path: vec![Point::new(1.0, 2.0), Point::new(3.0, 4.0), Point::new(5.0, 6.0)]
            }
        );
        assert!(matches!(parse("drag right 1,2 3,4"), Command::Drag { button: MouseButton::Right, .. }));
        assert!(is_usage_error("drag 1,2", "drag"));
        assert!(is_usage_error("drag 1,2 oops", "drag"));
    }

    #[test]
    fn parses_scroll() {
        assert_eq!(parse("scroll -120"), Command::Scroll { dy: -120, dx: 0 });
        assert_eq!(parse("scroll 40,-8"), Command::Scroll { dy: 40, dx: -8 });
        assert!(is_usage_error("scroll", "scroll"));
        assert!(is_usage_error("scroll 1.5", "scroll"));
        assert!(is_usage_error("scroll 1,2,3", "scroll"));
    }

    #[test]
    fn parses_keys() {
        let Command::Press(chord) = parse("press cmd+c") else { panic!("expected press") };
        assert!(chord.modifiers.command);
        assert_eq!(chord.key, Some(Key::Char('c')));
        assert!(matches!(
            parse("press return"),
            Command::Press(KeyChord { key: Some(Key::Named(NamedKey::Return)), .. })
        ));
        assert!(is_usage_error("press shift", "press"));
        assert!(is_usage_error("press", "press"));
    }

    #[test]
    fn parses_window_commands() {
        use crate::WindowAction;
        let cases = [
            ("window left", WindowAction::Left),
            ("window right", WindowAction::Right),
            ("window maximize", WindowAction::Maximize),
            ("WINDOW Maximise", WindowAction::Maximize),
            ("window minimize", WindowAction::Minimize),
            ("window  minimise ", WindowAction::Minimize),
            ("window close", WindowAction::Close),
        ];
        for (line, action) in cases {
            assert_eq!(parse(line), Command::Window(action), "{line}");
        }
    }

    #[test]
    fn rejects_window_commands_that_name_no_known_action() {
        for line in ["window", "window up", "window left right", "window close Safari", "window 100,100"] {
            assert!(parse_line(line).is_err(), "{line}");
        }
    }

    #[test]
    fn window_commands_accept_tabs_and_reject_look_alikes_and_trailing_text() {
        use crate::WindowAction;
        assert_eq!(parse("window\tleft"), Command::Window(WindowAction::Left));
        assert_eq!(parse("window\u{a0}left"), Command::Window(WindowAction::Left));
        assert_eq!(parse("window \t close\t"), Command::Window(WindowAction::Close));
        let rejected = [
            "window l\u{435}ft",
            "window left\u{200b}",
            "window left.",
            "window left, close",
            "window max imize",
            "windowleft",
            "window \u{ff4c}\u{ff45}\u{ff46}\u{ff54}",
        ];
        for line in rejected {
            assert!(parse_line(line).is_err(), "{line:?}");
        }
        let long = format!("window {}", "left ".repeat(20_000));
        assert!(parse_line(&long).is_err());
    }

    #[test]
    fn parses_rows_of_keys_with_a_repeat_count() {
        let chord = |text: &str| KeyChord::parse(text).expect("a chord");
        assert_eq!(parse("press down"), Command::Press(chord("down")));
        // A chord written with spaces is still one chord.
        assert_eq!(parse("press cmd + c"), Command::Press(chord("cmd+c")));
        assert_eq!(parse("press x"), Command::Press(chord("x")));
        assert_eq!(
            parse("press down left x10"),
            Command::Keys { chords: vec![chord("down"), chord("left")], times: 10 }
        );
        assert_eq!(parse("press tab X3"), Command::Keys { chords: vec![chord("tab")], times: 3 });
        assert_eq!(
            parse("press cmd+z cmd+shift+z"),
            Command::Keys { chords: vec![chord("cmd+z"), chord("cmd+shift+z")], times: 1 }
        );
        // A digit after a named key is a count missing its x, and is refused.
        for line in ["press down 3", "press cmd+z 2", "press down left 4"] {
            assert!(parse_line(line).is_err(), "{line}");
        }
        // Digits alone, or after single characters, are keys.
        assert_eq!(parse("press 3"), Command::Press(chord("3")));
        assert_eq!(
            parse("press 1 2 3"),
            Command::Keys { chords: vec![chord("1"), chord("2"), chord("3")], times: 1 }
        );
        assert_eq!(parse("press a 3"), Command::Keys { chords: vec![chord("a"), chord("3")], times: 1 });
        assert!(parse_line("press down 3 x2").is_err(), "a count missing its x, then a real one");
        // The key x followed by a count: x, three times.
        assert_eq!(parse("press x x3"), Command::Keys { chords: vec![chord("x")], times: 3 });
        assert_eq!(parse("press down x100"), Command::Keys { chords: vec![chord("down")], times: 100 });
    }

    #[test]
    fn rejects_bad_rows_of_keys() {
        for bad in [
            "press x3",
            "press down x0",
            "press down x101",
            "press down left x51",
            "press down x99999999999999999999",
            "press down x-2",
            "press down x2 left",
            "press down nosuchkey x2",
            "press cmd x2",
            "press down x2 x2",
        ] {
            assert!(is_usage_error(bad, "press"), "accepted: {bad}");
        }
    }

    #[test]
    fn the_press_limit_counts_every_press_in_the_row() {
        let chord = |text: &str| KeyChord::parse(text).expect("a chord");
        let row = ["down", "left", "up", "right"];
        let line = |times: u32| format!("press {} x{times}", row.join(" "));
        assert_eq!(
            parse(&line(25)),
            Command::Keys { chords: row.iter().map(|key| chord(key)).collect(), times: 25 }
        );
        assert!(is_usage_error(&line(26), "press"));
        let hundred = vec!["a"; 100].join(" ");
        assert!(matches!(parse(&format!("press {hundred}")), Command::Keys { times: 1, .. }));
        assert!(is_usage_error(&format!("press {hundred} a"), "press"));
        assert!(is_usage_error(&format!("press {hundred} x2"), "press"));
    }

    #[test]
    fn repeat_counts_are_ascii_digits_only() {
        let chord = |text: &str| KeyChord::parse(text).expect("a chord");
        assert_eq!(parse("press down x1"), Command::Keys { chords: vec![chord("down")], times: 1 });
        assert_eq!(parse("press down x007"), Command::Keys { chords: vec![chord("down")], times: 7 });
        assert_eq!(parse("press down X10"), Command::Keys { chords: vec![chord("down")], times: 10 });
        for bad in [
            "press down x\u{663}",
            "press down x+3",
            "press down x\u{ff13}",
            "press down x3x",
            "press down x0x1",
        ] {
            assert!(is_usage_error(bad, "press"), "accepted: {bad}");
        }
        // A space after the x is a count written wrong, and is refused rather than typed.
        assert!(is_usage_error("press down x 3", "press"));
        // A count with nothing to repeat is not a key press.
        assert!(is_usage_error("press x10", "press"));
        assert!(is_usage_error("press X1", "press"));
    }

    #[test]
    fn rows_of_keys_allow_modifiers_and_any_spacing() {
        let chord = |text: &str| KeyChord::parse(text).expect("a chord");
        let expected =
            Command::Keys { chords: vec![chord("cmd+shift+z"), chord("tab"), chord("alt+left")], times: 4 };
        assert_eq!(parse("press cmd+shift+z tab alt+left x4"), expected);
        assert_eq!(parse("press   cmd+shift+z \t tab\t\talt+left   x4  "), expected);
    }

    #[test]
    fn parses_hold_and_release() {
        assert_eq!(parse("hold left"), Command::Hold(HoldTarget::Button(MouseButton::Left)));
        assert!(matches!(parse("hold shift"), Command::Hold(HoldTarget::Key(_))));
        assert_eq!(parse("release"), Command::Release);
        assert!(is_usage_error("release now", "release"));
        assert!(is_usage_error("hold", "hold"));
    }

    #[test]
    fn keeps_text_verbatim() {
        assert_eq!(parse("text Hello,  World: 1+1"), Command::Text("Hello,  World: 1+1".to_owned()));
        assert_eq!(parse("text     return x "), Command::Text("    return x ".to_owned()));
        assert_eq!(parse("TEXT  \n"), Command::Text(" ".to_owned()));
        assert!(is_usage_error("text", "text"));
    }

    #[test]
    fn parses_simple_commands() {
        assert_eq!(parse("hotkey Spotlight"), Command::Hotkey("spotlight".to_owned()));
        assert_eq!(parse("sleep"), Command::Sleep { milliseconds: 250 });
        assert_eq!(parse("sleep 40"), Command::Sleep { milliseconds: 40 });
        assert_eq!(parse("inspect"), Command::Inspect);
        assert_eq!(parse("read"), Command::Read);
        assert_eq!(parse("READ"), Command::Read);
        assert!(is_usage_error("read the page", "read"));
        assert_eq!(parse("zoom 640,400"), Command::Zoom(Point::new(640.0, 400.0)));
        assert!(is_usage_error("zoom", "zoom"));
        assert!(is_usage_error("zoom -5,10", "zoom"));
        assert_eq!(
            parse("find the e4 square; white knight"),
            Command::Find("the e4 square; white knight".to_owned())
        );
        assert!(is_usage_error("find", "find"));
        assert!(is_usage_error(&format!("find {}", "a".repeat(401)), "find"));
        assert!(is_usage_error("find a\u{7}b", "find"));
        assert_eq!(parse("open Visual Studio Code"), Command::Open("Visual Studio Code".to_owned()));
        assert_eq!(parse("OPEN  Safari "), Command::Open("Safari".to_owned()));
        for bad in
            ["open", "open -a Terminal", "open /bin/sh", "open ../x", "open ~/x", "open a:b", "open .hidden"]
        {
            assert!(is_usage_error(bad, "open"), "{bad}");
        }
        assert!(is_usage_error(&format!("open {}", "a".repeat(81)), "open"));
        assert_eq!(parse("stop"), Command::Stop);
        assert_eq!(parse("clear"), Command::Clear { id: None });
        assert_eq!(parse("clear box1"), Command::Clear { id: Some("box1".to_owned()) });
        assert!(is_usage_error("sleep 60001", "sleep"));
        assert!(is_usage_error("sleep -1", "sleep"));
        assert!(is_usage_error("hotkey cmd+space", "hotkey"));
    }

    #[test]
    fn parses_rect_with_options() {
        let Command::Draw(shape) = parse("rect 10,20,110,220 blue fill #00000080 width 5 id box") else {
            panic!("expected a shape")
        };
        assert_eq!(shape.id.as_deref(), Some("box"));
        assert_eq!(shape.style.stroke, Color::parse("blue"));
        assert_eq!(shape.style.fill, Some(Color { r: 0, g: 0, b: 0, a: 128 }));
        assert_eq!(shape.style.width, 5.0);
        assert_eq!(
            shape.kind,
            ShapeKind::Rect { top_left: Point::new(10.0, 20.0), bottom_right: Point::new(110.0, 220.0) }
        );
    }

    #[test]
    fn rejects_bad_shapes() {
        assert!(is_usage_error("rect 10,20,5,220", "rect"));
        assert!(is_usage_error("rect 10,20,30", "rect"));
        assert!(is_usage_error("rect 1,2,3,4 notacolor", "rect"));
        assert!(is_usage_error("rect 1,2,3,4 width", "rect"));
        assert!(is_usage_error("circle 5,5,0", "circle"));
        assert!(is_usage_error("line 1,1,1,1", "line"));
        assert!(is_usage_error("polyline 1,1", "polyline"));
        assert!(is_usage_error("arc 5,5,10,0", "arc"));
        assert!(is_usage_error("label 5,5 red", "label"));
        assert!(is_usage_error("label 5,5 :", "label"));
    }

    #[test]
    fn parses_other_shapes() {
        assert!(matches!(
            parse("circle 50,60,25 green"),
            Command::Draw(Shape { kind: ShapeKind::Circle { radius, .. }, .. }) if radius == 25.0
        ));
        assert!(matches!(
            parse("polyline 1,1 2,2 3,1 width 2"),
            Command::Draw(Shape { kind: ShapeKind::Polyline { points }, .. }) if points.len() == 3
        ));
        assert!(matches!(
            parse("arc 50,50,20,-90,90"),
            Command::Draw(Shape { kind: ShapeKind::Arc { start_degrees, .. }, .. }) if start_degrees == -90.0
        ));
        let Command::Draw(label) = parse("label 30,40 white size 24 id note : Click here: now") else {
            panic!("expected a label")
        };
        assert_eq!(
            label.kind,
            ShapeKind::Label {
                origin: Point::new(30.0, 40.0),
                text: "Click here: now".to_owned(),
                size: 24.0
            }
        );
    }

    #[test]
    fn reports_unknown_and_empty() {
        assert_eq!(parse_line("   "), Err(ParseError::Empty));
        assert_eq!(parse_line("teleport 1,2"), Err(ParseError::UnknownCommand("teleport".to_owned())));
    }

    #[test]
    fn batch_is_all_or_nothing() {
        let commands = parse_batch("move 1,2\n\nclick\n").expect("valid batch");
        assert_eq!(commands.len(), 2);
        let error = parse_batch("move 1,2\n\nfly\nclick").expect_err("invalid batch");
        assert!(matches!(error, ParseError::Batch { line: 3, .. }));
    }

    #[test]
    fn annotation_commands_are_flagged() {
        assert!(parse("clear").is_annotation());
        assert!(parse("circle 1,1,1").is_annotation());
        assert!(!parse("click").is_annotation());
    }

    #[test]
    fn text_keeps_leading_and_trailing_spaces() {
        assert_eq!(parse("text   padded   "), Command::Text("  padded   ".to_owned()));
        assert_eq!(parse("text\tindented"), Command::Text("indented".to_owned()));
        assert_eq!(parse("text a\r\n"), Command::Text("a".to_owned()));
    }

    #[test]
    fn signed_zero_offsets_are_relative() {
        let relative =
            |dx: f64, dy: f64| Command::Move { target: MoveTarget::Relative { dx, dy }, speed: None };
        assert_eq!(parse("move 0,-50"), relative(0.0, -50.0));
        assert_eq!(parse("move +0,+0"), relative(0.0, 0.0));
        assert_eq!(parse("move -0,5"), relative(-0.0, 5.0));
        assert_eq!(parse("move 5,+0"), relative(5.0, 0.0));
        assert!(matches!(parse("move 0,0"), Command::Move { target: MoveTarget::Absolute(_), .. }));
    }

    #[test]
    fn non_finite_and_negative_coordinates_are_usage_errors() {
        for line in [
            "move NaN,1",
            "move inf,1",
            "move 1,-inf 5",
            "move +inf,1",
            "move 1e999,1",
            "move +1,2,3",
            "move +1",
            "move 10,20 inf",
            "move 10,20 NaN",
            "move 10,20 -5",
        ] {
            assert!(is_usage_error(line, "move"), "{line}");
        }
        for line in ["click nan,1", "click inf,inf", "click -0.5,3", "click 1e999,1"] {
            assert!(is_usage_error(line, "click"), "{line}");
        }
        assert!(is_usage_error("drag 1,2 -3,4", "drag"));
        assert!(is_usage_error("drag 1,2 3,inf", "drag"));
        assert!(is_usage_error("rect 1,2,NaN,4", "rect"));
        assert!(is_usage_error("rect -1,2,3,4", "rect"));
        assert!(is_usage_error("circle 5,5,inf", "circle"));
        assert!(is_usage_error("circle -5,5,3", "circle"));
        assert!(is_usage_error("arc 5,5,10,nan,90", "arc"));
        assert!(is_usage_error("arc -5,5,10,0,90", "arc"));
        assert!(is_usage_error("label -1,5 : hi", "label"));
        assert!(is_usage_error("rect 1,2,3,4 width inf", "rect"));
        assert!(is_usage_error("rect 1,2,3,4 width 0", "rect"));
        assert!(is_usage_error("rect 1,2,3,4 width -2", "rect"));
    }

    #[test]
    fn huge_or_malformed_sleeps_are_usage_errors() {
        for line in [
            "sleep 99999999999999999999999",
            "sleep 18446744073709551615",
            "sleep 1.5",
            "sleep abc",
            "sleep 10 20",
            "sleep 60000.0",
        ] {
            assert!(is_usage_error(line, "sleep"), "{line}");
        }
        assert_eq!(parse("sleep 60000"), Command::Sleep { milliseconds: 60_000 });
        assert_eq!(parse("sleep 0"), Command::Sleep { milliseconds: 0 });
    }

    #[test]
    fn empty_arguments_are_usage_errors() {
        for (line, command) in [
            ("move", "move"),
            ("drag", "drag"),
            ("scroll", "scroll"),
            ("scroll ,", "scroll"),
            ("scroll 1,", "scroll"),
            ("press", "press"),
            ("hold", "hold"),
            ("hotkey", "hotkey"),
            ("text", "text"),
            ("rect", "rect"),
            ("circle", "circle"),
            ("line", "line"),
            ("polyline", "polyline"),
            ("arc", "arc"),
            ("label", "label"),
            ("clear a b", "clear"),
        ] {
            assert!(is_usage_error(line, command), "{line}");
        }
    }

    #[test]
    fn scroll_rejects_values_outside_i32() {
        assert!(is_usage_error("scroll 2147483648", "scroll"));
        assert_eq!(parse("scroll 2147483647,-2147483648"), Command::Scroll { dy: i32::MAX, dx: i32::MIN });
    }

    #[test]
    fn parse_line_never_panics_on_odd_input() {
        let long_digits = "9".repeat(10_000);
        let long_line = format!("move {long_digits},{long_digits}");
        let many_points = format!("polyline {}", "1,1 ".repeat(5_000));
        let mut samples: Vec<String> = vec![
            String::new(),
            " ".to_owned(),
            "\u{0}".to_owned(),
            "\u{7}\u{1b}[31m".to_owned(),
            "text \u{0}\u{1}".to_owned(),
            "move \u{0}".to_owned(),
            "\u{feff}move 1,2".to_owned(),
            "move\u{a0}1,2".to_owned(),
            "move １２,３４".to_owned(),
            "click 😀 😀".to_owned(),
            "label 1,1 : 😀\u{200d}👨".to_owned(),
            "label : :".to_owned(),
            "label 1,1 id : x".to_owned(),
            "hotkey é".to_owned(),
            "press +".to_owned(),
            "press ++".to_owned(),
            "press cmd+".to_owned(),
            "press x".to_owned(),
            "press x x".to_owned(),
            "press down x\u{663}".to_owned(),
            "press down x\u{0}".to_owned(),
            "press \u{3000}down\u{3000}x3".to_owned(),
            "press down x".to_owned() + &"9".repeat(10_000),
            "press ".to_owned() + &"down ".repeat(10_000) + "x3",
            "press ".to_owned() + &"x ".repeat(5_000),
            "press +++a".to_owned(),
            "hold +".to_owned(),
            "hold cmd+cmd+cmd".to_owned(),
            "drag ,, ,,".to_owned(),
            "arc ,,,,".to_owned(),
            "rect ,,,".to_owned(),
            "ΜΟVΕ 1,2".to_owned(),
            "İ".to_owned(),
            "ß 1,2".to_owned(),
            "click on".to_owned(),
            "click ON".to_owned(),
            "click\u{a0}on\u{a0}".to_owned(),
            "click \u{3000}on\u{3000}".to_owned(),
            "move on\u{2028}".to_owned(),
            "drag on ;;;".to_owned(),
            "drag on 😀;\u{200d};é".to_owned(),
            "click on \u{0}".to_owned(),
            "click on ".to_owned() + &"é".repeat(5_000),
            "drag on ".to_owned() + &"a;".repeat(10_000),
            "window".to_owned(),
            "window \u{0}".to_owned(),
            "window l\u{435}ft".to_owned(),
            "window İ".to_owned(),
            "window ".to_owned() + &"left ".repeat(20_000),
            "window ".to_owned() + &"é".repeat(100_000),
            long_line,
            many_points,
            "a".repeat(100_000),
            "move ".to_owned() + &"1,".repeat(50_000),
            "\n\n\n".to_owned(),
            "text\n".to_owned(),
            "\r\n".to_owned(),
        ];
        for verb in [
            "move", "click", "drag", "scroll", "press", "hold", "hotkey", "sleep", "clear", "rect", "circle",
            "line", "polyline", "arc", "label", "text",
        ] {
            for tail in [
                "",
                " ",
                " ,",
                " ,,,",
                " -",
                " +",
                " :",
                " \u{0}",
                " 1e",
                " 1e-",
                " .",
                " -.",
                " 0x10",
                " \u{1F600}",
                " \"\"",
                " \\",
            ] {
                samples.push(format!("{verb}{tail}"));
            }
        }
        for sample in &samples {
            let _ = parse_line(sample);
            let _ = parse_batch(sample);
        }
        // Every prefix of a valid line is handled too, including cuts inside a multi-byte character.
        for valid in [
            "label 30,40 white size 24 id note : Click é😀 here",
            "click right double on é😀 button; 保存\u{a0}ボタン",
            "drag left on 😀 on é; 保存",
        ] {
            for (end, _) in valid.char_indices() {
                let _ = parse_line(&valid[..end]);
            }
        }
    }

    #[test]
    fn batch_numbers_lines_including_blank_ones() {
        let error = parse_batch("\n\nmove 1\n").expect_err("invalid");
        assert!(matches!(error, ParseError::Batch { line: 3, .. }));
        assert_eq!(parse_batch("").expect("empty batch"), Vec::<Command>::new());
        assert_eq!(parse_batch("  \n\t\n").expect("blank batch"), Vec::<Command>::new());
        assert_eq!(parse_batch("text  a\r\nclick\r\n").expect("crlf").len(), 2);
    }

    #[test]
    fn open_accepts_unicode_app_names() {
        assert_eq!(
            parse("open Caf\u{e9} \u{65e5}\u{672c}\u{8a9e}"),
            Command::Open("Caf\u{e9} \u{65e5}\u{672c}\u{8a9e}".to_owned())
        );
    }

    #[test]
    fn open_counts_characters_not_bytes_at_the_limit() {
        let exactly_eighty = "\u{e9}".repeat(80);
        assert_eq!(parse(&format!("open {exactly_eighty}")), Command::Open(exactly_eighty));
        assert!(is_usage_error(&format!("open {}", "\u{e9}".repeat(81)), "open"));
        let eighty_ascii = "a".repeat(80);
        assert_eq!(parse(&format!("open {eighty_ascii}")), Command::Open(eighty_ascii));
    }

    #[test]
    fn open_trims_surrounding_whitespace_but_not_inside() {
        assert_eq!(parse("open \t Safari \t"), Command::Open("Safari".to_owned()));
        assert_eq!(parse("open Google  Chrome"), Command::Open("Google  Chrome".to_owned()));
        assert_eq!(parse("open Safari\r\n"), Command::Open("Safari".to_owned()));
    }

    #[test]
    fn open_rejects_control_characters_inside_the_name() {
        for bad in [
            "open Sa\tfari",
            "open Sa\u{0}fari",
            "open Sa\u{1b}fari",
            "open Sa\u{7f}fari",
            "open Sa\u{85}fari",
        ] {
            assert!(is_usage_error(bad, "open"), "{bad:?}");
        }
    }

    #[test]
    fn open_rejects_path_and_option_lookalikes() {
        for bad in
            ["open --args", "open -", "open .", "open ~", "open C:\\x", "open a\\b", "open a/b", "open   "]
        {
            assert!(is_usage_error(bad, "open"), "{bad:?}");
        }
    }

    #[test]
    fn open_keeps_option_words_after_the_first_character_as_part_of_the_name() {
        // The whole text stays one app name; the caller must pass it as a single argument.
        assert_eq!(parse("open Safari --args x"), Command::Open("Safari --args x".to_owned()));
        assert_eq!(parse("open Safari -a"), Command::Open("Safari -a".to_owned()));
    }

    #[test]
    fn open_is_case_insensitive_in_the_verb_only() {
        assert_eq!(parse("OpEn SaFaRi"), Command::Open("SaFaRi".to_owned()));
    }

    #[test]
    fn zoom_accepts_spaces_zero_and_decimals() {
        assert_eq!(parse("zoom 0,0"), Command::Zoom(Point::new(0.0, 0.0)));
        assert_eq!(parse("zoom  10.5 , 20 "), Command::Zoom(Point::new(10.5, 20.0)));
        assert_eq!(parse("zoom\t1,2"), Command::Zoom(Point::new(1.0, 2.0)));
        assert_eq!(parse("ZOOM 3,4"), Command::Zoom(Point::new(3.0, 4.0)));
    }

    #[test]
    fn zoom_rejects_bad_coordinates() {
        for bad in [
            "zoom 5",
            "zoom 1,2,3",
            "zoom ,",
            "zoom 1,",
            "zoom ,2",
            "zoom a,b",
            "zoom NaN,1",
            "zoom 1,inf",
            "zoom -1,5",
            "zoom 5,-1",
            "zoom +5,5x",
            "zoom 1 2",
            "zoom 1e999,1",
            "zoom 1,2 extra",
        ] {
            assert!(is_usage_error(bad, "zoom"), "{bad:?}");
        }
    }

    #[test]
    fn zoom_treats_a_negative_zero_as_zero() {
        assert_eq!(parse("zoom -0,0"), Command::Zoom(Point::new(0.0, 0.0)));
    }

    #[test]
    fn find_rejects_empty_excess_or_coordinate_targets() {
        let nine: Vec<_> = (0..=MAX_TARGETS).map(|index| format!("t{index}")).collect();
        for bad in ["find ;;;", "find 640,400", "find ok; 640, 400", &format!("find {}", nine.join("; "))] {
            assert!(is_usage_error(bad, "find"), "{bad}");
        }
        let eight: Vec<_> = (0..MAX_TARGETS).map(|index| format!("t{index}")).collect();
        assert!(parse_line(&format!("find {}", eight.join("; "))).is_ok());
    }

    fn element(number: usize, action: ElementAction) -> Command {
        Command::Element { number, action }
    }

    #[test]
    fn press_with_a_hash_clicks_a_numbered_control() {
        assert_eq!(parse("press #3"), element(3, ElementAction::Press));
        assert_eq!(parse("press #1"), element(1, ElementAction::Press));
        assert_eq!(parse("press #9999"), element(9999, ElementAction::Press));
        assert_eq!(parse("  PRESS #3  "), element(3, ElementAction::Press));
    }

    #[test]
    fn press_with_a_bad_control_number_says_how_to_write_it() {
        for line in ["press #0", "press #10000", "press #3 extra", "press #3x"] {
            assert!(is_usage_error(line, "press"), "{line}: {:?}", parse_line(line));
        }
    }

    fn grid_command(name: &str, columns: u32, rows: u32, is_flipped: bool) -> Command {
        Command::Grid {
            name: name.to_owned(),
            grid: grid::Grid {
                top_left: Point::new(100.0, 50.0),
                bottom_right: Point::new(900.0, 850.0),
                columns,
                rows,
                is_flipped,
            },
        }
    }

    #[test]
    fn press_hash_without_a_number_is_the_hash_key() {
        assert!(matches!(parse("press #"), Command::Press(_)), "{:?}", parse_line("press #"));
        assert!(!matches!(parse_line("press # x3"), Ok(Command::Element { .. })));
        assert!(!matches!(parse_line("press #a"), Ok(Command::Element { .. })));
    }

    #[test]
    fn press_without_a_hash_is_still_a_key_press() {
        assert!(matches!(parse("press return"), Command::Press(_)), "{:?}", parse("press return"));
        assert!(matches!(parse("press cmd+z"), Command::Press(_)));
    }

    #[test]
    fn fill_keeps_the_text_as_written() {
        assert_eq!(parse("fill #2 hello world"), element(2, ElementAction::Fill("hello world".to_owned())));
        assert_eq!(parse("fill #2 a  b "), element(2, ElementAction::Fill("a  b ".to_owned())));
    }

    #[test]
    fn fill_keeps_a_leading_space_after_the_one_separator() {
        assert_eq!(parse("fill #2  two spaces"), element(2, ElementAction::Fill(" two spaces".to_owned())));
    }

    #[test]
    fn fill_drops_only_a_line_ending() {
        assert_eq!(parse("fill #2 hi\r\n"), element(2, ElementAction::Fill("hi".to_owned())));
    }

    #[test]
    fn fill_lines_that_cannot_be_read_say_how_to_write_them() {
        for line in [
            "fill",
            "fill #2",
            "fill #2 ",
            "fill #2    ",
            "fill 2 x",
            "fill #2x",
            "fill #0 x",
            "fill #10000 x",
            "fill # x",
        ] {
            assert!(is_usage_error(line, "fill"), "{line}: {:?}", parse_line(line));
        }
    }

    #[test]
    fn fill_refuses_control_characters_in_the_text() {
        for line in ["fill #2 a\tb", "fill #2 a\nb", "fill #2 a\u{7}b", "fill #2 a\u{1b}[0m"] {
            assert!(is_usage_error(line, "fill"), "{line:?}: {:?}", parse_line(line));
        }
    }

    #[test]
    fn grid_lines_name_the_corners_the_size_and_the_side() {
        assert_eq!(parse("grid board 100,50 900,850 8x8"), grid_command("board", 8, 8, false));
        assert_eq!(parse("grid board 100,50 900,850 8x8 flipped"), grid_command("board", 8, 8, true));
        assert_eq!(parse("grid board 100,50 900,850 8x8 FLIPPED"), grid_command("board", 8, 8, true));
        assert_eq!(parse("grid board 100,50 900,850 8X8"), grid_command("board", 8, 8, false));
        assert_eq!(parse("grid board 100,50 900,850 4x3"), grid_command("board", 4, 3, false));
        assert_eq!(parse("  grid   board  100,50   900,850   8x8  "), grid_command("board", 8, 8, false));
    }

    #[test]
    fn grid_sizes_run_from_one_by_one_to_twenty_six_by_twenty_six() {
        assert_eq!(parse("grid g 100,50 900,850 1x1"), grid_command("g", 1, 1, false));
        assert_eq!(parse("grid g 100,50 900,850 26x26"), grid_command("g", 26, 26, false));
        assert_eq!(parse("grid g 100,50 900,850 26x1"), grid_command("g", 26, 1, false));
    }

    #[test]
    fn grid_names_are_lowercased() {
        assert_eq!(parse("grid BoArD 100,50 900,850 8x8"), grid_command("board", 8, 8, false));
        assert_eq!(parse("grid Tiles_2 100,50 900,850 8x8"), grid_command("tiles_2", 8, 8, false));
    }

    #[test]
    fn bad_grid_lines_give_a_usage_error() {
        let bad = [
            "grid",
            "grid board",
            "grid board 100,50 900,850",
            "grid board 100,50 900,850 0x8",
            "grid board 100,50 900,850 8x0",
            "grid board 100,50 900,850 27x1",
            "grid board 100,50 900,850 1x27",
            "grid board 100,50 900,850 8x",
            "grid board 100,50 900,850 x8",
            "grid board 100,50 900,850 x",
            "grid board 100,50 900,850 8",
            "grid board 100,50 900,850 8x8x8",
            "grid board 100,50 900,850 -8x8",
            "grid board 100,50 900,850 8.5x8",
            "grid board 900,850 100,50 8x8",
            "grid board 900,50 100,850 8x8",
            "grid board 100,850 900,50 8x8",
            "grid board 100,50 100,850 8x8",
            "grid board 100,50 900,50 8x8",
            "grid board 100,50 100,50 8x8",
            "grid board -1,50 900,850 8x8",
            "grid board 100,-50 900,850 8x8",
            "grid board 100,50 -900,850 8x8",
            "grid board NaN,50 900,850 8x8",
            "grid board 100,50 900,NaN 8x8",
            "grid board inf,50 900,850 8x8",
            "grid board 100,50 900,850,1 8x8",
            "grid board 100 900,850 8x8",
            "grid 2board 100,50 900,850 8x8",
            "grid bo-ard 100,50 900,850 8x8",
            "grid boa:rd 100,50 900,850 8x8",
            "grid abcdefghijklmnopq 100,50 900,850 8x8",
            "grid board 100,50 900,850 8x8 sideways",
            "grid board 100,50 900,850 8x8 flipped extra",
            "grid board 100,50 900,850 flipped 8x8",
            "grid board 100,50 900,850 flipped",
        ];
        for line in bad {
            assert!(is_usage_error(line, "grid"), "`{line}` should be a grid usage error");
        }
    }

    #[test]
    fn fill_text_may_be_exactly_two_thousand_characters_but_not_more() {
        let at_limit = "x".repeat(MAX_ELEMENT_TEXT_CHARS);
        assert_eq!(parse(&format!("fill #2 {at_limit}")), element(2, ElementAction::Fill(at_limit)));
        assert!(is_usage_error(&format!("fill #2 {}", "x".repeat(MAX_ELEMENT_TEXT_CHARS + 1)), "fill"));
    }

    #[test]
    fn fill_text_is_counted_in_characters_not_bytes() {
        let at_limit = "\u{e9}".repeat(MAX_ELEMENT_TEXT_CHARS);
        assert_eq!(parse(&format!("fill #2 {at_limit}")), element(2, ElementAction::Fill(at_limit)));
        assert!(is_usage_error(
            &format!("fill #2 {}", "\u{1f600}".repeat(MAX_ELEMENT_TEXT_CHARS + 1)),
            "fill"
        ));
        assert_eq!(
            parse("fill #2 caf\u{e9} \u{1f600}"),
            element(2, ElementAction::Fill("caf\u{e9} \u{1f600}".to_owned()))
        );
    }

    #[test]
    fn the_verb_of_fill_and_pick_may_be_in_any_case() {
        assert_eq!(parse("Fill #1 a"), element(1, ElementAction::Fill("a".to_owned())));
        assert_eq!(parse("FILL #1 a"), element(1, ElementAction::Fill("a".to_owned())));
        assert_eq!(parse("PICK #1 a"), element(1, ElementAction::Pick("a".to_owned())));
    }

    #[test]
    fn pick_trims_the_option() {
        assert_eq!(
            parse("pick #4 United Kingdom"),
            element(4, ElementAction::Pick("United Kingdom".to_owned()))
        );
        assert_eq!(parse("pick #4    Spain   "), element(4, ElementAction::Pick("Spain".to_owned())));
    }

    #[test]
    fn pick_lines_that_cannot_be_read_say_how_to_write_them() {
        for line in ["pick", "pick #4", "pick #4   ", "pick 4 x", "pick #4x", "pick #0 x", "pick #4 a\tb"] {
            assert!(is_usage_error(line, "pick"), "{line:?}: {:?}", parse_line(line));
        }
        assert!(is_usage_error(&format!("pick #4 {}", "x".repeat(MAX_ELEMENT_TEXT_CHARS + 1)), "pick"));
    }

    #[test]
    fn a_grid_name_of_sixteen_letters_is_the_longest() {
        assert_eq!(
            parse("grid abcdefghijklmnop 100,50 900,850 8x8"),
            grid_command("abcdefghijklmnop", 8, 8, false)
        );
    }

    #[test]
    fn open_with_an_address_gives_an_open_address_command() {
        assert_eq!(
            parse("open https://duckduckgo.com"),
            Command::OpenAddress("https://duckduckgo.com".to_owned())
        );
        assert_eq!(parse("open http://a.com/x?y=1"), Command::OpenAddress("http://a.com/x?y=1".to_owned()));
    }

    #[test]
    fn open_address_ignores_the_case_of_the_verb_and_scheme() {
        assert_eq!(parse("OPEN HTTPS://X.COM"), Command::OpenAddress("https://X.COM".to_owned()));
        assert_eq!(parse("  open   hTTp://x.com  "), Command::OpenAddress("http://x.com".to_owned()));
    }

    #[test]
    fn open_with_a_bad_address_is_a_usage_error_that_mentions_https() {
        for line in [
            "open https://bad host",
            "open https://",
            "open http://user@x.com",
            "open https://x.com\\y",
            "open HTTP://[::1]/",
        ] {
            match parse_line(line) {
                Err(ParseError::Usage { command: "open", usage }) => {
                    assert!(usage.contains("https"), "{line}: {usage}");
                }
                other => panic!("`{line}` should be an open usage error, got {other:?}"),
            }
        }
    }

    #[test]
    fn open_with_an_app_name_is_still_an_app() {
        assert_eq!(parse("open Safari"), Command::Open("Safari".to_owned()));
        assert_eq!(parse("open httpserver"), Command::Open("httpserver".to_owned()));
        assert_eq!(parse("open http"), Command::Open("http".to_owned()));
        assert_eq!(parse("open https"), Command::Open("https".to_owned()));
        assert_eq!(parse("open Http Client"), Command::Open("Http Client".to_owned()));
    }

    #[test]
    fn open_with_a_scheme_but_no_slashes_is_a_usage_error() {
        // The name rules refuse a colon, so a short `http:` is not an app.
        for line in ["open http:", "open https:", "open https:/x.com", "open https:x.com"] {
            assert!(is_usage_error(line, "open"), "{line}");
        }
    }

    #[test]
    fn open_does_not_split_a_multibyte_character_while_looking_for_a_scheme() {
        assert_eq!(
            parse("open \u{c9}\u{c9}\u{c9}\u{c9}\u{c9}"),
            Command::Open("\u{c9}\u{c9}\u{c9}\u{c9}\u{c9}".to_owned())
        );
        assert!(is_usage_error("open https://\u{e9}.com", "open"));
    }

    #[test]
    fn open_with_no_argument_is_a_usage_error() {
        assert!(is_usage_error("open", "open"));
    }

    #[test]
    fn watch_parses_seconds_between_one_and_ten_and_rejects_invalid_values() {
        assert_eq!(parse("watch 1"), Command::Watch { milliseconds: 1_000 });
        assert_eq!(parse("watch 2.5"), Command::Watch { milliseconds: 2_500 });
        assert_eq!(parse("WATCH 10"), Command::Watch { milliseconds: 10_000 });
        for bad in [
            "watch",
            "watch 0",
            "watch 0.5",
            "watch 10.5",
            "watch -2",
            "watch NaN",
            "watch inf",
            "watch 3 4",
            "watch soon",
        ] {
            assert!(is_usage_error(bad, "watch"), "{bad}");
        }
    }

    #[test]
    fn extended_window_actions_and_display_commands_parse() {
        for (line, expected) in [
            ("window top", WindowAction::Top),
            ("window bottom", WindowAction::Bottom),
            ("window top-left", WindowAction::TopLeft),
            ("window topright", WindowAction::TopRight),
            ("window bottom-left", WindowAction::BottomLeft),
            ("window bottom-right", WindowAction::BottomRight),
            ("window center", WindowAction::Center),
            ("window centre", WindowAction::Center),
            ("window left-third", WindowAction::LeftThird),
            ("window center-third", WindowAction::CenterThird),
            ("window right-third", WindowAction::RightThird),
            ("window next-display", WindowAction::NextDisplay),
        ] {
            assert_eq!(parse(line), Command::Window(expected), "{line}");
        }
        assert_eq!(parse("display list"), Command::Display(DisplayTarget::List));
        assert_eq!(parse("display main"), Command::Display(DisplayTarget::Main));
        assert_eq!(parse("display next"), Command::Display(DisplayTarget::Next));
        assert_eq!(parse("display front"), Command::Display(DisplayTarget::Front));
        assert_eq!(parse("display 2"), Command::Display(DisplayTarget::Index(2)));
        for bad in ["display", "display 0", "display 17", "display left", "display 1 2"] {
            assert!(is_usage_error(bad, "display"), "{bad}");
        }
    }
}
