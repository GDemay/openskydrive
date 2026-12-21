//! `board` `frame`: the paused frame (or, with no lesson on the board, the video or window in
//! front) shown large as a step, with the model's chalk marks on it; a `frame` with marks
//! right after another draws onto the same frame.
//!
//! The picture is always this app's own capture. The text on it is read here, and its lines
//! go back to the model with their boxes, so it can point at a word by where it is.

use super::{
    FrameOrigin, PausedFrame, PausedVideo, ReaderClaim, ReaderJob, Replay, VideoReady, ad_skip,
    player_frame_on,
};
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

/// The picture and lines kept from the lesson's frame, when the board shows that lesson. A
/// frame an earlier `frame` captured is only marked onto: a new step is a new capture, so it
/// shows the screen as it is now.
fn kept_frame(plan: FramePlan, paused: Option<&PausedFrame>) -> Option<(Vec<u8>, Option<Vec<TextLine>>)> {
    if plan != FramePlan::AddStep {
        return None;
    }
    paused
        .filter(|kept| kept.origin == FrameOrigin::Lesson)
        .map(|kept| (kept.jpeg.clone(), kept.lines.clone()))
}

/// What a `frame` that showed nothing does about the video it paused itself
/// (`pause.paused_here`), or about a pause kept from an earlier board for the board it
/// meant to open (`pause.is_pause_kept`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum PauseUndo {
    /// This call paused nothing and holds no earlier pause: nothing to do.
    Nothing,
    /// Play the video paused at this time again, as `close` with `resume_video` does.
    PlayAgain(f64),
    /// The person stopped, so nothing is pressed: the result says it is paused at this time.
    Tell(f64),
    /// A pause kept from an earlier board was meant for the board this call did not open:
    /// with no board up it is no longer kept, and the result says the video is still paused
    /// (at this time, when the player said).
    HandBack(Option<f64>),
}

/// Decides [`PauseUndo`] for a `frame` that showed nothing: `is_stopped` when the person
/// stopped or the session is ending, when no key may be pressed; `is_board_open` when a
/// board is up, which keeps any pause for `close` with `resume_video`.
fn pause_undo(pause: FramePause, is_stopped: bool, is_board_open: bool) -> PauseUndo {
    match pause.paused_here {
        Some(at) if is_stopped => PauseUndo::Tell(at),
        Some(at) => PauseUndo::PlayAgain(at),
        None if pause.is_pause_kept && !is_board_open => PauseUndo::HandBack(pause.paused_at),
        None => PauseUndo::Nothing,
    }
}

/// Takes, for a `frame` that opens a new board (`plan`), the video paused for an earlier
/// board out of `record`, for `ready_video` to keep when it is still paused in front. A step
/// on an open board leaves the record alone: a pause made while that board is up is its own.
fn take_earlier_pause(plan: FramePlan, record: &mut Option<PausedVideo>) -> Option<PausedVideo> {
    if plan == FramePlan::OpenBoard { record.take() } else { None }
}

/// Puts `earlier` back in `record` when the video could not be got ready (an ad still plays,
/// or the person stopped) so the earlier board's pause is not lost; a pause recorded since
/// stays.
fn hand_back_earlier_pause(record: &mut Option<PausedVideo>, earlier: Option<PausedVideo>) {
    if record.is_none() {
        *record = earlier;
    }
}

/// What became of the video a `frame` that showed nothing had paused.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PauseLeft {
    /// Nothing was paused by the call.
    NothingPaused,
    /// It plays again.
    PlaysAgain,
    /// It is still paused at this time; `is_board_open` when a board (which keeps the pause
    /// for `close` with `resume_video`) is up.
    StillPaused { at: f64, is_board_open: bool },
    /// A video paused for an earlier board stays paused (at this time, when known) and no
    /// board is up to play it again.
    EarlierStillPaused { at: Option<f64> },
}

