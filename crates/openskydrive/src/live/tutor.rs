//! `explain`: reads what is on the screen, pauses a playing YouTube video, has the planner
//! write a lesson and opens it on the board; then `board` `next` draws each planned step and
//! `board` `close` with `resume_video` plays the video again.
//!
//! The order is set by what the person sees: the board comes up at once with the topic and
//! chalk dots thinking, moves around the video with the paused frame pinned once the screen
//! is read, and shows step 1 as soon as the lesson arrives.

use super::{BOARD_WAIT, IS_SHUTTING_DOWN, Worker, protected_frontmost_app};
use crate::batch::{self, CallLog};
use crate::session_log;
use osd_board::layout::Rect;
use osd_board::lesson::{self, ExplainArgs, LessonRun, ScreenContext, StepDrawing, VideoContext};
use osd_board::page::{BlockOutcome, PageReply};
use osd_board::{BoardCall, BoardHandle, LessonStage, Outcome};
use osd_capture::macos::ScreenCapturer;
use osd_engine::locate::LocateClient;
use osd_engine::realtime::ApiKey;
use osd_inspect::video::{self, FrontPage, PlayerState};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long the planner may take to finish step 1 before the model is told to teach
/// without it.
const PLANNER_TIMEOUT: Duration = Duration::from_secs(12);
/// How long the rest of the lesson may take, from the planner's start; the model is saying
/// step 1 meanwhile. Shorter than the stream's own limit, so this deadline is the one met.
const REST_TIMEOUT: Duration = Duration::from_secs(25);
/// The most of the planner's answer kept. A whole lesson is a few kilobytes; the answer is
/// shaped by what was on the screen, so a runaway one is cut off rather than buffered.
const MAX_PLAN_BYTES: usize = 64 * 1024;
/// How long reading the page may take; what was read by then is used.
const PAGE_READ_BUDGET: Duration = Duration::from_millis(1500);
/// A shorter read, to check the player before resuming it.
const RESUME_READ_BUDGET: Duration = Duration::from_millis(700);
/// The widest the captured frame is, in pixels: enough for Vision to read slide text, small
/// enough to pin and to send as a low-detail picture.
const FRAME_WIDTH: u32 = 1280;
/// How much of the transcript goes to the planner, around the current time.
const TRANSCRIPT_BEFORE_S: f64 = 60.0;
const TRANSCRIPT_AFTER_S: f64 = 15.0;

/// The lesson planner: the fast text model, its key and the session's connection to it.
pub(super) struct Planner {
    pub(super) api_key: ApiKey,
    pub(super) model: String,
    /// The reasoning effort asked for, or `None` for a model that takes none.
    pub(super) effort: Option<String>,
    pub(super) meter: Arc<osd_engine::cost::Meter>,
    pub(super) client: LocateClient,
}

/// A video `explain` paused, to play again on request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PausedVideo {
    process_id: i32,
    address: String,
}

impl PausedVideo {
    /// True when the front page is the one the video was paused on: the same app process and
    /// exactly the same address. A different tab, another video or another app never matches,
    /// so a `k` is never sent where it would do something else.
    fn is_on(&self, process_id: i32, address: Option<&str>) -> bool {
        self.process_id == process_id && address == Some(self.address.as_str())
    }
}

/// What the planner's thread reports.
enum PlanEvent {
    /// Step 1 is complete, with the title and outline.
    Start(lesson::EarlyStart),
    /// The whole answer's text, or why there is none.
    Done(Result<String, String>),
}

/// A lesson whose first step is on the board while the planner writes the rest.
pub(super) struct PendingRest {
    events: mpsc::Receiver<PlanEvent>,
    args: ExplainArgs,
    deadline: Instant,
}

/// What was read off the screen for a lesson.
#[derive(Debug, Default)]
struct Screen {
    context: ScreenContext,
    /// Where the video is, in screen points.
    video: Option<Rect>,
    /// The paused frame (or the window), from this app's own capture.
    jpeg: Option<Vec<u8>>,
    /// Where the video was paused, when this call paused it.
    paused_at: Option<f64>,
}

/// True when the keyboard focus is somewhere a `k` would be typed rather than reach the
/// player: a text field, a search box, an editable area.
fn is_typing_role(role: Option<&str>) -> bool {
    matches!(role, Some("AXTextField" | "AXTextArea" | "AXSearchField" | "AXComboBox" | "AXSecureTextField"))
}

/// Whether a `k` should be sent to pause or play: only on a YouTube video page whose player
/// says it is doing the opposite of what is wanted, and never while the focus is in a field.
fn should_press_k(
    is_youtube: bool,
    is_playing: Option<bool>,
    want_playing: bool,
    focus_role: Option<&str>,
) -> bool {
    is_youtube && is_playing == Some(!want_playing) && !is_typing_role(focus_role)
}

