//! The `board` tool the model calls: its schema and the strict reading of its arguments.
//!
//! Everything the model sends is checked here, before anything reaches the page: unknown
//! fields, fields that do not belong to the action, empty or oversized text and control
//! characters are refused with a short reason the model can act on.

use crate::frame::{FramePicture, Mark};
use serde_json::{Map, Value, json};

/// The name the model calls the tool by.
pub const TOOL_NAME: &str = "board";

/// The largest arguments accepted, in bytes: well above any step the limits below allow.
pub const MAX_ARGUMENT_BYTES: usize = 24_000;
/// The most characters in a title.
pub const MAX_TITLE_CHARS: usize = 80;
/// The most blocks in one step.
pub const MAX_BLOCKS: usize = 4;
/// The most characters and lines of Mermaid source in one diagram.
pub const MAX_MERMAID_CHARS: usize = 3_000;
const MAX_MERMAID_LINES: usize = 60;
/// The most characters of LaTeX in one formula.
pub const MAX_TEX_CHARS: usize = 600;
/// The most characters and lines of one code block.
pub const MAX_CODE_CHARS: usize = 2_500;
const MAX_CODE_LINES: usize = 40;
const MAX_LANG_CHARS: usize = 24;
/// The most items in a list, and characters in one item.
pub const MAX_BULLETS: usize = 8;
const MAX_BULLET_CHARS: usize = 160;
/// The most characters in a text block and in a note.
pub const MAX_TEXT_CHARS: usize = 500;
const MAX_NOTE_CHARS: usize = 240;

/// One thing drawn on the board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A Mermaid diagram, from its source.
    Mermaid {
        /// The Mermaid source.
        code: String,
    },
    /// A formula, from LaTeX.
    Math {
        /// The LaTeX source, without dollar signs.
        tex: String,
    },
    /// Code, highlighted when the language is known.
    Code {
        /// The language's name, such as `rust` or `python`.
        lang: Option<String>,
        /// The code itself.
        text: String,
    },
    /// A list of short points.
    Bullets {
        /// The points, in order.
        items: Vec<String>,
    },
    /// A sentence or two.
    Text {
        /// The words.
        text: String,
    },
    /// The key point, boxed.
    Note {
        /// The words.
        text: String,
    },
    /// The paused frame shown large, with chalk marks on it. Made by the app from its own
    /// capture for a `frame` call; never read from a model's block.
    Frame {
        /// The picture.
        picture: FramePicture,
        /// The marks drawn on it, in order.
        marks: Vec<Mark>,
    },
}

impl Block {
    /// The word the model uses for this kind of block.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Mermaid { .. } => "mermaid",
            Self::Math { .. } => "math",
            Self::Code { .. } => "code",
            Self::Bullets { .. } => "bullets",
            Self::Text { .. } => "text",
            Self::Note { .. } => "note",
            Self::Frame { .. } => "frame",
        }
    }

    /// What the block is called in a result for the model.
    pub fn noun(&self) -> &'static str {
        match self {
            Self::Mermaid { .. } => "diagram",
            Self::Math { .. } => "formula",
            Self::Code { .. } => "code",
            Self::Bullets { .. } => "list",
            Self::Text { .. } => "text",
            Self::Note { .. } => "note",
            Self::Frame { .. } => "frame",
        }
    }
}

/// A call to the board, read and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardCall {
    /// Shows the board with a title, and optionally its first step.
    Open {
        /// The board's title.
        title: String,
        /// The first step, when the call carried one.
        blocks: Vec<Block>,
    },
    /// Adds one step.
    Add {
        /// The step's blocks, top to bottom.
        blocks: Vec<Block>,
    },
    /// Highlights a step.
    Focus {
        /// The step's number, from 1.
        step: usize,
    },
    /// Takes the last step off.
    Back,
    /// Takes every step off; the title stays.
    Clear,
    /// Fades the board out.
    Close,
    /// Asks what is at a point of the page, in CSS pixels from its top-left corner, and
    /// circles it briefly. Made by the app from the pointer, never read from the model.
    Hit {
        /// Distance from the page's left edge.
        x: i32,
        /// Distance from the page's top edge.
        y: i32,
    },
    /// Lists every diagram node on the board with its centre: for checks and measurements.
    Nodes,
    /// Sets the board aside and opens a child board in its place, for a closer look at one
    /// part; the board's frame and pinned picture stay.
    Drill {
        /// The child board's title, with the way down to it.
        title: String,
        /// True while the child's lesson is being written.
        is_thinking: bool,
    },
    /// Puts the board set aside by the last [`BoardCall::Drill`] back, as it was.
    Up,
    /// Shows one check question on the board, and its short answer when revealed.
    Quiz {
        /// The question's number, from 1.
        number: usize,
        /// How many questions there are.
        total: usize,
        /// The question.
        question: String,
        /// The short model answer, once it is to be shown.
        answer: Option<String>,
    },
    /// Draws more marks onto the frame that is the board's last step.
    Mark {
        /// The marks, in order.
        marks: Vec<Mark>,
    },
    /// Lays the whole board out below the visible page for a PDF, or takes that copy away.
    Sheet {
        /// True to lay it out, false to take it away.
        is_on: bool,
    },
}

impl BoardCall {
    /// The action's word, as the model wrote it.
    pub fn action(&self) -> &'static str {
        match self {
            Self::Open { .. } => "open",
            Self::Add { .. } => "add",
            Self::Focus { .. } => "focus",
            Self::Back => "back",
            Self::Clear => "clear",
            Self::Close => "close",
            Self::Hit { .. } => "hit",
            Self::Nodes => "nodes",
            Self::Drill { .. } => "drill",
            Self::Up => "up",
            Self::Quiz { .. } => "quiz",
            Self::Mark { .. } => "marks",
            Self::Sheet { .. } => "sheet",
        }
    }

    /// The blocks of the step the call adds, if any.
    pub fn blocks(&self) -> &[Block] {
        match self {
            Self::Open { blocks, .. } | Self::Add { blocks } => blocks,
            _ => &[],
        }
    }
}

/// What a call to the `board` tool asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Something the page draws or changes.
    Draw(BoardCall),
    /// The next step of the lesson `explain` planned: its blocks go on the board and its
    /// spoken line comes back, so the model never writes the blocks itself.
    Next,
    /// Puts the board away, as [`BoardCall::Close`]; with `resume_video`, the video that
    /// `explain` or `frame` paused is played again.
    Close {
        /// True when the paused video should play on.
        resume_video: bool,
    },
    /// Says which board element is under the person's pointer, and circles it.
    Point,
    /// Leaves a closer-look board and returns to the board it was opened from.
    Up,
    /// Repeats the current lesson step's line.
    Again,
    /// Shows the lesson's next check question; with `answer_shown`, reveals the current
    /// question's short answer instead.
    Quiz {
        /// True to reveal the current question's answer.
        answer_shown: bool,
    },
    /// Saves the lesson (with its closer looks) as notes and a PDF of the board.
    Save,
    /// Shows the paused frame (or the front window) large on the board with chalk marks on
    /// it, or draws the marks onto the frame already there.
    Frame {
        /// The board's title, used when the board is not open yet.
        title: Option<String>,
        /// The marks, in order; none just shows the frame.
        marks: Vec<Mark>,
    },
}

