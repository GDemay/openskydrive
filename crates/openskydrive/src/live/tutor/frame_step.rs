//! `board` `frame`: the paused frame (or, with no lesson on the board, the video or window in
//! front) shown large as a step, with the model's chalk marks on it; a `frame` with marks
//! right after another draws onto the same frame.
//!
//! The picture is always this app's own capture. The text on it is read here, and its lines
//! go back to the model with their boxes, so it can point at a word by where it is.

use super::{PAGE_READ_BUDGET, PausedFrame, ReaderClaim, ReaderJob, player_frame_on, read_page_for_lesson};
use crate::batch;
use crate::live::{BOARD_WAIT, IS_SHUTTING_DOWN, Worker, protected_frontmost_app};
use crate::session_log;
use osd_board::frame::{self, FramePicture, Mark};
use osd_board::page::BlockOutcome;
use osd_board::state::BoardContents;
use osd_board::{Block, BoardCall, BoardHandle, Outcome};
use osd_capture::TextLine;
use osd_capture::macos::ScreenCapturer;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The board's title when a `frame` opens it.
const DEFAULT_TITLE: &str = "On the screen";
/// How long the text on a freshly captured frame is waited for.
const FRESH_TEXT_WAIT: Duration = Duration::from_millis(1500);

/// The lines' texts and boxes, as [`frame::text_spots`] takes them.
pub(super) fn spot_lines(lines: &[TextLine]) -> Vec<(String, [f64; 4])> {
    lines
        .iter()
        .filter_map(|line| {
            let found = line.top_left_box()?;
            Some((line.text.clone(), [found.x, found.y, found.width, found.height]))
        })
        .collect()
}

/// The result when the board did not say what it holds in time. Nothing is sent: opening a
/// new board then could wipe a lesson that is still up.
const BOARD_BUSY: &str =
    "Not done: the board did not answer in time; the lesson is unchanged. Try `frame` again in a moment.";

/// True when the board's last step shows a frame.
fn ends_with_frame(steps: &[Vec<Block>]) -> bool {
    steps.last().is_some_and(|step| step.iter().any(|block| matches!(block, Block::Frame { .. })))
}

/// What a `frame` call does, given what the board holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FramePlan {
    /// The board did not answer: nothing is done.
    Busy,
    /// The marks go onto the frame the board shows last.
    MarkShownFrame,
    /// A frame step is added to the open board.
    AddStep,
    /// A new board is opened with the frame.
    OpenBoard,
}

/// Decides what a `frame` call does from the board's `contents` (`None` when it did not
/// answer in time) and whether it carries marks.
fn plan_frame(contents: Option<&BoardContents>, has_marks: bool) -> FramePlan {
    let Some(contents) = contents else { return FramePlan::Busy };
    if !contents.is_open {
        return FramePlan::OpenBoard;
    }
    if has_marks && ends_with_frame(&contents.steps) { FramePlan::MarkShownFrame } else { FramePlan::AddStep }
}

/// True when the board put the frame up: the page answered that it did, and no block of the
/// step was refused. A stop, no answer in time or a page that could not show it is false.
fn is_frame_shown(outcome: &Outcome) -> bool {
    outcome.reply.as_ref().is_some_and(|reply| {
        reply.is_ok && !reply.blocks.iter().any(|block| matches!(block, BlockOutcome::Failed(_)))
    })
}

/// The result for the model: with the directions for marking the frame and the text on it
/// only when the frame is up; otherwise what came of the call, alone.
fn frame_call_result(outcome: &Outcome, spots: &[frame::TextSpot]) -> String {
    if is_frame_shown(outcome) { frame::frame_result(&outcome.text, spots) } else { outcome.text.clone() }
}

/// The picture and lines kept from the lesson's frame, when the board shows that lesson.
fn kept_frame(plan: FramePlan, paused: Option<&PausedFrame>) -> Option<(Vec<u8>, Option<Vec<TextLine>>)> {
    if plan != FramePlan::AddStep {
        return None;
    }
    paused.map(|kept| (kept.jpeg.clone(), kept.lines.clone()))
}