/// The board's frame for a video in screen points.
fn rect_of(frame: osd_inspect::Frame) -> Rect {
    Rect { x: frame.x, y: frame.y, width: frame.width, height: frame.height }
}

/// The screen material for the planner, from the page read and the text on the frame.
fn screen_context(
    page: &FrontPage,
    player: &PlayerState,
    is_youtube: bool,
    screen_text: Option<String>,
) -> ScreenContext {
    let video = is_youtube.then(|| VideoContext {
        title: page.window_title.as_deref().and_then(video::video_title),
        time_s: player.time_s,
        duration_s: player.duration_s,
    });
    let transcript = player
        .time_s
        .filter(|_| !player.transcript.is_empty())
        .map(|time| {
            video::transcript_around(
                &player.transcript,
                time,
                TRANSCRIPT_BEFORE_S,
                TRANSCRIPT_AFTER_S,
                lesson::MAX_TRANSCRIPT_CHARS,
            )
        })
        .filter(|text| !text.is_empty());
    ScreenContext {
        app: Some(page.app_name.clone()).filter(|name| !name.is_empty()),
        window_title: page.window_title.clone(),
        video,
        transcript,
        screen_text: screen_text.filter(|text| !text.trim().is_empty()),
    }
}

/// True when the page refused a block (a diagram that did not parse on its first try).
fn has_refused_block(outcome: &Outcome) -> bool {
    outcome.reply.as_ref().is_some_and(|reply: &PageReply| {
        reply.blocks.iter().any(|block| matches!(block, BlockOutcome::Failed(_)))
    })
}

/// Draws a planned step: no model can fix a diagram that does not parse, so a refused one
/// is sent again at once, which shows it as the list of its labels.
fn draw_planned(
    board: &BoardHandle,
    call: BoardCall,
    stage: Option<LessonStage>,
    since: osd_board::state::Generation,
) -> Outcome {
    let outcome = board.call_staged(call.clone(), stage.clone(), since, BOARD_WAIT);
    if has_refused_block(&outcome) { board.call_staged(call, stage, since, BOARD_WAIT) } else { outcome }
}

/// How far a planned step got, from the board's outcome. No answer in time means the board is
/// slow, not that the step failed: it was sent and is probably still being drawn. A stop, a
/// closed board or a page that drew nothing means the step is not there.
fn step_drawing(outcome: &Outcome) -> StepDrawing {
    match &outcome.reply {
        Some(reply) if reply.is_ok || !reply.blocks.is_empty() => StepDrawing::Drawn,
        Some(_) => StepDrawing::Failed,
        None if outcome.text == osd_board::state::NO_ANSWER => StepDrawing::StillDrawing,
        None => StepDrawing::Failed,
    }
}

/// The planner's answer as it streams in, watched for step 1.
#[derive(Debug, Default)]
struct PlanStream {
    text: String,
    has_started: bool,
    /// True once the answer passed [`MAX_PLAN_BYTES`]: nothing more is kept or read.
    is_too_long: bool,
}

impl PlanStream {
    /// Takes in a piece of the answer; returns step 1 the first time it is complete.
    fn push(&mut self, delta: &str, args: &ExplainArgs) -> Option<lesson::EarlyStart> {
        if self.is_too_long {
            return None;
        }
        if self.text.len() + delta.len() > MAX_PLAN_BYTES {
            self.is_too_long = true;
            return None;
        }
        self.text.push_str(delta);
        // Step 1 can only have just completed when a brace closed.
        if self.has_started || !delta.contains('}') {
            return None;
        }
        let start = lesson::early_start(&self.text, args)?;
        self.has_started = true;
        Some(start)
    }
}

/// The planner's next report, waiting until `deadline` or until `is_interrupted` says the
/// turn is over (then the error is [`batch::INTERRUPTED`]).
fn wait_for_plan(
    events: &mpsc::Receiver<PlanEvent>,
    deadline: Instant,
    is_interrupted: &dyn Fn() -> bool,
) -> Result<PlanEvent, String> {
    loop {
        if is_interrupted() {
            return Err(batch::INTERRUPTED.to_owned());
        }
        if Instant::now() >= deadline {
            return Err("it took too long".to_owned());
        }
        match events.recv_timeout(Duration::from_millis(50)) {
            Ok(event) => return Ok(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("the planner stopped unexpectedly".to_owned());
            }
        }
    }
}

/// What came of waiting for the rest of a lesson.
enum RestWait {
    /// The planner's whole answer.
    Text(String),
    /// Why no more of the lesson will come.
    Failed(String),
    /// The turn ended first; the planner is still writing, so it is handed back to wait on
    /// at the next `next`.
    Interrupted(PendingRest),
}

