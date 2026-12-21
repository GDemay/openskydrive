//! Lesson notes: the board and its lesson written out as Markdown, and the name of the folder
//! they are saved in.
//!
//! Everything here is pure; [`crate::save`] writes the files. A folder name is built from a
//! title a model or the planner wrote, so it is made safe here: no path separators, no
//! leading dot, nothing that is not printable, and a bounded length.

use crate::lesson::LessonRun;
use crate::tool::Block;

/// The name of the folder in the person's Documents folder that holds saved notes.
pub const NOTES_FOLDER: &str = "OpenSkyDrive Notes";
/// The most characters of the title kept in a folder name.
pub const MAX_NAME_CHARS: usize = 80;
/// The most bytes of the title kept in a folder name: file names on APFS hold 255 bytes, and
/// the date and a number for a repeat take some of them.
const MAX_NAME_BYTES: usize = 200;
/// The name used when a title has nothing safe left in it.
const FALLBACK_NAME: &str = "Lesson";
/// The deepest heading Markdown has.
const MAX_HEADING: usize = 6;

/// One board's notes: its lesson when it had one, what was drawn on it, and the closer looks
/// opened from it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotesBoard {
    /// The board's title.
    pub title: String,
    /// The lesson's outline.
    pub outline: Vec<String>,
    /// The steps, in order.
    pub steps: Vec<NotesStep>,
    /// Common mistakes.
    pub pitfalls: Vec<String>,
    /// Check questions, each with its short answer (empty when there is none).
    pub questions: Vec<(String, String)>,
    /// The closer looks opened from this board, in the order they were opened.
    pub children: Vec<NotesBoard>,
}

/// One step of a board.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotesStep {
    /// The line said for it, when it came from a lesson.
    pub say: Option<String>,
    /// What the board showed for it.
    pub blocks: Vec<Block>,
}

/// The notes of one board: the whole of its lesson when it has one (each step with its line,
/// those not drawn yet too), then any step drawn on it that is not one of the lesson's;
/// without a lesson, the steps drawn. `children` are the closer looks opened from it.
pub fn notes_of(
    run: Option<&LessonRun>,
    title: &str,
    drawn: &[Vec<Block>],
    children: Vec<NotesBoard>,
) -> NotesBoard {
    let plain = |blocks: &Vec<Block>| NotesStep { say: None, blocks: blocks.clone() };
    let Some(run) = run else {
        return NotesBoard {
            title: title.to_owned(),
            steps: drawn.iter().map(plain).collect(),
            children,
            ..NotesBoard::default()
        };
    };
    let lesson = run.lesson();
    let mut steps: Vec<NotesStep> = lesson
        .steps
        .iter()
        .map(|step| NotesStep { say: Some(step.say.clone()), blocks: step.blocks.clone() })
        .collect();
    steps.extend(
        drawn.iter().filter(|blocks| !lesson.steps.iter().any(|step| &step.blocks == *blocks)).map(plain),
    );
    NotesBoard {
        title: lesson.title.clone(),
        outline: lesson.outline.clone(),
        steps,
        pitfalls: lesson.pitfalls.clone(),
        questions: lesson
            .questions
            .iter()
            .enumerate()
            .map(|(index, question)| (question.clone(), lesson.answer(index).unwrap_or_default().to_owned()))
            .collect(),
        children,
    }
}

/// The board's notes as Markdown, dated `date`.
pub fn markdown(board: &NotesBoard, date: &str) -> String {
    let mut text = String::new();
    write_board(&mut text, board, 1, Some(date));
    // One line break at the end, however the last section ended.
    let mut text = text.trim_end().to_owned();
    text.push('\n');
    text
}

fn heading(level: usize, words: &str) -> String {
    format!("{} {}\n\n", "#".repeat(level.clamp(1, MAX_HEADING)), prose_line(words))
}