impl Worker {
    /// Carries out a `board` `frame` call and returns the result for the model.
    pub(in crate::live) fn show_frame(
        &self,
        board: &BoardHandle,
        title: Option<String>,
        marks: Vec<Mark>,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
    ) -> String {
        let started = Instant::now();
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let plan = plan_frame(board.contents(BOARD_WAIT).as_ref(), !marks.is_empty());
        match plan {
            FramePlan::Busy => {
                session_log::record("board", "frame not shown: the board did not answer in time");
                return BOARD_BUSY.to_owned();
            }
            FramePlan::MarkShownFrame => {
                let count = marks.len();
                let outcome = board.call_unless_stopped(BoardCall::Mark { marks }, since, BOARD_WAIT);
                session_log::record(
                    "board",
                    &format!(
                        "frame marks ({count}) in {} ms: {}",
                        started.elapsed().as_millis(),
                        outcome.text
                    ),
                );
                return outcome.text;
            }
            FramePlan::AddStep | FramePlan::OpenBoard => {}
        }
        // The lesson's frame while its board is up; otherwise what is in front now.
        let kept = kept_frame(plan, self.paused_frame.borrow().as_ref());
        let is_fresh = kept.is_none();
        let Some((jpeg, lines)) =
            kept.or_else(|| self.capture_front_frame(capturer).map(|jpeg| (jpeg, None)))
        else {
            return "Not done: no frame could be captured (nothing readable in front, or a protected app). \
                    Describe it in words instead."
                .to_owned();
        };
        let Some(picture) = FramePicture::from_jpeg(&jpeg) else {
            return "Not done: the frame could not be put on the board.".to_owned();
        };
        let lines = match lines {
            Some(lines) => lines,
            None => {
                let read = read_lines_now(&jpeg);
                // The lesson's frame keeps a read that worked, so the next `frame` need not wait.
                if !is_fresh
                    && let Some(read) = &read
                    && let Some(kept) = self.paused_frame.borrow_mut().as_mut()
                    && kept.jpeg == jpeg
                {
                    kept.lines = Some(read.clone());
                }
                read.unwrap_or_default()
            }
        };
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let blocks = vec![Block::Frame { picture, marks }];
        let is_open = plan == FramePlan::AddStep;
        let call = if is_open {
            BoardCall::Add { blocks }
        } else {
            BoardCall::Open { title: title.unwrap_or_else(|| DEFAULT_TITLE.to_owned()), blocks }
        };
        let lesson_note = if is_open { self.own_step_note() } else { None };
        let outcome = board.call_unless_stopped(call, since, BOARD_WAIT);
        // A board the model opens itself is not the planned lesson; one that did not open
        // leaves the lesson as it was.
        if !is_open && is_frame_shown(&outcome) {
            self.forget_lesson();
        }
        let spots = frame::text_spots(spot_lines(&lines));
        session_log::record(
            "board",
            &format!(
                "frame ({}, {} text lines) in {} ms{}: {}",
                if is_fresh { "fresh capture" } else { "paused frame" },
                spots.len(),
                started.elapsed().as_millis(),
                outcome
                    .reply
                    .as_ref()
                    .and_then(|reply| reply.first_stroke_ms)
                    .map(|ms| format!(", first stroke {ms:.0} ms"))
                    .unwrap_or_default(),
                outcome.text
            ),
        );
        let result = frame_call_result(&outcome, &spots);
        match lesson_note {
            Some(note) => osd_board::lesson::add_directions(&result, note),
            None => result,
        }
    }

    /// The video player in front, or the front window, captured now; `None` while asleep, in
    /// a protected app, or when nothing can be read or captured.
    fn capture_front_frame(&self, capturer: &mut Option<ScreenCapturer>) -> Option<Vec<u8>> {
        if self.shared.is_asleep.load(Ordering::SeqCst) || protected_frontmost_app().is_some() {
            return None;
        }
        let page = read_page_for_lesson(PAGE_READ_BUDGET);
        let area = player_frame_on(&page).or(page.window_frame)?;
        self.capture_area(area, capturer)
    }
}