/// Waits for the planner's whole answer for `pending`.
fn wait_for_rest(pending: PendingRest, is_interrupted: &dyn Fn() -> bool) -> RestWait {
    loop {
        match wait_for_plan(&pending.events, pending.deadline, is_interrupted) {
            Ok(PlanEvent::Start(_)) => {}
            Ok(PlanEvent::Done(Ok(text))) => return RestWait::Text(text),
            Ok(PlanEvent::Done(Err(reason))) => return RestWait::Failed(reason),
            Err(reason) if reason == batch::INTERRUPTED => return RestWait::Interrupted(pending),
            Err(reason) => return RestWait::Failed(reason),
        }
    }
}

impl Worker {
    /// Carries out an `explain` call and returns the result for the model.
    pub(super) fn explain(
        &self,
        arguments: &str,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
    ) -> String {
        let (Some(board), Some(planner)) = (&self.board, &self.planner) else {
            return "Lessons are not available in this session: teach with `board` instead.".to_owned();
        };
        let args = match lesson::parse_explain(arguments) {
            Ok(args) => args,
            Err(reason) => {
                session_log::record("lesson", &format!("refused: {reason}"));
                return format!("Not done: {reason}.");
            }
        };
        let started = Instant::now();
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        self.forget_lesson();
        // A video paused for an earlier lesson is not this one's; `read_screen` records it
        // again if this lesson pauses it.
        *self.paused_video.borrow_mut() = None;
        let title = lesson::thinking_title(&args.topic);
        // On the screen at once, before anything slow: the person sees their request taken.
        let thinking = LessonStage { is_thinking: true, ..LessonStage::default() };
        board.call_staged(
            BoardCall::Open { title: title.clone(), blocks: vec![] },
            Some(thinking),
            since,
            BOARD_WAIT,
        );
        let board_up_ms = started.elapsed().as_millis();

        let screen = if args.use_screen { self.read_screen(turn, capturer) } else { Screen::default() };
        let read_ms = started.elapsed().as_millis();
        let stage = LessonStage { video: screen.video, pin_jpeg: screen.jpeg.clone(), is_thinking: false };
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            board.call_unless_stopped(BoardCall::Close, since, BOARD_WAIT);
            return batch::INTERRUPTED.to_owned();
        }
        if screen.video.is_some() || screen.jpeg.is_some() {
            // The board moves around the video and pins the frame while the lesson is written.
            let placed = LessonStage { is_thinking: true, ..stage.clone() };
            board.call_staged(
                BoardCall::Open { title: title.clone(), blocks: vec![] },
                Some(placed),
                since,
                BOARD_WAIT,
            );
        }