/// The tool's description and the JSON schema of its arguments, as offered to the model.
/// `with_lessons` adds `next`, `again`, `quiz`, `up` and `answer_shown`, which only mean
/// something when the `explain` tool is offered too.
pub fn spec(with_lessons: bool) -> (String, Value) {
    let mut description = "A chalkboard shown over the screen for teaching; only the person sees it. \
        `open` it with a title (and optionally the first step's blocks), then `add` one small step \
        at a time while you talk about it. `focus` highlights an earlier step by number, `back` \
        takes the last step off, `clear` empties the board, `close` puts it away. `point` says which \
        part of the board is under the person's mouse pointer and circles it; `save` keeps the board \
        as notes and a PDF in their Documents folder. `frame` shows the paused video frame (or the front \
        window) large as a step and draws `marks` on it; a `frame` right after another draws onto the \
        same frame. Before a fresh frame it skips a YouTube ad and pauses a playing video itself; `close` \
        with `resume_video: true` plays that video again. Each result says what was drawn, or why a \
        diagram did not parse."
        .to_owned();
    let mut actions = vec!["open", "add", "focus", "back", "clear", "close", "point", "save", "frame"];
    if with_lessons {
        description.push_str(
            " After `explain`, `next` draws the planned lesson's next step and gives the line to say: \
             use `next` for each planned step, and `add` only for an extra step of your own, such as \
             answering a question (the lesson keeps its place). `again` gives the current step's line once \
             more and `back` steps the lesson back too; `quiz` shows the check questions one at a time \
             (`answer_shown: true` reveals the current one's answer); `up` leaves a closer look for the \
             board it came from. To leave a lesson, `open` a new board or `close` this one. `close` with \
             `resume_video: true` also plays the video `explain` paused.",
        );
        actions.extend(["next", "again", "quiz", "up"]);
    }
    let mut parameters = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": actions },
            "title": { "type": "string", "description": "For open (or frame, when the board is closed): a short title." },
            "blocks": {
                "type": "array",
                "description": "For add (or open): the blocks of one step, drawn top to bottom. One or two is best.",
                "maxItems": MAX_BLOCKS,
                "items": {
                    "type": "object",
                    "properties": {
                        "type": { "type": "string", "enum": ["mermaid", "math", "code", "bullets", "text", "note"] },
                        "code": { "type": "string", "description": "mermaid: the Mermaid source." },
                        "tex": { "type": "string", "description": "math: LaTeX, without dollar signs." },
                        "lang": { "type": "string", "description": "code: the language, such as python." },
                        "text": { "type": "string", "description": "code, text or note: the content." },
                        "items": { "type": "array", "items": { "type": "string" }, "description": "bullets: short points." },
                    },
                    "required": ["type"],
                    "additionalProperties": false,
                },
            },
            "step": { "type": "integer", "minimum": 1, "description": "For focus: the step number." },
            "marks": crate::frame::marks_schema(),
            "resume_video": {
                "type": "boolean",
                "description": "For close: play the video that frame (or explain) paused.",
            },
        },
        "required": ["action"],
        "additionalProperties": false,
    });
    if with_lessons {
        parameters["properties"]["answer_shown"] = json!({
            "type": "boolean",
            "description": "For quiz: reveal the current question's short answer instead of the next question.",
        });
    }
    (description, parameters)
}

/// Reads a call's arguments, including the actions the app carries out beyond drawing:
/// `next`, `again`, `quiz`, `up`, `point`, `save`, and `close` with `resume_video`.
///
/// # Errors
/// Returns a short reason, meant for the model, when the arguments are not a valid call.
pub fn parse_request(arguments: &str) -> Result<Request, String> {
    let mut object = parse_object(arguments)?;
    match object.get("action").and_then(Value::as_str) {
        Some(action @ ("next" | "point" | "up" | "again" | "save")) => {
            only_keys(&object, &["action"], action)?;
            Ok(match action {
                "next" => Request::Next,
                "point" => Request::Point,
                "up" => Request::Up,
                "again" => Request::Again,
                _ => Request::Save,
            })
        }
        Some("quiz") => {
            let answer_shown = match object.remove("answer_shown") {
                None => false,
                Some(Value::Bool(shown)) => shown,
                Some(_) => return Err("`answer_shown` must be true or false".to_owned()),
            };
            only_keys(&object, &["action"], "quiz")?;
            Ok(Request::Quiz { answer_shown })
        }
        Some("frame") => {
            only_keys(&object, &["action", "title", "marks"], "frame")?;
            let title = match object.get("title") {
                None => None,
                Some(_) => Some(text_field(&object, "title", MAX_TITLE_CHARS, false)?),
            };
            let marks = match object.get("marks") {
                None => Vec::new(),
                Some(marks) => crate::frame::parse_marks(marks)?,
            };
            Ok(Request::Frame { title, marks })
        }
        Some("close") => {
            let resume_video = match object.remove("resume_video") {
                None => false,
                Some(Value::Bool(resume)) => resume,
                Some(_) => return Err("`resume_video` must be true or false".to_owned()),
            };
            only_keys(&object, &["action"], "close")?;
            Ok(Request::Close { resume_video })
        }
        _ => parse_fields(&object).map(Request::Draw),
    }
}

/// Reads a call's arguments.
///
/// # Errors
/// Returns a short reason, meant for the model, when the arguments are not a valid call.
pub fn parse_call(arguments: &str) -> Result<BoardCall, String> {
    parse_fields(&parse_object(arguments)?)
}

fn parse_object(arguments: &str) -> Result<Map<String, Value>, String> {
    if arguments.len() > MAX_ARGUMENT_BYTES {
        return Err(format!(
            "the arguments are too long (at most {MAX_ARGUMENT_BYTES} bytes): use smaller steps"
        ));
    }
    let value: Value =
        serde_json::from_str(arguments).map_err(|_| "the arguments are not valid JSON".to_owned())?;
    match value {
        Value::Object(object) => Ok(object),
        _ => Err("the arguments must be a JSON object".to_owned()),
    }
}