fn write_board(text: &mut String, board: &NotesBoard, level: usize, date: Option<&str>) {
    let title = if board.title.trim().is_empty() { FALLBACK_NAME } else { board.title.as_str() };
    if level == 1 {
        text.push_str(&heading(level, title));
    } else {
        text.push_str(&heading(level, &format!("Closer look: {title}")));
    }
    if let Some(date) = date {
        text.push_str(&format!("*Saved from OpenSkyDrive on {date}.*\n\n"));
    }
    if !board.outline.is_empty() {
        text.push_str(&heading(level + 1, "Outline"));
        for (index, item) in board.outline.iter().enumerate() {
            text.push_str(&format!("{}. {}\n", index + 1, prose_line(item)));
        }
        text.push('\n');
    }
    if !board.steps.is_empty() {
        text.push_str(&heading(level + 1, "Steps"));
        for (index, step) in board.steps.iter().enumerate() {
            text.push_str(&heading(level + 2, &format!("Step {}", index + 1)));
            if let Some(say) = step.say.as_deref().filter(|say| !say.trim().is_empty()) {
                text.push_str(&format!("{}\n\n", prose_line(say)));
            }
            for block in &step.blocks {
                text.push_str(&block_markdown(block));
                text.push('\n');
            }
        }
    }
    if !board.pitfalls.is_empty() {
        text.push_str(&heading(level + 1, "Common mistakes"));
        for pitfall in &board.pitfalls {
            text.push_str(&format!("- {}\n", prose_line(pitfall)));
        }
        text.push('\n');
    }
    if !board.questions.is_empty() {
        text.push_str(&heading(level + 1, "Check questions"));
        for (index, (question, answer)) in board.questions.iter().enumerate() {
            text.push_str(&format!("{}. {}\n", index + 1, prose_line(question)));
            if !answer.trim().is_empty() {
                text.push_str(&format!("   *Answer:* {}\n", prose_line(answer)));
            }
        }
        text.push('\n');
    }
    for child in &board.children {
        write_board(text, child, level + 1, None);
    }
}

/// One block as Markdown, ending with a line break.
pub fn block_markdown(block: &Block) -> String {
    match block {
        Block::Mermaid { code } => fenced("mermaid", code),
        Block::Math { tex } => format!("$$\n{}\n$$\n", math_body(tex)),
        Block::Code { lang, text } => fenced(lang.as_deref().unwrap_or(""), text),
        Block::Bullets { items } => {
            items.iter().map(|item| format!("- {}\n", defuse_fence(&prose_line(item)))).collect()
        }
        Block::Text { text } => format!("{}\n", defuse_fences(&inert_html(text.trim()))),
        Block::Note { text } => {
            let lines: Vec<String> = text
                .trim()
                .lines()
                .map(|line| format!("> {}", defuse_fence(&inert_html(line.trim_end()))))
                .collect();
            format!("> **Remember:**\n{}\n", lines.join("\n"))
        }
        Block::Frame { marks, .. } => {
            // The picture is in the PDF; the notes keep what was written on it.
            let labels: String = marks
                .iter()
                .filter_map(|mark| mark.text.as_deref())
                .map(|label| format!("- {}\n", defuse_fence(&prose_line(label))))
                .collect();
            format!("*The paused frame, marked on the board (see the PDF).*\n{labels}")
        }
    }
}

/// Math written between `$$` lines. A `$$` inside would end the block early and let what
/// follows out as ordinary Markdown, so each pair is split with a space (`$ $`, which TeX
/// reads the same way).
fn math_body(tex: &str) -> String {
    let mut body = tex.trim().to_owned();
    while body.contains("$$") {
        body = body.replace("$$", "$ $");
    }
    body
}

/// `line` with a leading code fence mark (three or more backticks or tildes) escaped, so
/// model-written text cannot open a fence that swallows the rest of the notes.
fn defuse_fence(line: &str) -> String {
    let body = line.trim_start();
    let indent = &line[..line.len() - body.len()];
    if body.starts_with("```") || body.starts_with("~~~") {
        format!("{indent}\\{body}")
    } else {
        line.to_owned()
    }
}

/// [`defuse_fence`] on every line of `text`.
fn defuse_fences(text: &str) -> String {
    text.lines().map(defuse_fence).collect::<Vec<_>>().join("\n")
}