        let events = self.start_planner(planner, &args, &screen);
        let planner_started = Instant::now();
        let first = wait_for_plan(&events, planner_started + PLANNER_TIMEOUT, &|| self.is_interrupted(turn));
        let planner_ms = planner_started.elapsed().as_millis();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            board.call_unless_stopped(BoardCall::Close, since, BOARD_WAIT);
            return batch::INTERRUPTED.to_owned();
        }
        let has_paused_video = self.paused_video.borrow().is_some();
        let planned = match first {
            Ok(PlanEvent::Start(start)) => {
                Ok((start.repairs.clone(), LessonRun::started_early(start, has_paused_video)))
            }
            Ok(PlanEvent::Done(Ok(text))) => lesson::parse_lesson(&text, &args)
                .map(|checked| (checked.repairs, LessonRun::started(checked.lesson, has_paused_video))),
            Ok(PlanEvent::Done(Err(reason))) | Err(reason) => Err(reason),
        };
        let (repairs, run) = match planned {
            Ok(planned) => planned,
            Err(reason) => {
                session_log::record(
                    "lesson",
                    &format!("not prepared after {} ms: {reason}", started.elapsed().as_millis()),
                );
                // The dots stop; the topic stays as the title for the model to teach under.
                board.call_staged(BoardCall::Open { title, blocks: vec![] }, Some(stage), since, BOARD_WAIT);
                return lesson::fallback_result(&reason, has_paused_video);
            }
        };
        for repair in &repairs {
            session_log::record("lesson", &format!("repaired: {repair}"));
        }
        let lesson = run.lesson();
        let first = BoardCall::Open { title: lesson.title.clone(), blocks: lesson.steps[0].blocks.clone() };
        let outcome = draw_planned(board, first, Some(stage), since);
        let drawing = step_drawing(&outcome);
        let step_one_ms = started.elapsed().as_millis();
        session_log::record(
            "lesson",
            &format!(
                "\"{}\" (depth {}, {}): board up {board_up_ms} ms, screen read {read_ms} ms, planner to step 1 {planner_ms} ms, step 1 drawn {step_one_ms} ms; {}",
                lesson.title,
                args.depth.word(),
                if run.is_complete() {
                    format!("{} steps", run.total())
                } else {
                    "the rest still coming".to_owned()
                },
                outcome.text
            ),
        );
        if drawing == StepDrawing::Failed {
            // The board was closed or stopped under the lesson: there is nothing to go on with.
            return lesson::step_failed_result(&outcome.text);
        }
        let result = lesson::explain_result(&run, drawing, &outcome.text, screen.paused_at);
        if !run.is_complete() {
            *self.lesson_rest.borrow_mut() =
                Some(PendingRest { events, args, deadline: planner_started + REST_TIMEOUT });
        }
        *self.lesson.borrow_mut() = Some(run);
        result
    }

    /// Forgets the planned lesson, and the rest of it if it is still being written.
    pub(super) fn forget_lesson(&self) {
        *self.lesson.borrow_mut() = None;
        *self.lesson_rest.borrow_mut() = None;
    }

    /// Draws the planned lesson's next step for `board` `next`, first waiting for the rest of
    /// the lesson when it is still being written.
    pub(super) fn next_lesson_step(&self, board: &BoardHandle, turn: u64) -> String {
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let mut slot = self.lesson.borrow_mut();
        let Some(run) = slot.as_mut() else { return lesson::NO_LESSON.to_owned() };
        let mut missing = None;
        if !run.is_complete() {
            match self.rest_of_lesson(turn) {
                Ok(full) => run.complete(full),
                Err(reason) if reason == batch::INTERRUPTED => return reason,
                Err(reason) => {
                    session_log::record("lesson", &format!("the rest did not come: {reason}"));
                    run.give_up();
                    missing = Some(reason);
                }
            }
        }
        let Some((number, step)) = run.peek_next().map(|(number, step)| (number, step.clone())) else {
            return match missing {
                Some(reason) => lesson::rest_missing_result(&reason),
                None => lesson::finished_result(run),
            };
        };
        let outcome = draw_planned(board, BoardCall::Add { blocks: step.blocks.clone() }, None, since);
        let drawing = step_drawing(&outcome);
        if drawing == StepDrawing::Failed {
            // The board was closed or stopped under the lesson: it is over.
            session_log::record("lesson", &format!("step {number} not drawn: {}", outcome.text));
            *slot = None;
            *self.lesson_rest.borrow_mut() = None;
            return lesson::step_failed_result(&outcome.text);
        }
        // A step still being drawn was sent and counts on the board, so the lesson goes on.
        run.advance();
        session_log::record("lesson", &format!("step {number} ({drawing:?}): {}", outcome.text));
        lesson::next_result(run, number, &step, drawing, &outcome.text)
    }

    /// Ends the lesson when the board closes, and plays the paused video again when asked.
    /// Returns a sentence to add to the close's result, if any.
    pub(super) fn end_lesson(
        &self,
        resume_video: bool,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
    ) -> Option<String> {
        self.forget_lesson();
        // Taken either way: once the board is closed, a later resume must not play a video
        // paused for this lesson.
        let paused = self.paused_video.borrow_mut().take();
        if !resume_video {
            return None;
        }
        let Some(paused) = paused else {
            return Some("No video was paused for the lesson.".to_owned());
        };
        let page = osd_inspect::macos::read_front_page(RESUME_READ_BUDGET).ok();
        let is_same_video =
            page.as_ref().is_some_and(|page| paused.is_on(page.process_id, page.address.as_deref()));
        if !is_same_video {
            session_log::record("lesson", "video not resumed: its page is no longer in front");
            return Some("The video was not resumed: its page is no longer in front.".to_owned());
        }
        let is_playing =
            page.as_ref().map(|page| video::read_player(&page.items, page.window_frame).is_playing);
        let focus = osd_inspect::macos::focused_role().ok().flatten();
        match is_playing.flatten() {
            Some(true) => Some("The video is already playing.".to_owned()),
            Some(false) if should_press_k(true, Some(false), true, focus.as_deref()) => {
                if self.press_k(turn, capturer) {
                    session_log::record("lesson", "video resumed");
                    Some("The video plays again.".to_owned())
                } else {
                    Some("The video could not be resumed.".to_owned())
                }
            }
            _ => Some(
                "The video was not resumed: its player could not be read, so the person can press play."
                    .to_owned(),
            ),
        }
    }

    /// Reads the front window, pauses a playing YouTube video, captures the frame and reads
    /// its text. What cannot be read is left out; a protected app is not read at all.
    fn read_screen(&self, turn: u64, capturer: &mut Option<ScreenCapturer>) -> Screen {
        if self.shared.is_asleep.load(Ordering::SeqCst) || protected_frontmost_app().is_some() {
            return Screen::default();
        }
        let started = Instant::now();
        let page = match osd_inspect::macos::read_front_page(PAGE_READ_BUDGET) {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "the front page could not be read for a lesson");
                FrontPage::default()
            }
        };
        let page_ms = started.elapsed().as_millis();
        let address = page.address.clone().unwrap_or_default();
        let is_youtube = video::is_youtube_video(&address);
        let player = if is_youtube {
            video::read_player(&page.items, page.window_frame)
        } else {
            PlayerState::default()
        };
        let mut paused_at = None;
        if is_youtube {
            let focus = osd_inspect::macos::focused_role().ok().flatten();
            if should_press_k(true, player.is_playing, false, focus.as_deref())
                && self.press_k(turn, capturer)
            {
                *self.paused_video.borrow_mut() = Some(PausedVideo { process_id: page.process_id, address });
                paused_at = Some(player.time_s.unwrap_or_default());
            }
        }
        let area = player.player.or(page.window_frame);
        let jpeg = area.and_then(|area| self.capture_area(area, capturer));
        let capture_ms = started.elapsed().as_millis();
        let screen_text = jpeg.as_deref().and_then(|jpeg| match osd_capture::macos::recognize_text(jpeg) {
            Ok(lines) => Some(lines.join("\n")),
            Err(error) => {
                tracing::warn!(%error, "the frame's text could not be read");
                None
            }
        });
        session_log::record(
            "lesson",
            &format!(
                "screen: page {page_ms} ms ({} items{}), youtube {is_youtube}, playing {:?}, paused {}, transcript {} lines, capture {} ms, text {} ms ({} chars)",
                page.items.len(),
                if page.is_partial { ", partial" } else { "" },
                player.is_playing,
                paused_at.is_some(),
                player.transcript.len(),
                capture_ms - page_ms,
                started.elapsed().as_millis() - capture_ms,
                screen_text.as_ref().map_or(0, |text| text.chars().count()),
            ),
        );
        let context = screen_context(&page, &player, is_youtube, screen_text);
        Screen { context, video: player.player.map(rect_of), jpeg, paused_at }
    }

    /// Sends `k`, YouTube's play/pause key, the way a `press` line does. True when it went.
    fn press_k(&self, turn: u64, capturer: &mut Option<ScreenCapturer>) -> bool {
        let mut log = CallLog::default();
        self.run_line("press k", turn, &mut log, capturer);
        !log.has_failed()
    }

    /// A picture of `area` (screen points), at most [`FRAME_WIDTH`] pixels wide.
    fn capture_area(
        &self,
        area: osd_inspect::Frame,
        capturer: &mut Option<ScreenCapturer>,
    ) -> Option<Vec<u8>> {
        if capturer.is_none() {
            match ScreenCapturer::new(self.picture_width, batch::is_hidden_from_pictures) {
                Ok(created) => *capturer = Some(created),
                Err(error) => {
                    tracing::error!(%error, "screen capture is unavailable");
                    return None;
                }
            }
        }
        // Two pixels a point on a Retina screen; no wider than needed.
        let width = ((area.width * 2.0).round() as u32).clamp(1, FRAME_WIDTH);
        match capturer.as_ref()?.capture_area(area.x, area.y, area.width, area.height, width) {
            Ok(frame) => Some(frame.jpeg),
            Err(error) => {
                tracing::warn!(%error, "the video frame could not be captured");
                None
            }
        }
    }

    /// Starts the planner on its own thread. It streams its answer: as soon as step 1 is
    /// complete it is reported, then the whole answer (or why there is none).
    fn start_planner(
        &self,
        planner: &Planner,
        args: &ExplainArgs,
        screen: &Screen,
    ) -> mpsc::Receiver<PlanEvent> {
        let request = lesson::planner_request(
            &planner.model,
            planner.effort.as_deref(),
            args,
            &screen.context,
            screen.jpeg.as_deref(),
        );
        let (sender, receiver) = mpsc::channel();
        let (client, api_key, model, meter) = (
            planner.client.clone(),
            planner.api_key.clone(),
            planner.model.clone(),
            Arc::clone(&planner.meter),
        );
        let args = args.clone();
        std::thread::spawn(move || {
            let on_usage = |usage: &osd_engine::cost::TextUsage| {
                meter.add(&model, &osd_engine::cost::Usage::Text(*usage));
            };
            let mut stream = PlanStream::default();
            let mut on_text = |delta: &str| {
                if let Some(start) = stream.push(delta, &args) {
                    // The receiver is gone when the lesson was given up.
                    let _ = sender.send(PlanEvent::Start(start));
                }
            };
            let result = client.respond_streaming(&api_key, request, &mut on_text, &on_usage);
            if stream.is_too_long {
                session_log::record("lesson", &format!("planner answer cut off past {MAX_PLAN_BYTES} bytes"));
                let _ = sender.send(PlanEvent::Done(Err("the planner's answer was too long".to_owned())));
                return;
            }
            let done = result.map(|body| osd_engine::locate::output_text(&body)).map_err(|error| {
                if let osd_engine::locate::LocateError::Refused(status, reason) = &error {
                    session_log::record("lesson", &format!("planner refused (status {status}): {reason}"));
                }
                error.to_string()
            });
            let _ = sender.send(PlanEvent::Done(done));
        });
        receiver
    }

    /// True when the turn is over or the app is shutting down.
    fn is_interrupted(&self, turn: u64) -> bool {
        self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst)
    }

    /// Waits for the whole lesson whose first step is on the board, and reads it. When the
    /// turn ends first, the planner is kept so the next `next` waits for it again.
    fn rest_of_lesson(&self, turn: u64) -> Result<lesson::Lesson, String> {
        let Some(pending) = self.lesson_rest.borrow_mut().take() else {
            return Err("the planner is no longer writing it".to_owned());
        };
        let args = pending.args.clone();
        let text = match wait_for_rest(pending, &|| self.is_interrupted(turn)) {
            RestWait::Text(text) => text,
            RestWait::Failed(reason) => return Err(reason),
            RestWait::Interrupted(pending) => {
                *self.lesson_rest.borrow_mut() = Some(pending);
                return Err(batch::INTERRUPTED.to_owned());
            }
        };
        let checked = lesson::parse_lesson(&text, &args)?;
        for repair in &checked.repairs {
            session_log::record("lesson", &format!("repaired: {repair}"));
        }
        session_log::record("lesson", &format!("the rest came: {} steps", checked.lesson.steps.len()));
        Ok(checked.lesson)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osd_inspect::Frame;
    use osd_inspect::video::TranscriptLine;

    #[test]
    fn k_is_pressed_only_to_change_a_youtube_player_outside_a_field() {
        // Pausing.
        assert!(should_press_k(true, Some(true), false, None));
        assert!(should_press_k(true, Some(true), false, Some("AXWebArea")));
        assert!(!should_press_k(true, Some(false), false, None), "already paused");
        assert!(!should_press_k(true, None, false, None), "unknown: a toggle might start it");
        assert!(!should_press_k(false, Some(true), false, None), "not YouTube");
        for role in ["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox", "AXSecureTextField"] {
            assert!(!should_press_k(true, Some(true), false, Some(role)), "{role}");
        }
        // Resuming.
        assert!(should_press_k(true, Some(false), true, None));
        assert!(!should_press_k(true, Some(true), true, None), "already playing");
    }

    #[test]
    fn the_context_carries_the_video_and_the_transcript_near_the_time() {
        let page = FrontPage {
            app_name: "Google Chrome".to_owned(),
            window_title: Some("(2) Attention in transformers - YouTube".to_owned()),
            ..FrontPage::default()
        };
        let transcript: Vec<TranscriptLine> = (0..40)
            .map(|n| TranscriptLine { time_s: f64::from(n) * 5.0, text: format!("line {n}") })
            .collect();
        let player = PlayerState {
            time_s: Some(100.0),
            duration_s: Some(600.0),
            is_playing: Some(true),
            player: Some(Frame { x: 0.0, y: 0.0, width: 640.0, height: 360.0 }),
            transcript,
        };
        let context = screen_context(&page, &player, true, Some("Q K V".to_owned()));
        let video = context.video.clone().expect("a video");
        assert_eq!(video.title.as_deref(), Some("Attention in transformers"));
        assert_eq!((video.time_s, video.duration_s), (Some(100.0), Some(600.0)));
        let transcript = context.transcript.clone().expect("a transcript");
        assert!(
            transcript.starts_with("[0:40] line 8") && transcript.ends_with("[1:55] line 23"),
            "{transcript}"
        );
        assert_eq!(context.screen_text.as_deref(), Some("Q K V"));
        assert_eq!(context.app.as_deref(), Some("Google Chrome"));
        // Not a video page: no video, and blank screen text is left out.
        let plain = screen_context(&page, &PlayerState::default(), false, Some("  ".to_owned()));
        assert!(plain.video.is_none() && plain.transcript.is_none() && plain.screen_text.is_none());
        assert_eq!(plain.window_title, page.window_title);
    }

    #[test]
    fn a_refused_block_is_seen_in_the_outcome() {
        let reply =
            |blocks| PageReply { id: 1, is_ok: false, error: None, blocks, steps: 0, first_stroke_ms: None };
        let refused =
            Outcome { text: String::new(), reply: Some(reply(vec![BlockOutcome::Failed("x".to_owned())])) };
        assert!(has_refused_block(&refused));
        let fell_back =
            Outcome { text: String::new(), reply: Some(reply(vec![BlockOutcome::FellBack("x".to_owned())])) };
        assert!(!has_refused_block(&fell_back));
        assert!(!has_refused_block(&Outcome { text: String::new(), reply: None }));
    }

    fn paused() -> PausedVideo {
        PausedVideo { process_id: 4242, address: "https://www.youtube.com/watch?v=abc".to_owned() }
    }

    #[test]
    fn the_video_is_resumed_only_on_the_same_app_and_page() {
        let video = paused();
        assert!(video.is_on(4242, Some("https://www.youtube.com/watch?v=abc")));
        assert!(!video.is_on(4243, Some("https://www.youtube.com/watch?v=abc")), "another app");
        assert!(!video.is_on(4242, Some("https://www.youtube.com/watch?v=xyz")), "another video");
        assert!(!video.is_on(4242, Some("https://www.youtube.com/")), "the home page");
        assert!(!video.is_on(4242, Some("https://www.youtube.com/watch?v=abc&t=5")), "not exactly the same");
        assert!(!video.is_on(4242, Some("https://www.youtube.com/watch?v=ABC")), "case matters");
        assert!(!video.is_on(4242, Some("")));
        assert!(!video.is_on(4242, None), "an address that cannot be read is not a match");
        assert!(!video.is_on(0, None));
        assert!(!video.is_on(-1, Some("https://www.youtube.com/watch?v=abc")));
    }

    #[test]
    fn the_typing_roles_are_exactly_the_text_entry_ones() {
        for role in ["AXTextField", "AXTextArea", "AXSearchField", "AXComboBox", "AXSecureTextField"] {
            assert!(is_typing_role(Some(role)), "{role}");
        }
        for role in ["AXWebArea", "AXButton", "AXGroup", "", "axtextfield", "AXTextField "] {
            assert!(!is_typing_role(Some(role)), "{role:?}");
        }
        assert!(!is_typing_role(None));
        // With the focus unknown, a key press is allowed; the player state decides.
        assert!(should_press_k(true, Some(true), false, None));
    }

    #[test]
    fn the_board_rect_follows_the_frame_exactly() {
        let rect = rect_of(Frame { x: 1.5, y: -2.0, width: 640.0, height: 360.0 });
        assert_eq!(rect, Rect { x: 1.5, y: -2.0, width: 640.0, height: 360.0 });
    }

    #[test]
    fn the_context_leaves_out_what_is_missing_or_blank() {
        let page = FrontPage { app_name: String::new(), window_title: None, ..FrontPage::default() };
        let context = screen_context(&page, &PlayerState::default(), false, None);
        assert!(context.is_empty(), "{context:?}");
        // A YouTube page whose title cannot be read still has a video with times.
        let player = PlayerState { time_s: Some(5.0), ..PlayerState::default() };
        let context = screen_context(&page, &player, true, None);
        let video = context.video.expect("a video");
        assert_eq!((video.title, video.time_s, video.duration_s), (None, Some(5.0), None));
        assert!(context.transcript.is_none());
    }

    #[test]
    fn a_transcript_needs_a_time_and_something_near_it() {
        let page = FrontPage::default();
        let lines = vec![TranscriptLine { time_s: 500.0, text: "far away".to_owned() }];
        // No current time: nothing to centre on.
        let without_time = PlayerState { transcript: lines.clone(), ..PlayerState::default() };
        assert!(screen_context(&page, &without_time, true, None).transcript.is_none());
        // A time with only distant lines: the empty text is left out, not sent as a blank.
        let far = PlayerState { time_s: Some(0.0), transcript: lines, ..PlayerState::default() };
        assert!(screen_context(&page, &far, true, None).transcript.is_none());
        // Many lines are capped to the planner's limit.
        let many: Vec<TranscriptLine> = (0..200)
            .map(|n| TranscriptLine { time_s: 100.0 + f64::from(n) * 0.1, text: "w".repeat(50) })
            .collect();
        let player = PlayerState { time_s: Some(105.0), transcript: many, ..PlayerState::default() };
        let text = screen_context(&page, &player, true, None).transcript.expect("a transcript");
        assert!(text.chars().count() <= lesson::MAX_TRANSCRIPT_CHARS + 20 * 30);
    }

    #[test]
    fn a_refusal_in_any_block_of_the_outcome_counts() {
        let reply =
            |blocks| PageReply { id: 1, is_ok: true, error: None, blocks, steps: 1, first_stroke_ms: None };
        let mixed = Outcome {
            text: String::new(),
            reply: Some(reply(vec![BlockOutcome::Drawn, BlockOutcome::Failed("x".to_owned())])),
        };
        assert!(has_refused_block(&mixed));
        assert!(!has_refused_block(&Outcome { text: String::new(), reply: Some(reply(vec![])) }));
    }

    fn explain_args() -> ExplainArgs {
        ExplainArgs { topic: "tcp".to_owned(), depth: lesson::Depth::Normal, use_screen: false }
    }

    fn pending(deadline: Duration) -> (mpsc::Sender<PlanEvent>, PendingRest) {
        let (sender, events) = mpsc::channel();
        (sender, PendingRest { events, args: explain_args(), deadline: Instant::now() + deadline })
    }

    #[test]
    fn an_interrupted_wait_hands_the_planner_back_to_wait_on_again() {
        let (sender, rest) = pending(Duration::from_secs(5));
        let rest = match wait_for_rest(rest, &|| true) {
            RestWait::Interrupted(rest) => rest,
            _ => panic!("a stale turn hands the planner back"),
        };
        // The planner finishes later; the next `next` still gets the whole lesson.
        sender
            .send(PlanEvent::Start(lesson::EarlyStart { lesson: sample_lesson(), repairs: vec![] }))
            .expect("send");
        sender.send(PlanEvent::Done(Ok("the whole lesson".to_owned()))).expect("send");
        assert!(matches!(wait_for_rest(rest, &|| false), RestWait::Text(text) if text == "the whole lesson"));
    }

    #[test]
    fn a_rest_that_fails_or_never_comes_is_given_up() {
        let (sender, rest) = pending(Duration::from_secs(5));
        sender.send(PlanEvent::Done(Err("refused".to_owned()))).expect("send");
        assert!(matches!(wait_for_rest(rest, &|| false), RestWait::Failed(reason) if reason == "refused"));
        let (_sender, rest) = pending(Duration::ZERO);
        assert!(
            matches!(wait_for_rest(rest, &|| false), RestWait::Failed(reason) if reason == "it took too long")
        );
        let (sender, rest) = pending(Duration::from_secs(5));
        drop(sender);
        assert!(
            matches!(wait_for_rest(rest, &|| false), RestWait::Failed(reason) if reason.contains("stopped"))
        );
    }

    fn sample_lesson() -> lesson::Lesson {
        lesson::Lesson {
            title: "T".to_owned(),
            outline: vec![],
            steps: vec![lesson::Step { say: "One.".to_owned(), blocks: vec![] }],
            pitfalls: vec![],
            questions: vec![],
        }
    }

    #[test]
    fn the_plan_stream_reports_step_one_once_and_stops_at_its_limit() {
        let args = explain_args();
        let mut stream = PlanStream::default();
        assert!(stream.push(r#"{"lesson_title": "T", "steps": [{"say": "Go.", "#, &args).is_none());
        assert!(stream.push(r#""blocks": []}"#, &args).is_some(), "step 1 is complete");
        assert!(stream.push(r#", {"say": "Two.", "blocks": []}"#, &args).is_none(), "only once");
        assert!(!stream.is_too_long);
        // A runaway answer is cut off: nothing more is kept, and step 1 is no longer looked for.
        let mut runaway = PlanStream::default();
        let filler = "x".repeat(1024);
        for _ in 0..64 {
            assert!(runaway.push(&filler, &args).is_none());
        }
        assert!(!runaway.is_too_long && runaway.text.len() == MAX_PLAN_BYTES, "exactly the limit is kept");
        assert!(runaway.push("}", &args).is_none());
        assert!(runaway.is_too_long && runaway.text.len() == MAX_PLAN_BYTES);
        assert!(runaway.push(r#"{"steps": [{"say": "Go.", "blocks": []}"#, &args).is_none());
    }

    #[test]
    fn a_slow_board_is_still_drawing_but_a_stop_or_a_closed_board_is_not() {
        let reply =
            |is_ok, blocks| PageReply { id: 1, is_ok, error: None, blocks, steps: 1, first_stroke_ms: None };
        let outcome = |text: &str, reply| Outcome { text: text.to_owned(), reply };
        assert_eq!(step_drawing(&outcome("x", Some(reply(true, vec![])))), StepDrawing::Drawn);
        assert_eq!(
            step_drawing(&outcome("x", Some(reply(false, vec![BlockOutcome::Drawn])))),
            StepDrawing::Drawn
        );
        assert_eq!(step_drawing(&outcome("x", Some(reply(false, vec![])))), StepDrawing::Failed);
        assert_eq!(step_drawing(&outcome(osd_board::state::NO_ANSWER, None)), StepDrawing::StillDrawing);
        assert_eq!(step_drawing(&outcome(osd_board::state::STOPPED, None)), StepDrawing::Failed);
        assert_eq!(
            step_drawing(&outcome("The board is not open: call `open` with a title first.", None)),
            StepDrawing::Failed
        );
    }

    #[test]
    fn the_planner_stream_outlasts_the_lesson_deadline() {
        assert!(REST_TIMEOUT < osd_engine::locate::STREAM_TIMEOUT);
        assert!(PLANNER_TIMEOUT < REST_TIMEOUT);
    }
}