fn parse_fields(object: &Map<String, Value>) -> Result<BoardCall, String> {
    let action = object.get("action").and_then(Value::as_str).ok_or("`action` is missing")?;
    let allowed: &[&str] = match action {
        "open" => &["action", "title", "blocks"],
        "add" => &["action", "blocks"],
        "focus" => &["action", "step"],
        "back" | "clear" | "close" => &["action"],
        other => return Err(format!("unknown action `{}`", clip(other, 20))),
    };
    only_keys(object, allowed, action)?;
    match action {
        "open" => {
            let title = text_field(object, "title", MAX_TITLE_CHARS, false)?;
            let blocks = match object.get("blocks") {
                Some(blocks) => parse_blocks(blocks, true)?,
                None => Vec::new(),
            };
            Ok(BoardCall::Open { title, blocks })
        }
        "add" => {
            let blocks = object.get("blocks").ok_or("`add` needs `blocks`")?;
            Ok(BoardCall::Add { blocks: parse_blocks(blocks, false)? })
        }
        "focus" => {
            let step = object
                .get("step")
                .and_then(Value::as_u64)
                .filter(|step| *step >= 1)
                .ok_or("`focus` needs `step`, a step number from 1")?;
            Ok(BoardCall::Focus { step: usize::try_from(step).unwrap_or(usize::MAX) })
        }
        "back" => Ok(BoardCall::Back),
        "clear" => Ok(BoardCall::Clear),
        _ => Ok(BoardCall::Close),
    }
}

pub(crate) fn only_keys(object: &Map<String, Value>, allowed: &[&str], context: &str) -> Result<(), String> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(format!("`{}` does not belong in {context}", clip(key, 20))),
        None => Ok(()),
    }
}

fn parse_blocks(value: &Value, may_be_empty: bool) -> Result<Vec<Block>, String> {
    let list = value.as_array().ok_or("`blocks` must be a list")?;
    if list.is_empty() && !may_be_empty {
        return Err("`blocks` is empty: a step needs at least one block".to_owned());
    }
    if list.len() > MAX_BLOCKS {
        return Err(format!("a step holds at most {MAX_BLOCKS} blocks: split it into smaller steps"));
    }
    list.iter()
        .enumerate()
        .map(|(index, block)| parse_block(block).map_err(|reason| format!("block {}: {reason}", index + 1)))
        .collect()
}

/// Reads one block in the tool's format, with the same checks and limits as a call's.
///
/// # Errors
/// Returns a short reason when the block is not valid.
pub fn parse_block(value: &Value) -> Result<Block, String> {
    let object = value.as_object().ok_or("a block must be an object")?;
    let kind = object.get("type").and_then(Value::as_str).ok_or("`type` is missing")?;
    let block = match kind {
        "mermaid" => {
            only_keys(object, &["type", "code"], "a mermaid block")?;
            let code = text_field(object, "code", MAX_MERMAID_CHARS, true)?;
            check_lines(&code, MAX_MERMAID_LINES)?;
            Block::Mermaid { code }
        }
        "math" => {
            only_keys(object, &["type", "tex"], "a math block")?;
            Block::Math { tex: text_field(object, "tex", MAX_TEX_CHARS, true)? }
        }
        "code" => {
            only_keys(object, &["type", "lang", "text"], "a code block")?;
            let text = text_field(object, "text", MAX_CODE_CHARS, true)?;
            check_lines(&text, MAX_CODE_LINES)?;
            let lang = match object.get("lang") {
                None => None,
                Some(lang) => {
                    let lang = lang.as_str().ok_or("`lang` must be text")?.trim().to_ascii_lowercase();
                    let is_name = lang.chars().count() <= MAX_LANG_CHARS
                        && lang.chars().all(|c| c.is_ascii_alphanumeric() || "+#._-".contains(c));
                    if !is_name {
                        return Err("`lang` must be a language name such as python".to_owned());
                    }
                    (!lang.is_empty()).then_some(lang)
                }
            };
            Block::Code { lang, text }
        }
        "bullets" => {
            only_keys(object, &["type", "items"], "a bullets block")?;
            let items =
                object.get("items").and_then(Value::as_array).ok_or("`items` must be a list of text")?;
            if items.is_empty() || items.len() > MAX_BULLETS {
                return Err(format!("`items` holds 1 to {MAX_BULLETS} points"));
            }
            let items = items
                .iter()
                .map(|item| {
                    let item = item.as_str().ok_or("every item must be text")?;
                    checked_text(item, "an item", MAX_BULLET_CHARS, false)
                })
                .collect::<Result<Vec<_>, String>>()?;
            Block::Bullets { items }
        }
        "text" => {
            only_keys(object, &["type", "text"], "a text block")?;
            Block::Text { text: text_field(object, "text", MAX_TEXT_CHARS, true)? }
        }
        "note" => {
            only_keys(object, &["type", "text"], "a note block")?;
            Block::Note { text: text_field(object, "text", MAX_NOTE_CHARS, true)? }
        }
        other => return Err(format!("unknown block type `{}`", clip(other, 20))),
    };
    Ok(block)
}

fn text_field(
    object: &Map<String, Value>,
    key: &str,
    max_chars: usize,
    is_multiline: bool,
) -> Result<String, String> {
    let text = object.get(key).and_then(Value::as_str).ok_or_else(|| format!("`{key}` must be text"))?;
    checked_text(text, &format!("`{key}`"), max_chars, is_multiline)
}

/// Trims `text` and checks it is non-empty, short enough and free of control characters
/// (line breaks and tabs are allowed where the text may span lines; `\r` is dropped).
pub(crate) fn checked_text(
    text: &str,
    name: &str,
    max_chars: usize,
    is_multiline: bool,
) -> Result<String, String> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    // Multi-line text keeps the first line's indent, which matters in code.
    let text = if is_multiline { text.trim_start_matches('\n').trim_end() } else { text.trim() }.to_owned();
    if text.trim().is_empty() {
        return Err(format!("{name} is empty"));
    }
    let count = text.chars().count();
    if count > max_chars {
        return Err(format!("{name} is too long ({count} characters, at most {max_chars})"));
    }
    let is_allowed = |c: char| !c.is_control() || (is_multiline && (c == '\n' || c == '\t'));
    if !text.chars().all(is_allowed) {
        return Err(format!("{name} holds control characters"));
    }
    Ok(text)
}

fn check_lines(text: &str, max_lines: usize) -> Result<(), String> {
    let lines = text.lines().count();
    if lines > max_lines {
        return Err(format!("too many lines ({lines}, at most {max_lines}): keep each step small"));
    }
    Ok(())
}