/// `result` of a `frame` that showed nothing, with what became of the video it paused.
fn unshown_frame_result(result: &str, left: PauseLeft) -> String {
    match left {
        PauseLeft::NothingPaused => result.to_owned(),
        PauseLeft::PlaysAgain => {
            format!("{result} The video this call had paused plays again.")
        }
        PauseLeft::StillPaused { at, is_board_open: true } => {
            format!("{result} {}", paused_note(Some(at)).unwrap_or_default())
        }
        PauseLeft::StillPaused { at, is_board_open: false } => format!(
            "{result} The video was paused at {} for this frame and could not be played again; tell the \
             person it is paused so they can press play.",
            osd_board::lesson::clock(at)
        ),
        PauseLeft::EarlierStillPaused { at } => format!(
            "{result} The video paused for an earlier board is still paused{}; no board is up, so tell the \
             person it is paused so they can press play.",
            at.map(|at| format!(" at {}", osd_board::lesson::clock(at))).unwrap_or_default()
        ),
    }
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
                if !has_missed_marks(&outcome) {
                    return outcome.text;
                }
                // The frame the board shows is the one kept: its text says what is there.
                let spots =
                    self.paused_frame.borrow().as_ref().and_then(|kept| {
                        kept.lines.as_deref().map(|lines| frame::text_spots(spot_lines(lines)))
                    });
                return frame::missed_marks_result(&outcome.text, spots.as_deref());
            }
            FramePlan::AddStep | FramePlan::OpenBoard => {}
        }
        // The lesson's frame while its board is up; otherwise what is in front now.
        let kept = kept_frame(plan, self.paused_frame.borrow().as_ref());
        let is_fresh = kept.is_none();
        let (jpeg, lines, pause) = match kept {
            Some((jpeg, lines)) => (jpeg, lines, FramePause::default()),
            None => match self.capture_front_frame(plan, turn, capturer) {
                FreshFrame::Captured { jpeg, pause } => (jpeg, None, pause),
                FreshFrame::AdPlaying => {
                    session_log::record("board", "frame not shown: an ad is still playing");
                    return ad_skip::frame_ad_result();
                }
                FreshFrame::Stopped => return batch::INTERRUPTED.to_owned(),
                FreshFrame::Missing { pause } => {
                    return self.frame_not_shown(
                        "Not done: no frame could be captured (nothing readable in front, or a protected \
                         app). Describe it in words instead.",
                        pause,
                        plan,
                        turn,
                        capturer,
                    );
                }
            },
        };
        let Some(picture) = FramePicture::from_jpeg(&jpeg) else {
            return self.frame_not_shown(
                "Not done: the frame could not be put on the board.",
                pause,
                plan,
                turn,
                capturer,
            );
        };
        let (lines, read) = match lines {
            Some(lines) => (lines, None),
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
                (read.clone().unwrap_or_default(), read)
            }
        };
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return self.frame_not_shown(batch::INTERRUPTED, pause, plan, turn, capturer);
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
        let is_shown = is_frame_shown(&outcome);
        if !is_open && is_shown {
            self.forget_lesson();
        }
        // A fresh frame on the board is kept like a lesson's until the board closes, so a
        // later `frame` and missed marks speak of the picture the person sees.
        if is_fresh && is_shown {
            *self.paused_frame.borrow_mut() =
                Some(PausedFrame { jpeg, lines: read, origin: FrameOrigin::FrameBoard });
        }
        let spots = frame::text_spots(spot_lines(&lines));
        session_log::record(
            "board",
            &format!(
                "frame ({}{}, {} text lines) in {} ms{}: {}",
                if is_fresh { "fresh capture" } else { "paused frame" },
                if pause.paused_here.is_some() { ", video paused" } else { "" },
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
        if !is_shown {
            return self.frame_not_shown(&outcome.text, pause, plan, turn, capturer);
        }
        let mut result = frame_call_result(&outcome, &spots);
        if let Some(note) = paused_note(pause.paused_at) {
            result = osd_board::lesson::add_directions(&result, &note);
        }
        match lesson_note {
            Some(note) => osd_board::lesson::add_directions(&result, note),
            None => result,
        }
    }

    /// The result of a `frame` that put nothing up (`result` says why). A video this call
    /// paused (`pause.paused_here`) is played again through `close`'s resume path, unless the
    /// person stopped; when it stays paused the result says so. The pause is kept only while
    /// a board is up (`plan` is a step on an open board), for `close` with `resume_video`; a
    /// pause kept from an earlier board for the board not opened is let go the same way.
    fn frame_not_shown(
        &self,
        result: &str,
        pause: FramePause,
        plan: FramePlan,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
    ) -> String {
        let is_board_open = plan == FramePlan::AddStep;
        let left = match pause_undo(pause, self.is_interrupted(turn), is_board_open) {
            PauseUndo::Nothing => PauseLeft::NothingPaused,
            PauseUndo::HandBack(at) => {
                *self.paused_video.borrow_mut() = None;
                session_log::record("board", "frame not shown: the earlier board's pause is let go");
                PauseLeft::EarlierStillPaused { at }
            }
            PauseUndo::Tell(at) => {
                if !is_board_open {
                    *self.paused_video.borrow_mut() = None;
                }
                PauseLeft::StillPaused { at, is_board_open }
            }
            PauseUndo::PlayAgain(at) => {
                let paused = self.paused_video.borrow_mut().take();
                let replay = paused.as_ref().map(|paused| self.play_paused_video(paused, turn, capturer));
                session_log::record(
                    "board",
                    &format!("frame not shown, playing its paused video: {replay:?}"),
                );
                if replay.is_some_and(Replay::is_playing) {
                    PauseLeft::PlaysAgain
                } else {
                    if is_board_open {
                        *self.paused_video.borrow_mut() = paused;
                    }
                    PauseLeft::StillPaused { at, is_board_open }
                }
            }
        };
        unshown_frame_result(result, left)
    }

    /// The video player in front, or the front window, captured now. A YouTube video goes
    /// through the same handling as `explain`'s: an ad is skipped or waited out first and a
    /// playing video is paused (and kept for `close` with `resume_video`), so the frame is of
    /// the video and holds still while it is marked.
    fn capture_front_frame(
        &self,
        plan: FramePlan,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
    ) -> FreshFrame {
        // Before the earlier pause is taken: nothing here touches the video, so the record
        // stays as it was.
        if self.shared.is_asleep.load(Ordering::SeqCst) || protected_frontmost_app().is_some() {
            return FreshFrame::Missing { pause: FramePause::default() };
        }
        // A video paused for an earlier board is this one's only while it stays paused on the
        // same page (`ready_video` keeps it then); one paused while this board is up stays its
        // own.
        let earlier_pause = take_earlier_pause(plan, &mut self.paused_video.borrow_mut());
        let held_back = earlier_pause.clone();
        let started = Instant::now();
        let ready = match self.ready_video(turn, capturer, "board", earlier_pause) {
            VideoReady::Ready(ready) => ready,
            VideoReady::AdPlaying => {
                hand_back_earlier_pause(&mut self.paused_video.borrow_mut(), held_back);
                return FreshFrame::AdPlaying;
            }
            VideoReady::Stopped => {
                hand_back_earlier_pause(&mut self.paused_video.borrow_mut(), held_back);
                return FreshFrame::Stopped;
            }
        };
        let pause = FramePause {
            paused_at: ready.paused_time(),
            paused_here: ready.paused_at,
            is_pause_kept: ready.is_pause_kept,
        };
        let area = ready.player.player.or_else(|| player_frame_on(&ready.page)).or(ready.page.window_frame);
        let jpeg = area.and_then(|area| self.capture_area(area, capturer));
        session_log::record(
            "board",
            &format!(
                "frame screen: {}, capture {} ms",
                ready.summary(),
                started.elapsed().as_millis().saturating_sub(ready.page_ms)
            ),
        );
        match jpeg {
            Some(jpeg) => FreshFrame::Captured { jpeg, pause },
            None => FreshFrame::Missing { pause },
        }
    }
}