/// `body` in a code fence tagged `lang`. The fence is longer than any run of backticks in the
/// body, so the body cannot end it early.
fn fenced(lang: &str, body: &str) -> String {
    let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    // A tag is a word; anything else is left off rather than written after the fence.
    let lang = if lang.chars().all(|c| c.is_ascii_alphanumeric() || "+#._-".contains(c)) { lang } else { "" };
    format!("{fence}{lang}\n{}\n{fence}\n", body.trim_end())
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` with `<` and `>` written as entities. Most Markdown viewers pass raw HTML through,
/// and this text was written by a model from what was on the screen, so a tag in it is shown
/// as written rather than run or rendered. Code, diagrams and math are fenced and left as is.
fn inert_html(text: &str) -> String {
    text.replace('<', "&lt;").replace('>', "&gt;")
}

/// Model-written prose on one line, with any HTML in it made inert.
fn prose_line(text: &str) -> String {
    inert_html(&one_line(text))
}

/// `title` made safe as one folder name: printable characters only, on one line, no path
/// separators or colons (Finder shows a colon as a slash), no leading dots or spaces, at most
/// [`MAX_NAME_CHARS`] characters and [`MAX_NAME_BYTES`] bytes. Letters of every script are
/// kept. A title with nothing left gives "Lesson".
pub fn safe_title(title: &str) -> String {
    let replaced: String = title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' => '-',
            c if c.is_control() || is_invisible(c) => ' ',
            c => c,
        })
        .collect();
    let folded = one_line(&replaced);
    let trimmed = folded.trim_start_matches(['.', ' ', '-']);
    let mut name = String::new();
    for (count, c) in trimmed.chars().enumerate() {
        if count >= MAX_NAME_CHARS || name.len() + c.len_utf8() > MAX_NAME_BYTES {
            break;
        }
        name.push(c);
    }
    // A name ending in a dot or a space is awkward in Finder and in shells.
    let name = name.trim_end_matches(['.', ' ']).to_owned();
    if name.is_empty() { FALLBACK_NAME.to_owned() } else { name }
}

/// Characters that show nothing but change how text reads: direction overrides and marks,
/// zero-width characters, the byte order mark. A folder name with them could look like
/// another.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// The folder name for notes on `title` saved on `date`: `2026-12-21 How TCP works`.
pub fn folder_name(date: &str, title: &str) -> String {
    format!("{date} {}", safe_title(title))
}

/// The `attempt`th name to try for `base`: `base` itself first, then `base 2`, `base 3`...
pub fn numbered(base: &str, attempt: usize) -> String {
    if attempt <= 1 { base.to_owned() } else { format!("{base} {attempt}") }
}

/// True when `name` is a single, ordinary folder name: not empty, not `.` or `..`, no path
/// separator, no leading dot, nothing unprintable. Checked again just before a folder is made.
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.chars().any(|c| c.is_control() || is_invisible(c))
        && name.len() <= 255
}

/// The calendar date `YYYY-MM-DD` of `unix_seconds`, with the local clock `offset_seconds`
/// ahead of UTC.
pub fn date_text(unix_seconds: i64, offset_seconds: i64) -> String {
    let local = unix_seconds.saturating_add(offset_seconds);
    let days = local.div_euclid(86_400);
    let (year, month, day) = civil_date(days);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The year, month and day of the day `days` after 1970-01-01, in the proleptic Gregorian
/// calendar: counted in 400-year cycles of 146 097 days, with each year starting on 1 March
/// so the leap day falls at its end.
fn civil_date(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let cycle = shifted.div_euclid(146_097);
    let day_of_cycle = shifted.rem_euclid(146_097);
    let year_of_cycle =
        (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524 - day_of_cycle / 146_096) / 365;
    let day_of_year = day_of_cycle - (365 * year_of_cycle + year_of_cycle / 4 - year_of_cycle / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_cycle + cycle * 400 + i64::from(month <= 2);
    // Both are small and positive by construction.
    (year, month as u32, day as u32)
}

/// How many pages a PDF has, counted from its page objects (`/Type /Page`, not `/Pages`).
pub fn pdf_page_count(pdf: &[u8]) -> usize {
    let mut count = 0;
    let mut index = 0;
    while index + 5 <= pdf.len() {
        if &pdf[index..index + 5] == b"/Type" {
            let mut after = index + 5;
            while after < pdf.len() && matches!(pdf[after], b' ' | b'\n' | b'\r' | b'\t') {
                after += 1;
            }
            let is_page = pdf[after..].starts_with(b"/Page")
                && !pdf.get(after + 5).is_some_and(|next| next.is_ascii_alphanumeric());
            if is_page {
                count += 1;
            }
            index = after;
        } else {
            index += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lesson() -> NotesBoard {
        NotesBoard {
            title: "How useEffect runs".to_owned(),
            outline: vec!["Render".to_owned(), "Commit".to_owned()],
            steps: vec![
                NotesStep {
                    say: Some("First React renders.".to_owned()),
                    blocks: vec![Block::Mermaid {
                        code: "flowchart LR\n  A[\"Render\"] --> B[\"Effect runs\"]".to_owned(),
                    }],
                },
                NotesStep {
                    say: None,
                    blocks: vec![
                        Block::Math { tex: "t = t_0 + 1".to_owned() },
                        Block::Code {
                            lang: Some("js".to_owned()),
                            text: "useEffect(() => {\n  run();\n});".to_owned(),
                        },
                        Block::Bullets { items: vec!["one".to_owned(), "two".to_owned()] },
                        Block::Text { text: "Plain words.".to_owned() },
                        Block::Note { text: "Effects run after paint.".to_owned() },
                    ],
                },
            ],
            pitfalls: vec!["Missing dependencies.".to_owned()],
            questions: vec![
                ("When does an effect run?".to_owned(), "After the commit.".to_owned()),
                ("Why clean up?".to_owned(), String::new()),
            ],
            children: vec![],
        }
    }

    #[test]
    fn a_lesson_is_written_with_every_kind_of_block() {
        let text = markdown(&lesson(), "2026-12-21");
        assert!(
            text.starts_with("# How useEffect runs\n\n*Saved from OpenSkyDrive on 2026-12-21.*\n\n"),
            "{text}"
        );
        for part in [
            "## Outline\n\n1. Render\n2. Commit\n",
            "### Step 1\n\nFirst React renders.\n\n```mermaid\nflowchart LR\n  A[\"Render\"] --> B[\"Effect runs\"]\n```\n",
            "### Step 2\n\n$$\nt = t_0 + 1\n$$\n",
            "```js\nuseEffect(() => {\n  run();\n});\n```\n",
            "- one\n- two\n",
            "Plain words.\n",
            "> **Remember:**\n> Effects run after paint.\n",
            "## Common mistakes\n\n- Missing dependencies.\n",
            "## Check questions\n\n1. When does an effect run?\n   *Answer:* After the commit.\n2. Why clean up?\n",
        ] {
            assert!(text.contains(part), "missing {part:?} in\n{text}");
        }
        assert!(text.ends_with('\n') && !text.ends_with("\n\n"));
    }

    #[test]
    fn closer_looks_are_nested_one_heading_level_down() {
        let mut child = NotesBoard { title: "Effect runs".to_owned(), ..lesson() };
        child.children = vec![NotesBoard { title: "Cleanup".to_owned(), ..NotesBoard::default() }];
        let root = NotesBoard { children: vec![child], ..lesson() };
        let text = markdown(&root, "2026-12-21");
        assert!(text.contains("\n## Closer look: Effect runs\n\n### Outline\n"), "{text}");
        assert!(text.contains("\n#### Step 1\n"), "{text}");
        assert!(text.contains("\n### Closer look: Cleanup\n"), "{text}");
        assert_eq!(text.matches("*Saved from").count(), 1, "only the top board is dated");
        // Headings stop at level 6, however deep the looks go.
        let mut deep = NotesBoard { title: "L".to_owned(), ..lesson() };
        for _ in 0..8 {
            deep = NotesBoard {
                title: "L".to_owned(),
                steps: lesson().steps,
                children: vec![deep],
                ..NotesBoard::default()
            };
        }
        assert!(!markdown(&deep, "d").contains("#######"));
    }

    #[test]
    fn notes_take_the_whole_lesson_and_the_steps_drawn_beside_it() {
        use crate::lesson::{Lesson, Step};
        let one = vec![Block::Text { text: "one".to_owned() }];
        let two = vec![Block::Text { text: "two".to_owned() }];
        let extra = vec![Block::Note { text: "the model's own".to_owned() }];
        let lesson = Lesson {
            title: "Planned".to_owned(),
            outline: vec!["o".to_owned()],
            steps: vec![
                Step { say: "Say one.".to_owned(), blocks: one.clone() },
                Step { say: "Say two.".to_owned(), blocks: two.clone() },
            ],
            pitfalls: vec!["p".to_owned()],
            questions: vec!["q1".to_owned(), "q2".to_owned()],
            answers: vec!["a1".to_owned()],
        };
        let run = LessonRun::started(lesson, false);
        // Step 1 and a step of the model's own are on the board; step 2 is still to come.
        let notes = notes_of(Some(&run), "Board title", &[one.clone(), extra.clone()], vec![]);
        assert_eq!(notes.title, "Planned");
        let says: Vec<Option<&str>> = notes.steps.iter().map(|step| step.say.as_deref()).collect();
        assert_eq!(says, [Some("Say one."), Some("Say two."), None]);
        assert_eq!(notes.steps[2].blocks, extra);
        assert_eq!(notes.questions, [("q1".to_owned(), "a1".to_owned()), ("q2".to_owned(), String::new())]);
        // Without a lesson, the board as drawn.
        let child = NotesBoard { title: "child".to_owned(), ..NotesBoard::default() };
        let plain = notes_of(None, "Board title", std::slice::from_ref(&two), vec![child.clone()]);
        assert_eq!(plain.title, "Board title");
        assert_eq!(plain.steps, [NotesStep { say: None, blocks: two }]);
        assert_eq!(plain.children, [child]);
    }

    #[test]
    fn a_fence_is_longer_than_any_backticks_in_the_code() {
        let block = Block::Code { lang: None, text: "a ``` b\n````".to_owned() };
        assert_eq!(block_markdown(&block), "`````\na ``` b\n````\n`````\n");
        let odd = Block::Code { lang: Some("c\nx".to_owned()), text: "x".to_owned() };
        assert_eq!(block_markdown(&odd), "```\nx\n```\n", "a tag that is not a word is left off");
        let diagram = Block::Mermaid { code: "flowchart\n A[\"```\"]".to_owned() };
        assert!(block_markdown(&diagram).starts_with("````mermaid\n"));
    }

    #[test]
    fn headings_and_list_items_stay_on_one_line() {
        let board = NotesBoard {
            title: "Two\nlines".to_owned(),
            outline: vec!["a\n# not a heading".to_owned()],
            ..NotesBoard::default()
        };
        let text = markdown(&board, "d");
        assert!(text.starts_with("# Two lines\n"));
        assert!(text.contains("1. a # not a heading\n"));
        assert_eq!(markdown(&NotesBoard::default(), "d"), "# Lesson\n\n*Saved from OpenSkyDrive on d.*\n");
    }

    #[test]
    fn titles_become_safe_folder_names() {
        assert_eq!(safe_title("How TCP works"), "How TCP works");
        assert_eq!(safe_title("a/b\\c:d"), "a-b-c-d");
        assert_eq!(safe_title("../../etc/passwd"), "etc-passwd");
        assert_eq!(safe_title("..."), "Lesson");
        assert_eq!(safe_title(".hidden"), "hidden");
        assert_eq!(safe_title("  spaced   out  "), "spaced out");
        assert_eq!(safe_title("tab\there\nand\0nul"), "tab here and nul");
        assert_eq!(safe_title("ends with dots..."), "ends with dots");
        assert_eq!(safe_title("\u{202e}gpj.exe"), "gpj.exe", "direction overrides are dropped");
        assert_eq!(safe_title("zero\u{200b}width"), "zero width");
        assert_eq!(safe_title(""), "Lesson");
        assert_eq!(safe_title("/"), "Lesson");
    }

    #[test]
    fn unicode_is_kept_and_the_length_is_capped() {
        assert_eq!(safe_title("Équations de Maxwell — 電磁気"), "Équations de Maxwell — 電磁気");
        assert_eq!(safe_title(&"é".repeat(200)).chars().count(), MAX_NAME_CHARS);
        let emoji = safe_title(&"😀".repeat(100));
        assert!(emoji.len() <= MAX_NAME_BYTES && emoji.chars().all(|c| c == '😀'), "{}", emoji.len());
        assert_eq!(emoji.chars().count(), MAX_NAME_BYTES / 4);
        assert!(safe_title(&format!("{} .", "a".repeat(79))).len() <= 79);
    }

    #[test]
    fn every_safe_title_is_a_plain_name() {
        for title in ["a/b", "..", ".", "\u{0}", "x:y", "\u{feff}.env", "  ..  /x", "名前", "a\u{2028}b"] {
            let name = folder_name("2026-12-21", title);
            assert!(is_plain_name(&name), "{title:?} gave {name:?}");
            assert!(is_plain_name(&safe_title(title)), "{title:?}");
        }
        for bad in ["", ".", "..", ".x", "a/b", "a\\b", "a:b", "a\0b", "a\nb", "a\u{202e}b"] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
        assert!(!is_plain_name(&"a".repeat(256)));
    }

    #[test]
    fn repeats_get_a_number() {
        assert_eq!(folder_name("2026-12-21", "TCP"), "2026-12-21 TCP");
        assert_eq!(numbered("2026-12-21 TCP", 1), "2026-12-21 TCP");
        assert_eq!(numbered("2026-12-21 TCP", 2), "2026-12-21 TCP 2");
        assert_eq!(numbered("2026-12-21 TCP", 3), "2026-12-21 TCP 3");
        assert_eq!(numbered("x", 0), "x");
    }

    #[test]
    fn dates_follow_the_calendar_and_the_local_offset() {
        assert_eq!(date_text(0, 0), "1970-01-01");
        assert_eq!(date_text(951_782_400, 0), "2000-02-29", "a leap day in a year divisible by 400");
        assert_eq!(date_text(1_798_243_200, 0), "2026-12-26");
        assert_eq!(date_text(1_798_243_199, 0), "2026-12-25");
        // An hour ahead of UTC, the last second of a UTC day is already the next day.
        assert_eq!(date_text(1_798_243_199, 3_600), "2026-12-26");
        assert_eq!(date_text(1_798_243_200, -3_600), "2026-12-25");
        assert_eq!(date_text(4_107_542_400, 0), "2100-03-01", "2100 has no leap day");
        assert_eq!(date_text(-86_400, 0), "1969-12-31");
        let _ = date_text(i64::MAX, i64::MAX);
    }

    #[test]
    fn pdf_pages_are_counted_and_the_page_tree_is_not() {
        let pdf = b"%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>\n3 0 obj << /Type /Page /Parent 2 0 R >>\n4 0 obj <</Type/Page/Parent 2 0 R>>";
        assert_eq!(pdf_page_count(pdf), 2);
        assert_eq!(pdf_page_count(b""), 0);
        assert_eq!(pdf_page_count(b"/Type"), 0);
        assert_eq!(pdf_page_count(b"/Type /PageLabel"), 0);
        assert_eq!(pdf_page_count(b"/Type\n/Page"), 1);
    }
}