/// Reads the text on `jpeg` now, unless the reader is busy; waits up to [`FRESH_TEXT_WAIT`].
fn read_lines_now(jpeg: &[u8]) -> Option<Vec<TextLine>> {
    let claim = ReaderClaim::take(ReaderJob::Reading).ok()?;
    let level = osd_capture::quick_text_level(osd_capture::macos::is_accurate_text_ready());
    let (sender, result) = mpsc::channel();
    let jpeg = jpeg.to_vec();
    let spawned = std::thread::Builder::new().name("frame-marks-text".to_owned()).spawn(move || {
        let _claim = claim;
        // The receiver is gone when the frame went up without its text.
        let _ = sender.send(osd_capture::macos::recognize_text_lines_at(&jpeg, level));
    });
    if let Err(error) = spawned {
        tracing::warn!(%error, "the frame's text could not be read");
        return None;
    }
    match result.recv_timeout(FRESH_TEXT_WAIT) {
        Ok(Ok(lines)) => Some(lines),
        Ok(Err(error)) => {
            tracing::warn!(%error, "the frame's text could not be read");
            None
        }
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osd_board::page::PageReply;

    fn line(text: &str, top: f64) -> TextLine {
        TextLine { top, left: 0.25, width: 0.5, height: 0.1, text: text.to_owned() }
    }

    #[test]
    fn lines_become_top_left_boxes_and_broken_ones_are_dropped() {
        let lines = [line("784", 0.9), line("bad", f64::NAN)];
        let spots = spot_lines(&lines);
        assert_eq!(spots.len(), 1);
        assert_eq!(spots[0].0, "784");
        let [x, y, width, height] = spots[0].1;
        assert!((x - 0.25).abs() < 1e-9 && (y - 0.1).abs() < 1e-9);
        assert!((width - 0.5).abs() < 1e-9 && (height - 0.1).abs() < 1e-9);
    }

    #[test]
    fn only_a_last_step_with_a_frame_takes_more_marks() {
        let picture = FramePicture::from_jpeg(&[0xff, 0xd8, 0xff]).expect("a picture");
        let frame_step = vec![Block::Frame { picture, marks: vec![] }];
        let text_step = vec![Block::Text { text: "x".to_owned() }];
        assert!(ends_with_frame(&[text_step.clone(), frame_step.clone()]));
        assert!(!ends_with_frame(&[frame_step, text_step]));
        assert!(!ends_with_frame(&[]));
    }

    #[test]
    fn spot_lines_keep_the_order_and_text_and_skip_every_broken_line() {
        let lines = [
            line("first", 1.0),
            line("inf", f64::INFINITY),
            line("third", 0.5),
            TextLine { width: -1.0, ..line("negative", 0.5) },
        ];
        let spots = spot_lines(&lines);
        let texts: Vec<&str> = spots.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(texts, ["first", "third"]);
        assert!(spot_lines(&[]).is_empty());
        for (_, bounds) in &spots {
            assert!(bounds.iter().all(|n| (0.0..=1.0).contains(n)));
        }
    }

    #[test]
    fn more_than_fifteen_lines_reach_the_model_as_the_first_fifteen_in_reading_order() {
        let lines: Vec<TextLine> =
            (0..40).map(|n| line(&format!("row {n}"), 1.0 - f64::from(n) * 0.02)).collect();
        let spots = frame::text_spots(spot_lines(&lines));
        assert_eq!(spots.len(), frame::MAX_TEXT_SPOTS);
        assert_eq!(spots[0].text, "row 0");
        assert!(spots.windows(2).all(|pair| pair[0].bounds[1] < pair[1].bounds[1]));
    }

    fn open_board(steps: Vec<Vec<Block>>) -> BoardContents {
        BoardContents { is_open: true, title: "Lesson".to_owned(), steps, ..BoardContents::default() }
    }

    fn frame_step() -> Vec<Block> {
        let picture = FramePicture::from_jpeg(&[0xff, 0xd8, 0xff]).expect("a picture");
        vec![Block::Frame { picture, marks: vec![] }]
    }

    #[test]
    fn a_board_that_does_not_answer_is_left_alone_not_reopened() {
        assert_eq!(plan_frame(None, true), FramePlan::Busy);
        assert_eq!(plan_frame(None, false), FramePlan::Busy);
        assert!(BOARD_BUSY.starts_with("Not done") && BOARD_BUSY.contains("unchanged"));
        assert!(BOARD_BUSY.contains("again"));
    }

    #[test]
    fn a_closed_board_is_opened_and_an_open_one_gets_a_step_or_the_marks() {
        let closed = BoardContents { is_open: false, steps: vec![frame_step()], ..BoardContents::default() };
        assert_eq!(plan_frame(Some(&closed), true), FramePlan::OpenBoard);
        let with_frame = open_board(vec![frame_step()]);
        assert_eq!(plan_frame(Some(&with_frame), true), FramePlan::MarkShownFrame);
        assert_eq!(plan_frame(Some(&with_frame), false), FramePlan::AddStep);
        let with_text = open_board(vec![vec![Block::Text { text: "x".to_owned() }]]);
        assert_eq!(plan_frame(Some(&with_text), true), FramePlan::AddStep);
    }

    #[test]
    fn the_lessons_frame_is_reused_only_for_a_step_on_its_open_board() {
        let paused = PausedFrame { jpeg: vec![1, 2, 3], lines: None };
        for plan in [FramePlan::Busy, FramePlan::MarkShownFrame, FramePlan::OpenBoard] {
            assert!(kept_frame(plan, Some(&paused)).is_none(), "{plan:?}");
        }
        assert!(kept_frame(FramePlan::AddStep, None).is_none());
        assert_eq!(kept_frame(FramePlan::AddStep, Some(&paused)), Some((vec![1, 2, 3], None)));
    }

    #[test]
    fn unread_text_stays_unread_and_text_read_as_empty_stays_read() {
        let unread = PausedFrame { jpeg: vec![9], lines: None };
        let (_, lines) = kept_frame(FramePlan::AddStep, Some(&unread)).expect("kept");
        assert!(lines.is_none(), "an unread frame is read again by `frame`");
        let empty = PausedFrame { jpeg: vec![9], lines: Some(vec![]) };
        let (_, lines) = kept_frame(FramePlan::AddStep, Some(&empty)).expect("kept");
        assert_eq!(lines.map(|lines| lines.len()), Some(0));
        let found = PausedFrame { jpeg: vec![9], lines: Some(vec![line("784", 0.9)]) };
        let (_, lines) = kept_frame(FramePlan::AddStep, Some(&found)).expect("kept");
        assert_eq!(lines.expect("read")[0].text, "784");
    }

    fn outcome(text: &str, reply: Option<PageReply>) -> Outcome {
        Outcome { text: text.to_owned(), reply }
    }

    fn reply(is_ok: bool, blocks: Vec<BlockOutcome>) -> Option<PageReply> {
        Some(PageReply { id: 1, is_ok, blocks, steps: 1, ..PageReply::default() })
    }

    #[test]
    fn a_frame_that_went_up_gets_the_marking_directions_and_its_text() {
        let spots = frame::text_spots(spot_lines(&[line("784", 0.9)]));
        let shown = outcome("Step 1 is on the board.", reply(true, vec![BlockOutcome::Drawn]));
        assert!(is_frame_shown(&shown));
        let result = frame_call_result(&shown, &spots);
        assert!(result.starts_with("Step 1 is on the board."), "{result}");
        assert!(result.contains("`frame` again with `marks`") && result.contains("frame_text"), "{result}");
        assert!(result.contains("784"), "{result}");
        let bare = frame_call_result(&shown, &[]);
        assert!(bare.contains("`frame` again with `marks`") && bare.contains("No text was read"), "{bare}");
    }

    #[test]
    fn a_frame_that_did_not_go_up_returns_only_what_came_of_the_call() {
        let spots = frame::text_spots(spot_lines(&[line("784", 0.9)]));
        let failed = [
            outcome(osd_board::state::STOPPED, None),
            outcome(osd_board::state::NO_ANSWER, None),
            outcome("Not done: the page refused it.", reply(false, vec![])),
            outcome(
                "Step not added: the frame could not be shown (decode).",
                reply(false, vec![BlockOutcome::Failed("decode".to_owned())]),
            ),
            outcome("odd", reply(true, vec![BlockOutcome::Failed("decode".to_owned())])),
        ];
        for failed in failed {
            assert!(!is_frame_shown(&failed), "{}", failed.text);
            let result = frame_call_result(&failed, &spots);
            assert_eq!(result, failed.text);
            assert!(!result.contains("marks") && !result.contains("frame_text") && !result.contains("784"));
        }
    }

    #[test]
    fn a_step_with_a_frame_among_other_blocks_still_ends_with_a_frame() {
        let picture = FramePicture::from_jpeg(&[0xff, 0xd8, 0xff]).expect("a picture");
        let mixed = vec![Block::Text { text: "x".to_owned() }, Block::Frame { picture, marks: vec![] }];
        assert!(ends_with_frame(&[mixed]));
        assert!(!ends_with_frame(&[vec![]]));
    }
}