/// Where the video under a fresh frame is paused.
#[derive(Debug, Clone, Copy, Default)]
struct FramePause {
    /// Where it is paused for the board: by this call, or kept from an earlier board.
    paused_at: Option<f64>,
    /// Where this call itself paused it, to play it again when nothing is shown.
    paused_here: Option<f64>,
    /// True when the pause was kept from an earlier board for the board this call opens.
    is_pause_kept: bool,
}

/// What came of capturing a fresh frame.
enum FreshFrame {
    /// The picture, and where the video is paused.
    Captured { jpeg: Vec<u8>, pause: FramePause },
    /// An ad plays and could not be skipped in time: nothing is shown.
    AdPlaying,
    /// The person stopped, or the session is ending.
    Stopped,
    /// Nothing could be read or captured (asleep, a protected app, no window), with where
    /// the video was paused, by this call or kept from an earlier board, before it failed.
    Missing { pause: FramePause },
}

/// The direction added to a shown frame's result when this call paused the video at
/// `paused_at` seconds: it stays paused while the board is up, and how to play it again.
fn paused_note(paused_at: Option<f64>) -> Option<String> {
    let time = paused_at?;
    Some(format!(
        "The video is paused at {} for this frame; do not pause, play or seek it yourself. If the person \
         wants it to continue, close the board with `close` and `resume_video: true`.",
        osd_board::lesson::clock(time)
    ))
}