#[cfg(test)]
mod fence_tests {
    use super::*;

    /// Reads `text` the way CommonMark fences work: an opener of 3 or more backticks or
    /// tildes closes at a line of the same character, at least as long, with nothing after
    /// it. Gives the lines left outside every fence, or `None` when a fence never closes.
    fn outside_fences(text: &str) -> Option<Vec<String>> {
        let mut open: Option<(char, usize)> = None;
        let mut outside = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim_start_matches(' ');
            let indent = line.len() - trimmed.len();
            let run_char = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
            let run = run_char.map_or(0, |c| trimmed.chars().take_while(|x| *x == c).count());
            match (open, run_char) {
                (Some((c, length)), Some(found))
                    if indent < 4 && found == c && run >= length && trimmed[run..].trim().is_empty() =>
                {
                    open = None;
                }
                (Some(_), _) => {}
                (None, Some(c)) if indent < 4 && run >= 3 && !(c == '`' && trimmed[run..].contains('`')) => {
                    open = Some((c, run));
                }
                (None, _) => outside.push(line.to_owned()),
            }
        }
        open.is_none().then_some(outside)
    }

    fn code(text: &str) -> Block {
        Block::Code { lang: None, text: text.to_owned() }
    }

    #[test]
    fn code_with_fences_inside_stays_in_one_fence() {
        let bodies = [
            "```",
            "~~~",
            "```\nescape\n```\n# heading",
            "~~~\nescape\n~~~",
            "````\n```\n````",
            "``````````",
            "  ```",
            "```js\nx\n```  ",
            "a`b``c",
            "",
            "\n\n",
            "```\n",
        ];
        for body in bodies {
            for block in [
                code(body),
                Block::Mermaid { code: body.to_owned() },
                Block::Code { lang: Some("rust".to_owned()), text: body.to_owned() },
            ] {
                let text = format!("before\n\n{}\nafter\n", block_markdown(&block));
                let outside =
                    outside_fences(&text).unwrap_or_else(|| panic!("never closed for {body:?}:\n{text}"));
                let words: Vec<&str> = outside.iter().map(String::as_str).filter(|l| !l.is_empty()).collect();
                assert_eq!(words, ["before", "after"], "{body:?} broke out:\n{text}");
            }
        }
    }

    #[test]
    fn a_tilde_run_in_code_cannot_matter_because_the_fence_is_backticks() {
        let text = block_markdown(&code("~~~~~~\nx\n~~~~~~"));
        assert!(text.starts_with("```\n") && text.ends_with("\n```\n"), "{text}");
    }

    #[test]
    fn the_language_tag_cannot_carry_a_backtick_or_a_line_break() {
        for lang in ["js`x", "js x", "a\nb", "``", "~~~", "<script>", "", "c++", "objective-c", "f#"] {
            let block = Block::Code { lang: Some(lang.to_owned()), text: "x".to_owned() };
            let text = block_markdown(&block);
            let first = text.lines().next().expect("a line");
            assert_eq!(text.lines().count(), 3, "{lang:?}:\n{text}");
            assert!(!first.trim_start_matches('`').contains(['`', ' ', '~', '<']), "{lang:?}: {first:?}");
        }
    }

    #[test]
    fn math_with_double_dollars_cannot_end_its_block_early() {
        for tex in ["a $$ b", "$$", "x\n$$\n# Injected", "$$$$", "a $$$ b", "$"] {
            let text = block_markdown(&Block::Math { tex: tex.to_owned() });
            let dollar_lines = text.lines().filter(|line| line.trim() == "$$").count();
            assert_eq!(dollar_lines, 2, "{tex:?} closed the math early:\n{text}");
            let inner = text.trim_start_matches("$$\n").trim_end_matches("$$\n");
            assert!(!inner.contains("$$"), "{tex:?}:\n{text}");
        }
        assert_eq!(block_markdown(&Block::Math { tex: "  x  ".to_owned() }), "$$\nx\n$$\n");
        assert_eq!(block_markdown(&Block::Math { tex: "\\text{$x$}".to_owned() }), "$$\n\\text{$x$}\n$$\n");
    }

    #[test]
    fn text_and_list_items_cannot_open_a_fence_that_swallows_the_rest() {
        let blocks = [
            Block::Text { text: "intro\n```js\nmore".to_owned() },
            Block::Text { text: "~~~".to_owned() },
            Block::Bullets { items: vec!["```".to_owned(), "~~~ x".to_owned()] },
            Block::Bullets { items: vec!["a\n```\nb".to_owned()] },
            Block::Note { text: "```\nx".to_owned() },
        ];
        for block in blocks {
            let board = NotesBoard {
                title: "T".to_owned(),
                steps: vec![NotesStep { say: None, blocks: vec![block.clone()] }],
                pitfalls: vec!["after".to_owned()],
                ..NotesBoard::default()
            };
            let markdown = markdown(&board, "d");
            assert!(
                outside_fences(&markdown).is_some(),
                "{block:?} opened a fence that never closes:\n{markdown}"
            );
            let outside = outside_fences(&markdown).unwrap_or_default();
            assert!(outside.iter().any(|line| line == "- after"), "{block:?} hid what follows:\n{markdown}");
        }
    }

    #[test]
    fn special_characters_in_titles_bullets_and_questions_stay_on_their_line() {
        let board = NotesBoard {
            title: "# Title *with* [markup](x) <b>\n## second".to_owned(),
            outline: vec!["1. fake\n- list".to_owned(), "| a | b |".to_owned()],
            steps: vec![NotesStep {
                say: Some("line one\n\n# not a heading\n---".to_owned()),
                blocks: vec![Block::Bullets { items: vec!["- nested\n- more".to_owned(), "".to_owned()] }],
            }],
            pitfalls: vec!["\n\n".to_owned()],
            questions: vec![("Q\n# H".to_owned(), "A\n# H".to_owned())],
            children: vec![NotesBoard { title: "\n".to_owned(), ..NotesBoard::default() }],
        };
        let text = markdown(&board, "2026-12-21");
        let headings: Vec<&str> = text.lines().filter(|line| line.starts_with('#')).collect();
        assert_eq!(headings.iter().filter(|line| line.starts_with("# ")).count(), 1, "{text}");
        for line in &headings {
            assert!(
                line.starts_with("# #") || !line.contains("second") && !line.contains("not a heading"),
                "{line:?}"
            );
        }
        assert!(text.contains("## Closer look: Lesson") || text.contains("## Closer look: "), "{text}");
        assert!(text.ends_with('\n') && !text.ends_with("\n\n"));
        assert_eq!(outside_fences(&text).map(|_| ()), Some(()));
    }

    #[test]
    fn a_closer_look_nested_in_a_closer_look_keeps_its_order_and_fences() {
        let leaf = |title: &str, body: &str| NotesBoard {
            title: title.to_owned(),
            steps: vec![NotesStep { say: None, blocks: vec![code(body)] }],
            ..NotesBoard::default()
        };
        let middle = NotesBoard { children: vec![leaf("Deep", "```\n```")], ..leaf("Middle", "~~~") };
        let root = NotesBoard { children: vec![middle, leaf("Second", "x")], ..leaf("Root", "```") };
        let text = markdown(&root, "d");
        let positions: Vec<usize> =
            ["# Root", "## Closer look: Middle", "### Closer look: Deep", "## Closer look: Second"]
                .iter()
                .map(|heading| text.find(heading).unwrap_or_else(|| panic!("{heading} missing:\n{text}")))
                .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{positions:?}\n{text}");
        let outside = outside_fences(&text).expect("every fence closed");
        assert!(outside.iter().any(|line| line == "### Closer look: Deep"), "{text}");
    }

    #[test]
    fn html_in_model_text_is_written_inert_but_code_is_kept_as_is() {
        let tag = "<img src=x onerror=alert(1)>";
        let board = NotesBoard {
            title: format!("T {tag}"),
            outline: vec![format!("o {tag}")],
            steps: vec![NotesStep {
                say: Some(format!("s {tag}")),
                blocks: vec![
                    Block::Text { text: format!("t {tag}\n<script>x</script>") },
                    Block::Note { text: format!("n {tag}") },
                    Block::Bullets { items: vec![format!("b {tag}")] },
                    Block::Code { lang: Some("html".to_owned()), text: "<div>a > b</div>".to_owned() },
                    Block::Mermaid { code: "flowchart LR\n A --> B".to_owned() },
                    Block::Math { tex: "a < b > c".to_owned() },
                ],
            }],
            pitfalls: vec![format!("p {tag}")],
            questions: vec![(format!("q {tag}"), format!("a {tag}"))],
            children: vec![NotesBoard { title: format!("c {tag}"), ..NotesBoard::default() }],
        };
        let text = markdown(&board, "d");
        let inert = "&lt;img src=x onerror=alert(1)&gt;";
        for prefix in
            ["# T ", "1. o ", "s ", "t ", "> n ", "- b ", "- p ", "1. q ", "*Answer:* a ", "Closer look: c "]
        {
            assert!(text.contains(&format!("{prefix}{inert}")), "{prefix:?} not escaped:\n{text}");
        }
        assert!(text.contains("&lt;script&gt;x&lt;/script&gt;"), "{text}");
        let outside = outside_fences(&text).expect("every fence closed");
        // Math is not a fence to this reader, so its one line is left out of the check.
        assert!(
            outside.iter().all(|line| !line.contains('<') || line == "a < b > c"),
            "a raw tag outside a fence:\n{text}"
        );
        // Inside fences and math, the text is the code itself.
        assert!(text.contains("```html\n<div>a > b</div>\n```\n"), "{text}");
        assert!(text.contains(" A --> B\n"), "{text}");
        assert!(text.contains("$$\na < b > c\n$$\n"), "{text}");
        // The blockquote marks are the notes' own.
        assert!(text.contains("> **Remember:**\n"), "{text}");
    }

    #[test]
    fn an_empty_note_and_blank_text_do_not_break_the_page() {
        for block in [
            Block::Note { text: String::new() },
            Block::Text { text: "   ".to_owned() },
            Block::Bullets { items: vec![] },
            Block::Math { tex: String::new() },
        ] {
            let text = block_markdown(&block);
            assert!(text.is_empty() || text.ends_with('\n'), "{block:?}: {text:?}");
        }
    }

    #[test]
    fn titles_with_right_to_left_and_invisible_marks_are_safe_folder_names() {
        let name = safe_title("שלום\u{200f} עולם \u{202b}x\u{202c} \u{2066}y\u{2069}");
        assert!(
            is_plain_name(&name) && name.contains("שלום") && !name.contains(['\u{200f}', '\u{202b}']),
            "{name:?}"
        );
        assert_eq!(safe_title("\u{200b}\u{200d}\u{feff}"), "Lesson");
        assert_eq!(safe_title("trailing . . ."), "trailing");
        assert_eq!(safe_title(". . ."), "Lesson");
        assert_eq!(safe_title("   \t\n"), "Lesson");
        assert_eq!(safe_title("CON"), "CON", "macOS has no reserved device names");
        assert_eq!(safe_title("..\u{200b}/x"), "x");
        // A cut that lands before a dot or space gives a name that does not end in one.
        let cut = safe_title(&format!("{}. . . tail", "a".repeat(MAX_NAME_CHARS - 1)));
        assert!(!cut.ends_with(['.', ' ']) && cut.chars().count() <= MAX_NAME_CHARS, "{cut:?}");
    }
}