/// The first `max` characters of `text`, for quoting the model's words back to it.
pub(crate) fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spec_names_every_action_and_block_type() {
        let (description, parameters) = spec(false);
        assert!(description.contains("`open`") && description.contains("`close`"));
        assert!(!description.contains("`next`"));
        // `frame` pauses a video in any session, so `close` can always play it again.
        assert_eq!(parameters["properties"]["resume_video"]["type"], "boolean");
        assert!(
            description.contains("pauses a playing video itself") && description.contains("resume_video")
        );
        assert_eq!(
            parameters["properties"]["action"]["enum"],
            json!(["open", "add", "focus", "back", "clear", "close", "point", "save", "frame"])
        );
        assert!(parameters["properties"].get("answer_shown").is_none());
        assert_eq!(parameters["properties"]["marks"]["maxItems"], crate::frame::MAX_MARKS);
        assert_eq!(
            parameters["properties"]["blocks"]["items"]["properties"]["type"]["enum"],
            json!(["mermaid", "math", "code", "bullets", "text", "note"])
        );
        assert_eq!(parameters["additionalProperties"], false);
        assert_eq!(parameters["required"], json!(["action"]));
    }

    #[test]
    fn each_action_parses() {
        assert_eq!(
            parse_call(r#"{"action":"open","title":"  How TCP works "}"#),
            Ok(BoardCall::Open { title: "How TCP works".to_owned(), blocks: vec![] })
        );
        assert_eq!(
            parse_call(r#"{"action":"add","blocks":[{"type":"mermaid","code":"flowchart LR\n A --> B\n"}]}"#),
            Ok(BoardCall::Add { blocks: vec![Block::Mermaid { code: "flowchart LR\n A --> B".to_owned() }] })
        );
        assert_eq!(parse_call(r#"{"action":"focus","step":2}"#), Ok(BoardCall::Focus { step: 2 }));
        assert_eq!(parse_call(r#"{"action":"back"}"#), Ok(BoardCall::Back));
        assert_eq!(parse_call(r#"{"action":"clear"}"#), Ok(BoardCall::Clear));
        assert_eq!(parse_call(r#"{"action":"close"}"#), Ok(BoardCall::Close));
    }

    #[test]
    fn every_block_type_parses() {
        let call = parse_call(
            r#"{"action":"open","title":"T","blocks":[
                {"type":"math","tex":"e^{i\\pi}+1=0"},
                {"type":"code","lang":" Python ","text":"def f():\n\treturn 1"},
                {"type":"bullets","items":[" one ","two"]},
                {"type":"note","text":"Remember this"}]}"#,
        );
        let Ok(BoardCall::Open { blocks, .. }) = call else { panic!("not an open: {call:?}") };
        assert_eq!(blocks[0], Block::Math { tex: "e^{i\\pi}+1=0".to_owned() });
        assert_eq!(
            blocks[1],
            Block::Code { lang: Some("python".to_owned()), text: "def f():\n\treturn 1".to_owned() }
        );
        assert_eq!(blocks[2], Block::Bullets { items: vec!["one".to_owned(), "two".to_owned()] });
        assert_eq!(blocks[3], Block::Note { text: "Remember this".to_owned() });
        assert_eq!(
            parse_call(r#"{"action":"add","blocks":[{"type":"text","text":"Plain words."}]}"#)
                .map(|call| call.blocks()[0].kind()),
            Ok("text")
        );
        assert_eq!(
            parse_call(r#"{"action":"add","blocks":[{"type":"code","text":"x = 1"}]}"#),
            Ok(BoardCall::Add { blocks: vec![Block::Code { lang: None, text: "x = 1".to_owned() }] })
        );
    }

    #[test]
    fn malformed_calls_are_refused_with_a_reason() {
        let cases = [
            ("not json", "not valid JSON"),
            ("[1]", "JSON object"),
            ("{}", "`action` is missing"),
            (r#"{"action":"draw"}"#, "unknown action `draw`"),
            (r#"{"action":"open"}"#, "`title` must be text"),
            (r#"{"action":"open","title":"   "}"#, "`title` is empty"),
            (r#"{"action":"add"}"#, "needs `blocks`"),
            (r#"{"action":"add","blocks":[]}"#, "`blocks` is empty"),
            (r#"{"action":"add","blocks":{}}"#, "must be a list"),
            (r#"{"action":"close","title":"x"}"#, "`title` does not belong in close"),
            (r#"{"action":"focus"}"#, "needs `step`"),
            (r#"{"action":"focus","step":0}"#, "needs `step`"),
            (r#"{"action":"focus","step":"2"}"#, "needs `step`"),
            (r#"{"action":"add","blocks":[{"code":"x"}]}"#, "block 1: `type` is missing"),
            (r#"{"action":"add","blocks":[{"type":"svg","code":"x"}]}"#, "unknown block type `svg`"),
            (
                r#"{"action":"add","blocks":[{"type":"mermaid","tex":"x"}]}"#,
                "`tex` does not belong in a mermaid block",
            ),
            (r#"{"action":"add","blocks":[{"type":"mermaid","code":""}]}"#, "`code` is empty"),
            (r#"{"action":"add","blocks":[{"type":"bullets","items":[]}]}"#, "1 to 8 points"),
            (r#"{"action":"add","blocks":[{"type":"bullets","items":[1]}]}"#, "must be text"),
            (r#"{"action":"add","blocks":[{"type":"code","lang":"py thon","text":"x"}]}"#, "language name"),
            (r#"{"action":"add","blocks":[{"type":"text","text":"a\u0000b"}]}"#, "control characters"),
            (r#"{"action":"open","title":"line\nbreak"}"#, "control characters"),
        ];
        for (arguments, reason) in cases {
            match parse_call(arguments) {
                Err(error) => assert!(error.contains(reason), "{arguments}: {error}"),
                Ok(call) => panic!("{arguments} was accepted as {call:?}"),
            }
        }
    }

    #[test]
    fn size_limits_hold() {
        let block = |kind: &str, key: &str, text: String| {
            json!({"action": "add", "blocks": [{"type": kind, key: text}]}).to_string()
        };
        assert!(parse_call(&block("mermaid", "code", "a".repeat(MAX_MERMAID_CHARS))).is_ok());
        assert!(parse_call(&block("mermaid", "code", "a".repeat(MAX_MERMAID_CHARS + 1))).is_err());
        assert!(
            parse_call(&block("mermaid", "code", "a\n".repeat(61)))
                .is_err_and(|e| e.contains("too many lines"))
        );
        assert!(parse_call(&block("math", "tex", "x".repeat(MAX_TEX_CHARS + 1))).is_err());
        assert!(
            parse_call(&block("text", "text", "é".repeat(MAX_TEXT_CHARS))).is_ok(),
            "characters, not bytes"
        );
        assert!(parse_call(&block("text", "text", "x".repeat(MAX_TEXT_CHARS + 1))).is_err());
        assert!(parse_call(&block("note", "text", "x".repeat(241))).is_err());
        assert!(parse_call(&block("code", "text", "x\n".repeat(41))).is_err());
        let title = json!({"action": "open", "title": "t".repeat(MAX_TITLE_CHARS + 1)}).to_string();
        assert!(parse_call(&title).is_err_and(|e| e.contains("too long")));
        let five =
            json!({"action": "add", "blocks": vec![json!({"type": "text", "text": "x"}); 5]}).to_string();
        assert!(parse_call(&five).is_err_and(|e| e.contains("at most 4 blocks")));
        let nine =
            json!({"action": "add", "blocks": [{"type": "bullets", "items": vec!["x"; 9]}]}).to_string();
        assert!(parse_call(&nine).is_err());
        let huge = format!(r#"{{"action":"close","pad":"{}"}}"#, "x".repeat(MAX_ARGUMENT_BYTES));
        assert!(parse_call(&huge).is_err_and(|e| e.contains("too long")));
    }

    #[test]
    fn the_lesson_spec_adds_next_and_resume_video() {
        let (description, parameters) = spec(true);
        assert!(description.contains("`next`") && description.contains("resume_video"));
        assert!(description.contains("use `next` for each planned step"), "{description}");
        assert!(description.contains("`add` only for an extra step of your own"), "{description}");
        assert!(description.contains("To leave a lesson, `open` a new board or `close`"), "{description}");
        assert_eq!(
            parameters["properties"]["action"]["enum"],
            json!([
                "open", "add", "focus", "back", "clear", "close", "point", "save", "frame", "next", "again",
                "quiz", "up"
            ])
        );
        assert_eq!(parameters["properties"]["resume_video"]["type"], "boolean");
        assert_eq!(parameters["properties"]["answer_shown"]["type"], "boolean");
        for word in ["`again`", "`quiz`", "`up`", "answer_shown"] {
            assert!(description.contains(word), "{word}");
        }
    }

    #[test]
    fn the_lesson_and_pointer_actions_take_no_extra_keys() {
        assert_eq!(parse_request(r#"{"action":"point"}"#), Ok(Request::Point));
        assert_eq!(parse_request(r#"{"action":"up"}"#), Ok(Request::Up));
        assert_eq!(parse_request(r#"{"action":"again"}"#), Ok(Request::Again));
        assert_eq!(parse_request(r#"{"action":"save"}"#), Ok(Request::Save));
        assert_eq!(parse_request(r#"{"action":"quiz"}"#), Ok(Request::Quiz { answer_shown: false }));
        assert_eq!(
            parse_request(r#"{"action":"quiz","answer_shown":true}"#),
            Ok(Request::Quiz { answer_shown: true })
        );
        for (arguments, reason) in [
            (r#"{"action":"point","x":3}"#, "`x` does not belong in point"),
            (r#"{"action":"save","title":"x"}"#, "`title` does not belong in save"),
            (r#"{"action":"up","step":1}"#, "`step` does not belong in up"),
            (r#"{"action":"again","blocks":[]}"#, "`blocks` does not belong in again"),
            (r#"{"action":"quiz","answer_shown":"yes"}"#, "true or false"),
            (r#"{"action":"quiz","step":2}"#, "`step` does not belong in quiz"),
            (r#"{"action":"next","answer_shown":true}"#, "does not belong in next"),
        ] {
            match parse_request(arguments) {
                Err(error) => assert!(error.contains(reason), "{arguments}: {error}"),
                Ok(request) => panic!("{arguments} was accepted as {request:?}"),
            }
        }
        // The app's own page actions are never something the model may send.
        for action in ["hit", "nodes", "drill", "sheet", "marks"] {
            let arguments = format!(r#"{{"action":"{action}"}}"#);
            assert!(parse_request(&arguments).is_err_and(|e| e.contains("unknown action")), "{action}");
        }
        assert!(parse_call(r#"{"action":"quiz"}"#).is_err() && parse_call(r#"{"action":"up"}"#).is_err());
    }

    #[test]
    fn a_frame_request_takes_an_optional_title_and_checked_marks() {
        assert_eq!(parse_request(r#"{"action":"frame"}"#), Ok(Request::Frame { title: None, marks: vec![] }));
        let request = parse_request(
            r#"{"action":"frame","title":" The slide ","marks":[{"kind":"circle","x":0.5,"y":0.4,"r":0.05}]}"#,
        );
        let Ok(Request::Frame { title, marks }) = request else { panic!("{request:?}") };
        assert_eq!(title.as_deref(), Some("The slide"));
        assert_eq!(marks.len(), 1);
        for (arguments, reason) in [
            (r#"{"action":"frame","blocks":[]}"#, "`blocks` does not belong in frame"),
            (r#"{"action":"frame","src":"data:image/png;base64,AA=="}"#, "`src` does not belong in frame"),
            (r#"{"action":"frame","marks":{}}"#, "must be a list"),
            (r#"{"action":"frame","marks":[{"kind":"box","x":2,"y":0,"x2":0.5,"y2":0.5}]}"#, "mark 1: `x`"),
            (r#"{"action":"frame","title":""}"#, "`title` is empty"),
        ] {
            match parse_request(arguments) {
                Err(error) => assert!(error.contains(reason), "{arguments}: {error}"),
                Ok(request) => panic!("{arguments} was accepted as {request:?}"),
            }
        }
        // A frame block is the app's own: the model cannot send one in a step.
        let block = r#"{"action":"add","blocks":[{"type":"frame","src":"data:image/jpeg;base64,AA=="}]}"#;
        assert!(parse_call(block).is_err_and(|e| e.contains("unknown block type `frame`")));
    }

    #[test]
    fn requests_read_next_close_and_everything_else() {
        assert_eq!(parse_request(r#"{"action":"next"}"#), Ok(Request::Next));
        assert_eq!(parse_request(r#"{"action":"close"}"#), Ok(Request::Close { resume_video: false }));
        assert_eq!(
            parse_request(r#"{"action":"close","resume_video":true}"#),
            Ok(Request::Close { resume_video: true })
        );
        assert_eq!(
            parse_request(r#"{"action":"open","title":"T"}"#),
            Ok(Request::Draw(BoardCall::Open { title: "T".to_owned(), blocks: vec![] }))
        );
        for (arguments, reason) in [
            (r#"{"action":"next","step":2}"#, "`step` does not belong in next"),
            (r#"{"action":"close","resume_video":"yes"}"#, "true or false"),
            (r#"{"action":"close","title":"x"}"#, "`title` does not belong in close"),
            (r#"{"action":"add","resume_video":true,"blocks":[]}"#, "does not belong in add"),
            ("[]", "JSON object"),
            (r#"{"action":"draw"}"#, "unknown action"),
        ] {
            match parse_request(arguments) {
                Err(error) => assert!(error.contains(reason), "{arguments}: {error}"),
                Ok(request) => panic!("{arguments} was accepted as {request:?}"),
            }
        }
        // The plain parser still refuses the lesson actions.
        assert!(parse_call(r#"{"action":"next"}"#).is_err());
    }

    #[test]
    fn lesson_requests_are_strict_about_their_keys_and_case() {
        for (arguments, reason) in [
            (r#"{"action":"next","resume_video":true}"#, "`resume_video` does not belong in next"),
            (r#"{"action":"next","blocks":[]}"#, "does not belong in next"),
            (r#"{"action":"close","resume_video":null}"#, "true or false"),
            (r#"{"action":"close","resume_video":1}"#, "true or false"),
            (r#"{"action":"close","resume_video":[true]}"#, "true or false"),
            (r#"{"action":"Next"}"#, "unknown action"),
            (r#"{"action":"CLOSE"}"#, "unknown action"),
            (r#"{"action":"next "}"#, "unknown action"),
            (r#"{"action":null}"#, "action"),
            (r#"{}"#, "action"),
            ("", "valid JSON"),
        ] {
            match parse_request(arguments) {
                Err(error) => assert!(error.contains(reason), "{arguments}: {error}"),
                Ok(request) => panic!("{arguments} was accepted as {request:?}"),
            }
        }
        assert_eq!(
            parse_request(r#"{"action":"close","resume_video":false}"#),
            Ok(Request::Close { resume_video: false })
        );
        // Every action other than the two lesson ones still goes through the plain checks.
        assert!(matches!(parse_request(r#"{"action":"clear"}"#), Ok(Request::Draw(BoardCall::Clear))));
        assert!(matches!(parse_request(r#"{"action":"back"}"#), Ok(Request::Draw(BoardCall::Back))));
    }

    #[test]
    fn a_plain_board_session_offers_no_lesson_actions_and_refuses_them() {
        let (_, parameters) = spec(false);
        let actions = parameters["properties"]["action"]["enum"].as_array().cloned().unwrap_or_default();
        assert!(!actions.contains(&json!("next")));
        assert!(parse_call(r#"{"action":"close","resume_video":true}"#).is_err());
        assert!(matches!(parse_call(r#"{"action":"close"}"#), Ok(BoardCall::Close)));
    }

    #[test]
    fn quoted_model_words_are_clipped() {
        let error = parse_call(&json!({"action": "x".repeat(500)}).to_string()).expect_err("refused");
        assert!(error.len() < 60, "{error}");
    }
}

#[cfg(test)]
mod edge_cases {
    use super::*;

    fn add_block(block: &Value) -> String {
        json!({"action": "add", "blocks": [block]}).to_string()
    }

    fn refusal(arguments: &str) -> String {
        match parse_call(arguments) {
            Err(error) => error,
            Ok(call) => panic!("{arguments} was accepted as {call:?}"),
        }
    }

    #[test]
    fn the_argument_size_limit_is_exact() {
        let body = r#"{"action":"close"}"#;
        let at_limit = format!("{body}{}", " ".repeat(MAX_ARGUMENT_BYTES - body.len()));
        assert_eq!(at_limit.len(), MAX_ARGUMENT_BYTES);
        assert_eq!(parse_call(&at_limit), Ok(BoardCall::Close));
        let over = format!("{at_limit} ");
        assert!(refusal(&over).contains("too long"));
        // The limit is read before the JSON, so even invalid text that long says why.
        assert!(refusal(&"x".repeat(MAX_ARGUMENT_BYTES + 1)).contains("too long"));
    }

    #[test]
    fn empty_and_blank_input_is_refused() {
        assert!(refusal("").contains("not valid JSON"));
        assert!(refusal("   ").contains("not valid JSON"));
        assert!(refusal("null").contains("JSON object"));
        assert!(refusal("\"close\"").contains("JSON object"));
        assert!(refusal(r#"{"action":"close"} trailing"#).contains("not valid JSON"));
    }

    #[test]
    fn the_action_must_be_one_known_lowercase_word() {
        assert!(refusal(r#"{"action":5}"#).contains("`action` is missing"));
        assert!(refusal(r#"{"action":null}"#).contains("`action` is missing"));
        assert!(refusal(r#"{"action":""}"#).contains("unknown action ``"));
        assert!(refusal(r#"{"action":"Open","title":"x"}"#).contains("unknown action `Open`"));
        assert!(refusal(r#"{"action":"close "}"#).contains("unknown action"));
        // The internal `reset` message is not something the model may send.
        assert!(refusal(r#"{"action":"reset"}"#).contains("unknown action `reset`"));
    }

    #[test]
    fn quoted_words_are_clipped_by_characters_not_bytes() {
        let error = refusal(&json!({"action": "é".repeat(100)}).to_string());
        assert!(error.contains(&"é".repeat(20)) && !error.contains(&"é".repeat(21)), "{error}");
        let key = refusal(&json!({"action": "close", "ключ".repeat(10): 1}).to_string());
        assert!(key.chars().count() < 60, "{key}");
    }

    #[test]
    fn each_action_refuses_the_keys_of_the_others() {
        let cases = [
            (r#"{"action":"open","title":"t","step":1}"#, "`step` does not belong in open"),
            (r#"{"action":"open","title":"t","extra":1}"#, "`extra` does not belong in open"),
            (
                r#"{"action":"add","title":"t","blocks":[{"type":"text","text":"x"}]}"#,
                "`title` does not belong in add",
            ),
            (
                r#"{"action":"add","step":1,"blocks":[{"type":"text","text":"x"}]}"#,
                "`step` does not belong in add",
            ),
            (r#"{"action":"focus","step":1,"blocks":[]}"#, "`blocks` does not belong in focus"),
            (r#"{"action":"focus","step":1,"title":"x"}"#, "`title` does not belong in focus"),
            (r#"{"action":"back","step":1}"#, "`step` does not belong in back"),
            (r#"{"action":"clear","blocks":[]}"#, "`blocks` does not belong in clear"),
            (r#"{"action":"close","title":"x"}"#, "`title` does not belong in close"),
        ];
        for (arguments, reason) in cases {
            assert!(refusal(arguments).contains(reason), "{arguments}");
        }
    }

    #[test]
    fn each_block_type_refuses_the_keys_of_the_others() {
        let cases = [
            (json!({"type": "math", "code": "x"}), "`code` does not belong in a math block"),
            (json!({"type": "math", "tex": "x", "lang": "a"}), "`lang` does not belong in a math block"),
            (json!({"type": "code", "text": "x", "code": "y"}), "`code` does not belong in a code block"),
            (
                json!({"type": "bullets", "items": ["a"], "text": "y"}),
                "`text` does not belong in a bullets block",
            ),
            (json!({"type": "text", "text": "x", "items": ["a"]}), "`items` does not belong in a text block"),
            (json!({"type": "note", "text": "x", "tex": "y"}), "`tex` does not belong in a note block"),
            (
                json!({"type": "mermaid", "code": "x", "text": "y"}),
                "`text` does not belong in a mermaid block",
            ),
        ];
        for (block, reason) in cases {
            assert!(refusal(&add_block(&block)).contains(reason), "{block}");
        }
    }

    #[test]
    fn a_missing_or_mistyped_field_names_itself() {
        let cases = [
            (json!({"type": "mermaid"}), "`code` must be text"),
            (json!({"type": "mermaid", "code": 5}), "`code` must be text"),
            (json!({"type": "math", "tex": null}), "`tex` must be text"),
            (json!({"type": "code"}), "`text` must be text"),
            (json!({"type": "code", "text": ["x"]}), "`text` must be text"),
            (json!({"type": "text"}), "`text` must be text"),
            (json!({"type": "note", "text": {}}), "`text` must be text"),
            (json!({"type": "bullets"}), "`items` must be a list"),
            (json!({"type": "bullets", "items": "one"}), "`items` must be a list"),
            (json!({"type": 5}), "`type` is missing"),
            (json!({"type": null}), "`type` is missing"),
        ];
        for (block, reason) in cases {
            assert!(refusal(&add_block(&block)).contains(reason), "{block}");
        }
        assert!(refusal(r#"{"action":"add","blocks":["text"]}"#).contains("a block must be an object"));
        assert!(refusal(r#"{"action":"add","blocks":[null]}"#).contains("a block must be an object"));
    }

    #[test]
    fn a_refusal_names_the_block_that_caused_it() {
        let arguments = json!({"action": "add", "blocks": [
            {"type": "text", "text": "fine"},
            {"type": "math", "tex": ""},
        ]})
        .to_string();
        let error = refusal(&arguments);
        assert!(error.starts_with("block 2:") && error.contains("`tex` is empty"), "{error}");
    }

    #[test]
    fn open_may_carry_no_blocks_or_an_empty_list_but_not_a_bad_one() {
        assert_eq!(
            parse_call(r#"{"action":"open","title":"T","blocks":[]}"#),
            Ok(BoardCall::Open { title: "T".to_owned(), blocks: vec![] })
        );
        assert!(refusal(r#"{"action":"open","title":"T","blocks":null}"#).contains("must be a list"));
        assert!(refusal(r#"{"action":"open","title":"T","blocks":"x"}"#).contains("must be a list"));
        let five =
            json!({"action": "open", "title": "T", "blocks": vec![json!({"type": "text", "text": "x"}); 5]});
        assert!(refusal(&five.to_string()).contains("at most 4 blocks"));
        let four =
            json!({"action": "open", "title": "T", "blocks": vec![json!({"type": "text", "text": "x"}); 4]});
        assert!(parse_call(&four.to_string()).is_ok_and(|call| call.blocks().len() == 4));
    }

    #[test]
    fn focus_steps_must_be_whole_positive_numbers() {
        for step in ["-1", "0", "1.5", "1.0", "\"1\"", "null", "true", "[1]"] {
            let arguments = format!(r#"{{"action":"focus","step":{step}}}"#);
            assert!(refusal(&arguments).contains("needs `step`"), "{arguments}");
        }
        // Range is the board's to judge: a huge number parses and is refused with its steps.
        let huge = format!(r#"{{"action":"focus","step":{}}}"#, u64::MAX);
        assert_eq!(
            parse_call(&huge),
            Ok(BoardCall::Focus { step: usize::try_from(u64::MAX).unwrap_or(usize::MAX) })
        );
        // Beyond u64 is not a step number at all.
        assert!(refusal(r#"{"action":"focus","step":18446744073709551616}"#).contains("needs `step`"));
    }

    #[test]
    fn titles_are_trimmed_single_line_and_bounded() {
        let title = |text: &str| parse_call(&json!({"action": "open", "title": text}).to_string());
        assert!(title(&"t".repeat(MAX_TITLE_CHARS)).is_ok());
        assert!(title(&"é".repeat(MAX_TITLE_CHARS)).is_ok(), "characters, not bytes");
        assert!(title(&"é".repeat(MAX_TITLE_CHARS + 1)).is_err_and(|e| e.contains("81 characters")));
        assert!(title("a\tb").is_err_and(|e| e.contains("control characters")));
        assert!(title("a\r\nb").is_err_and(|e| e.contains("control characters")));
        assert!(title("a\rb").is_err_and(|e| e.contains("control characters")));
        assert!(title("a\u{0085}b").is_err_and(|e| e.contains("control characters")));
        assert!(title("\u{007f}").is_err());
        assert!(title("\n\t ").is_err_and(|e| e.contains("is empty")));
        // The limit counts what is kept, after trimming.
        assert!(title(&format!("  {}  ", "t".repeat(MAX_TITLE_CHARS))).is_ok());
    }

    #[test]
    fn line_separators_are_ordinary_text_not_control_characters() {
        // U+2028 and U+2029 are not control characters: they are kept inside the text and
        // made safe where the script is built (see `page::script`).
        let call = parse_call(&add_block(&json!({"type": "text", "text": "a\u{2028}b\u{2029}c"})));
        assert_eq!(
            call,
            Ok(BoardCall::Add { blocks: vec![Block::Text { text: "a\u{2028}b\u{2029}c".to_owned() }] })
        );
        let title = parse_call(&json!({"action": "open", "title": "x\u{2028}y"}).to_string());
        assert_eq!(title, Ok(BoardCall::Open { title: "x\u{2028}y".to_owned(), blocks: vec![] }));
        // They are whitespace: a title trims them at both ends, multi-line text only at the
        // end (its start keeps its indent); alone they are empty.
        let padded = parse_call(&json!({"action": "open", "title": "\u{2028}hi\u{2029}"}).to_string());
        assert_eq!(padded, Ok(BoardCall::Open { title: "hi".to_owned(), blocks: vec![] }));
        let trimmed = parse_call(&add_block(&json!({"type": "text", "text": "\u{2028}hi\u{2029}"})));
        assert_eq!(
            trimmed,
            Ok(BoardCall::Add { blocks: vec![Block::Text { text: "\u{2028}hi".to_owned() }] })
        );
        assert!(
            refusal(&add_block(&json!({"type": "text", "text": "\u{2028}\u{2029}"}))).contains("is empty")
        );
    }

    #[test]
    fn multiline_text_normalises_line_endings_and_keeps_the_indent() {
        let code = |text: &str| match parse_call(&add_block(&json!({"type": "code", "text": text}))) {
            Ok(BoardCall::Add { blocks }) => blocks,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            code("\r\n  if x:\r\n    y\r\n\r\n"),
            vec![Block::Code { lang: None, text: "  if x:\n    y".to_owned() }]
        );
        assert_eq!(code("a\rb"), vec![Block::Code { lang: None, text: "a\nb".to_owned() }]);
        assert!(refusal(&add_block(&json!({"type": "code", "text": "   \n\t\n"}))).contains("is empty"));
        for control in ["\u{0}", "\u{7}", "\u{1b}", "\u{0085}", "\u{7f}"] {
            let error = refusal(&add_block(&json!({"type": "code", "text": format!("a{control}b")})));
            assert!(error.contains("control characters"), "{control:?}: {error}");
        }
    }

    #[test]
    fn mermaid_and_code_line_limits_are_exact() {
        let mermaid = |lines: usize| add_block(&json!({"type": "mermaid", "code": "a\n".repeat(lines)}));
        assert!(parse_call(&mermaid(60)).is_ok());
        assert!(refusal(&mermaid(61)).contains("too many lines (61, at most 60)"));
        let code = |lines: usize| add_block(&json!({"type": "code", "text": "x\n".repeat(lines)}));
        assert!(parse_call(&code(40)).is_ok());
        assert!(refusal(&code(41)).contains("too many lines (41, at most 40)"));
        // Blank lines count too.
        let blank = add_block(&json!({"type": "code", "text": format!("x{}x", "\n".repeat(40))}));
        assert!(refusal(&blank).contains("too many lines"));
    }

    #[test]
    fn character_limits_are_exact_for_every_block_type() {
        let ok = |kind: &str, key: &str, count: usize| {
            parse_call(&add_block(&json!({"type": kind, key: "é".repeat(count)}))).is_ok()
        };
        for (kind, key, max) in [
            ("mermaid", "code", MAX_MERMAID_CHARS),
            ("math", "tex", MAX_TEX_CHARS),
            ("code", "text", MAX_CODE_CHARS),
            ("text", "text", MAX_TEXT_CHARS),
            ("note", "text", 240),
        ] {
            assert!(ok(kind, key, max), "{kind} at {max}");
            assert!(!ok(kind, key, max + 1), "{kind} at {}", max + 1);
        }
    }

    #[test]
    fn bullet_items_are_bounded_trimmed_and_single_line() {
        let bullets = |items: Value| parse_call(&add_block(&json!({"type": "bullets", "items": items})));
        assert!(bullets(json!(vec!["x"; MAX_BULLETS])).is_ok());
        assert!(bullets(json!(vec!["x"; MAX_BULLETS + 1])).is_err_and(|e| e.contains("1 to 8 points")));
        assert!(bullets(json!(["é".repeat(160)])).is_ok());
        assert!(bullets(json!(["é".repeat(161)])).is_err_and(|e| e.contains("an item is too long")));
        assert!(bullets(json!(["fine", "  "])).is_err_and(|e| e.contains("an item is empty")));
        assert!(bullets(json!(["two\nlines"])).is_err_and(|e| e.contains("control characters")));
        assert!(bullets(json!(["ok", null])).is_err_and(|e| e.contains("every item must be text")));
        assert!(bullets(json!(["ok", {"a": 1}])).is_err_and(|e| e.contains("every item must be text")));
    }

    #[test]
    fn language_names_are_validated_and_lowercased() {
        let lang =
            |value: Value| match parse_call(&add_block(&json!({"type": "code", "text": "x", "lang": value})))
            {
                Ok(BoardCall::Add { blocks }) => match blocks.into_iter().next() {
                    Some(Block::Code { lang, .. }) => Ok(lang),
                    other => panic!("{other:?}"),
                },
                Ok(other) => panic!("{other:?}"),
                Err(error) => Err(error),
            };
        assert_eq!(lang(json!("C++")), Ok(Some("c++".to_owned())));
        assert_eq!(lang(json!("C#")), Ok(Some("c#".to_owned())));
        assert_eq!(lang(json!("objective-c")), Ok(Some("objective-c".to_owned())));
        assert_eq!(lang(json!("")), Ok(None));
        assert_eq!(lang(json!("   ")), Ok(None));
        assert_eq!(lang(json!("a".repeat(24))), Ok(Some("a".repeat(24))));
        assert!(lang(json!("a".repeat(25))).is_err());
        for bad in ["py thon", "py\nthon", "pythön", "<script>", "a;b", "a/b"] {
            assert!(lang(json!(bad)).is_err_and(|e| e.contains("language name")), "{bad:?}");
        }
        for not_text in [json!(null), json!(5), json!(["python"])] {
            assert!(lang(not_text).is_err_and(|e| e.contains("`lang` must be text")));
        }
    }

    #[test]
    fn hostile_text_is_accepted_as_plain_text() {
        let hostile = "</script><img src=x onerror=alert(1)> \"quoted\" \\ back\\slash ${x} `tick` {{x}}";
        let call = parse_call(&add_block(&json!({"type": "text", "text": hostile})));
        assert_eq!(call, Ok(BoardCall::Add { blocks: vec![Block::Text { text: hostile.to_owned() }] }));
    }

    #[test]
    fn spec_limits_match_the_checks() {
        let (_, parameters) = spec(false);
        assert_eq!(parameters["properties"]["blocks"]["maxItems"], MAX_BLOCKS);
        assert_eq!(parameters["properties"]["blocks"]["items"]["additionalProperties"], false);
        assert_eq!(parameters["properties"]["step"]["minimum"], 1);
    }

    #[test]
    fn kinds_and_nouns_cover_every_block() {
        let blocks = [
            Block::Mermaid { code: String::new() },
            Block::Math { tex: String::new() },
            Block::Code { lang: None, text: String::new() },
            Block::Bullets { items: vec![] },
            Block::Text { text: String::new() },
            Block::Note { text: String::new() },
        ];
        let kinds: Vec<_> = blocks.iter().map(Block::kind).collect();
        assert_eq!(kinds, ["mermaid", "math", "code", "bullets", "text", "note"]);
        let nouns: Vec<_> = blocks.iter().map(Block::noun).collect();
        assert_eq!(nouns, ["diagram", "formula", "code", "list", "text", "note"]);
        assert!(BoardCall::Close.blocks().is_empty() && BoardCall::Focus { step: 1 }.blocks().is_empty());
    }

    #[test]
    fn a_frame_block_is_refused_in_every_model_step_however_it_is_written() {
        let picture = "data:image/jpeg;base64,/9j/4AAQ";
        for arguments in [
            format!(r#"{{"action":"add","blocks":[{{"type":"frame","src":"{picture}"}}]}}"#),
            r#"{"action":"add","blocks":[{"type":"frame"}]}"#.to_owned(),
            r#"{"action":"add","blocks":[{"type":"frame","marks":[{"kind":"label","x":0.5,"y":0.5,"text":"a"}]}]}"#
                .to_owned(),
            r#"{"action":"open","title":"T","blocks":[{"type":"frame"}]}"#.to_owned(),
            r#"{"action":"add","blocks":[{"type":"text","text":"ok"},{"type":"frame"}]}"#.to_owned(),
            r#"{"action":"add","blocks":[{"type":"Frame"}]}"#.to_owned(),
        ] {
            let error = parse_call(&arguments).expect_err(&arguments);
            assert!(error.contains("unknown block type"), "{arguments}: {error}");
            assert!(!error.contains(picture), "the picture is not echoed back: {error}");
        }
    }

    #[test]
    fn a_frame_call_takes_only_a_title_and_marks() {
        for (arguments, reason) in [
            (r#"{"action":"frame","step":2}"#, "`step` does not belong in frame"),
            (r#"{"action":"frame","resume_video":true}"#, "does not belong in frame"),
            (r#"{"action":"frame","marks":null}"#, "must be a list"),
            (r#"{"action":"frame","marks":[{"kind":"star","x":0,"y":0}]}"#, "mark 1: unknown kind"),
            (r#"{"action":"frame","title":5}"#, "title"),
        ] {
            let error = parse_request(arguments).expect_err(arguments);
            assert!(error.contains(reason), "{arguments}: {error}");
        }
        let thirteen = vec![r#"{"kind":"label","x":0.5,"y":0.5,"text":"a"}"#; 13].join(",");
        let call = format!(r#"{{"action":"frame","marks":[{thirteen}]}}"#);
        assert!(parse_request(&call).is_err_and(|e| e.contains("at most 12 marks")));
    }
}