/// True when the board answered a `Mark` call and not every mark was drawn: it refused the
/// call, or a mark failed or fell back. A stop or no answer in time is not a miss.
fn has_missed_marks(outcome: &Outcome) -> bool {
    outcome.reply.as_ref().is_some_and(|reply| {
        !reply.is_ok || reply.marks.iter().any(|mark| !matches!(mark, BlockOutcome::Drawn))
    })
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

    fn lesson_frame(jpeg: Vec<u8>, lines: Option<Vec<TextLine>>) -> PausedFrame {
        PausedFrame { jpeg, lines, origin: FrameOrigin::Lesson }
    }

    #[test]
    fn the_lessons_frame_is_reused_only_for_a_step_on_its_open_board() {
        let paused = lesson_frame(vec![1, 2, 3], None);
        for plan in [FramePlan::Busy, FramePlan::MarkShownFrame, FramePlan::OpenBoard] {
            assert!(kept_frame(plan, Some(&paused)).is_none(), "{plan:?}");
        }
        assert!(kept_frame(FramePlan::AddStep, None).is_none());
        assert_eq!(kept_frame(FramePlan::AddStep, Some(&paused)), Some((vec![1, 2, 3], None)));
    }

    #[test]
    fn a_frame_boards_own_capture_takes_marks_but_a_new_step_captures_afresh() {
        let own = PausedFrame {
            jpeg: vec![4, 5],
            lines: Some(vec![line("784", 0.9)]),
            origin: FrameOrigin::FrameBoard,
        };
        // A `frame` without marks after the screen changed must not show the old picture.
        assert!(kept_frame(FramePlan::AddStep, Some(&own)).is_none());
        for plan in [FramePlan::Busy, FramePlan::MarkShownFrame, FramePlan::OpenBoard] {
            assert!(kept_frame(plan, Some(&own)).is_none(), "{plan:?}");
        }
        // Marks still go onto the frame the board shows.
        let board = open_board(vec![frame_step()]);
        assert_eq!(plan_frame(Some(&board), true), FramePlan::MarkShownFrame);
    }

    #[test]
    fn unread_text_stays_unread_and_text_read_as_empty_stays_read() {
        let unread = lesson_frame(vec![9], None);
        let (_, lines) = kept_frame(FramePlan::AddStep, Some(&unread)).expect("kept");
        assert!(lines.is_none(), "an unread frame is read again by `frame`");
        let empty = lesson_frame(vec![9], Some(vec![]));
        let (_, lines) = kept_frame(FramePlan::AddStep, Some(&empty)).expect("kept");
        assert_eq!(lines.map(|lines| lines.len()), Some(0));
        let found = lesson_frame(vec![9], Some(vec![line("784", 0.9)]));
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
    fn a_frame_that_paused_the_video_says_where_and_how_to_play_it_again() {
        assert_eq!(paused_note(None), None);
        let note = paused_note(Some(83.6)).expect("a note");
        assert!(note.contains("paused at 1:23"), "{note}");
        assert!(note.contains("do not pause, play or seek it yourself"), "{note}");
        assert!(note.contains("`close` and `resume_video: true`"), "{note}");
        // It goes with the directions, ahead of the text read off the frame.
        let spots = frame::text_spots(spot_lines(&[line("784", 0.9)]));
        let shown = outcome("Step 1 is on the board.", reply(true, vec![BlockOutcome::Drawn]));
        let result = osd_board::lesson::add_directions(&frame_call_result(&shown, &spots), &note);
        let notice = result.find("Lesson content").expect("content");
        assert!(result.find("resume_video").is_some_and(|at| at < notice), "{result}");
    }

    fn mark_reply(is_ok: bool, marks: Vec<BlockOutcome>) -> Option<PageReply> {
        Some(PageReply { id: 2, is_ok, marks, steps: 1, ..PageReply::default() })
    }

    #[test]
    fn marks_count_as_missed_only_when_the_board_answered_and_one_was_not_drawn() {
        let drawn =
            outcome("2 marks are drawn.", mark_reply(true, vec![BlockOutcome::Drawn, BlockOutcome::Drawn]));
        assert!(!has_missed_marks(&drawn));
        let missed = [
            mark_reply(true, vec![BlockOutcome::Drawn, BlockOutcome::Failed("off".to_owned())]),
            mark_reply(true, vec![BlockOutcome::FellBack("size".to_owned())]),
            mark_reply(false, vec![]),
        ];
        for reply in missed {
            assert!(has_missed_marks(&outcome("x", reply)));
        }
        assert!(!has_missed_marks(&outcome(osd_board::state::STOPPED, None)));
        assert!(!has_missed_marks(&outcome(osd_board::state::NO_ANSWER, None)));
    }

    #[test]
    fn missed_marks_on_the_kept_frame_give_its_text_with_boxes_and_say_to_fix_or_tell() {
        let kept = lesson_frame(vec![9], Some(vec![line("Skip ad", 0.9), line("Visit site", 0.5)]));
        let spots = kept.lines.as_deref().map(|lines| frame::text_spots(spot_lines(lines)));
        let result = frame::missed_marks_result("On the frame: mark 1 was not drawn.", spots.as_deref());
        assert!(result.starts_with("On the frame: mark 1 was not drawn."), "{result}");
        assert!(result.contains("Fix the marks and call `board` `frame` again"), "{result}");
        assert!(result.contains("tell them plainly what is on it"), "{result}");
        assert!(result.contains("Skip ad") && result.contains("Visit site"), "{result}");
        assert!(result.contains("\"box\""), "{result}");
    }

    #[test]
    fn a_frame_that_showed_nothing_plays_its_own_pause_again_unless_the_person_stopped() {
        let here = |at: Option<f64>| FramePause { paused_at: at, paused_here: at, is_pause_kept: false };
        for is_board_open in [false, true] {
            assert_eq!(pause_undo(here(None), false, is_board_open), PauseUndo::Nothing);
            assert_eq!(pause_undo(here(None), true, is_board_open), PauseUndo::Nothing);
            assert_eq!(pause_undo(here(Some(83.6)), false, is_board_open), PauseUndo::PlayAgain(83.6));
            // After a stop nothing is pressed: the result says where it is paused instead.
            assert_eq!(pause_undo(here(Some(83.6)), true, is_board_open), PauseUndo::Tell(83.6));
        }
    }

    #[test]
    fn a_kept_earlier_pause_is_handed_back_when_the_board_did_not_open() {
        let kept = |at: Option<f64>| FramePause { paused_at: at, paused_here: None, is_pause_kept: true };
        // No board came up: the earlier pause is let go and the model told, stopped or not.
        assert_eq!(pause_undo(kept(Some(83.6)), false, false), PauseUndo::HandBack(Some(83.6)));
        assert_eq!(pause_undo(kept(Some(83.6)), true, false), PauseUndo::HandBack(Some(83.6)));
        assert_eq!(pause_undo(kept(None), false, false), PauseUndo::HandBack(None));
        // A board that is up keeps its pause for `close` with `resume_video`.
        assert_eq!(pause_undo(kept(Some(83.6)), false, true), PauseUndo::Nothing);
        let reason = "Not done: the frame could not be put on the board.";
        let told = unshown_frame_result(reason, PauseLeft::EarlierStillPaused { at: Some(83.6) });
        assert!(told.starts_with(reason) && told.contains("still paused at 1:23"), "{told}");
        assert!(told.contains("press play") && !told.contains("resume_video"), "{told}");
        let untimed = unshown_frame_result(reason, PauseLeft::EarlierStillPaused { at: None });
        assert!(untimed.contains("is still paused; no board is up"), "{untimed}");
    }

    fn paused_video(process_id: i32) -> PausedVideo {
        PausedVideo { process_id, address: "https://www.youtube.com/watch?v=x".to_owned() }
    }

    #[test]
    fn only_a_new_board_takes_the_earlier_pause_and_a_failed_ready_puts_it_back() {
        let mut record = Some(paused_video(1));
        for plan in [FramePlan::AddStep, FramePlan::MarkShownFrame, FramePlan::Busy] {
            assert_eq!(take_earlier_pause(plan, &mut record), None, "{plan:?}");
            assert_eq!(record, Some(paused_video(1)), "{plan:?}");
        }
        let earlier = take_earlier_pause(FramePlan::OpenBoard, &mut record);
        assert_eq!((earlier.clone(), record.clone()), (Some(paused_video(1)), None));
        // An ad or a stop before the video was got ready: the earlier pause is put back.
        hand_back_earlier_pause(&mut record, earlier);
        assert_eq!(record, Some(paused_video(1)));
        // A pause recorded since is newer and stays.
        let mut newer = Some(paused_video(2));
        hand_back_earlier_pause(&mut newer, Some(paused_video(1)));
        assert_eq!(newer, Some(paused_video(2)));
        hand_back_earlier_pause(&mut newer, None);
        assert_eq!(newer, Some(paused_video(2)));
    }

    #[test]
    fn a_frame_that_showed_nothing_says_what_became_of_the_video_it_paused() {
        let reason = "Not done: the frame could not be put on the board.";
        assert_eq!(unshown_frame_result(reason, PauseLeft::NothingPaused), reason);
        let played = unshown_frame_result(reason, PauseLeft::PlaysAgain);
        assert!(played.starts_with(reason) && played.contains("plays again"), "{played}");
        // A board is up: it keeps the pause, so `close` with `resume_video` plays it.
        let on_board = unshown_frame_result(reason, PauseLeft::StillPaused { at: 83.6, is_board_open: true });
        assert!(on_board.starts_with(reason), "{on_board}");
        assert!(on_board.contains("paused at 1:23") && on_board.contains("resume_video: true"), "{on_board}");
        // No board is up: the person is told to press play; no `close` is suggested.
        let no_board =
            unshown_frame_result(reason, PauseLeft::StillPaused { at: 83.6, is_board_open: false });
        assert!(no_board.starts_with(reason), "{no_board}");
        assert!(no_board.contains("paused at 1:23") && no_board.contains("press play"), "{no_board}");
        assert!(!no_board.contains("resume_video"), "{no_board}");
        let stopped = unshown_frame_result(
            batch::INTERRUPTED,
            PauseLeft::StillPaused { at: 5.0, is_board_open: false },
        );
        assert!(stopped.starts_with(batch::INTERRUPTED) && stopped.contains("paused at 0:05"), "{stopped}");
    }

    #[test]
    fn a_step_with_a_frame_among_other_blocks_still_ends_with_a_frame() {
        let picture = FramePicture::from_jpeg(&[0xff, 0xd8, 0xff]).expect("a picture");
        let mixed = vec![Block::Text { text: "x".to_owned() }, Block::Frame { picture, marks: vec![] }];
        assert!(ends_with_frame(&[mixed]));
        assert!(!ends_with_frame(&[vec![]]));
    }
}
