//! `explain`: reads what is on the screen, pauses a playing YouTube video, has the planner
//! write a lesson and opens it on the board; then `board` `next` draws each planned step and
//! `board` `close` with `resume_video` plays the video again. `board` `frame` gets the video ready
//! the same way (ad skipped, video paused) before it captures a fresh frame.
//!
//! The order is set by what the person sees: the board comes up at once with the topic and
//! chalk dots thinking, moves around the video with the paused frame pinned once the screen
//! is read, and shows step 1 as soon as the lesson arrives.

mod ad_skip;
mod frame_step;

use super::{BOARD_WAIT, IS_SHUTTING_DOWN, Worker, protected_frontmost_app};
use crate::batch::{self, CallLog};
use crate::session_log;
use osd_board::layout::Rect;
use osd_board::lesson::{self, ExplainArgs, LessonRun, QuizTurn, ScreenContext, StepDrawing, VideoContext};
use osd_board::page::{BlockOutcome, PageReply};
use osd_board::{BoardCall, BoardHandle, LessonStage, Outcome};
use osd_board::{drill, notes};
use osd_capture::TextLevel;
use osd_capture::macos::ScreenCapturer;
use osd_command::{Command, Key, KeyChord, Modifiers};
use osd_engine::locate::LocateClient;
use osd_engine::realtime::ApiKey;
use osd_inspect::video::{self, FrontPage, PlayerState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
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
/// How long the whole screen read (page, capture, text on the frame) should hold the lesson
/// before the planner starts. The text on the frame is the part that can run late.
const SCREEN_READ_BUDGET: Duration = Duration::from_millis(2000);
/// The least and the most the text on the frame is waited for. A warm reader takes about
/// 70 to 130 ms on a frame; one that is late is left behind and its result dropped.
const MIN_TEXT_WAIT: Duration = Duration::from_millis(300);
const MAX_TEXT_WAIT: Duration = Duration::from_millis(1500);
/// How recently in the same turn the model may have pressed `k` itself for `explain` to take
/// that press as the pause for the lesson.
const OWN_PAUSE_WINDOW: Duration = Duration::from_secs(10);
/// How long the player may take to read before the model's own `k`; it delays the key.
const BEFORE_K_READ_BUDGET: Duration = Duration::from_millis(400);
/// How long one reading of the page may take while an ad is waited out.
const AD_READ_BUDGET: Duration = Duration::from_millis(700);
/// How long finding and pressing an ad's skip button may take.
const SKIP_PRESS_BUDGET: Duration = Duration::from_millis(1000);
/// How often a wait checks whether the person stopped.
const STOP_CHECK: Duration = Duration::from_millis(50);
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
    pub(super) provider: osd_engine::provider::Provider,
    pub(super) api_key: ApiKey,
    pub(super) model: String,
    /// The reasoning effort asked for, or `None` for a model that takes none.
    pub(super) effort: Option<String>,
    pub(super) meter: Arc<osd_engine::cost::Meter>,
    pub(super) client: LocateClient,
}

/// How long making the board's PDF may take, for each of its parts.
const PDF_WAIT: Duration = Duration::from_secs(5);

/// A board set aside under a closer look: its lesson, the rest of that lesson while it is
/// still being written, and the closer looks already left from it.
pub(super) struct Parked {
    run: Option<LessonRun>,
    rest: Option<PendingRest>,
    children: Vec<notes::NotesBoard>,
    /// When it was set aside: the rest of its lesson gets this much longer once it is back.
    parked_at: Instant,
}

/// What holds the text reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReaderJob {
    /// Loading the accurate model at session start. The first time in this app that is a
    /// compile of about half a minute, during which Vision holds every other read too, fast
    /// ones included (measured: a fast read started 0.5 s into the compile took 14.8 s, one
    /// started at 3 s took 9.4 s; both ended with the compile).
    WarmingUp,
    /// Reading a lesson's frame.
    Reading,
}

impl ReaderJob {
    /// How long the job may hold the reader before it is taken as hung and ignored.
    fn limit(self) -> Duration {
        match self {
            Self::WarmingUp => Duration::from_secs(120),
            Self::Reading => Duration::from_secs(20),
        }
    }
}

/// Who holds the reader, since when, and the claim's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReaderUse {
    job: ReaderJob,
    since: Instant,
    token: u64,
}

/// The reader's holder. One job at a time: a lesson that finds it held does not queue
/// behind it (Vision would make it wait), it goes on without the frame's text.
static READER: std::sync::Mutex<Option<ReaderUse>> = std::sync::Mutex::new(None);
static NEXT_READER_TOKEN: AtomicU64 = AtomicU64::new(1);

/// The job that keeps a new one from starting, or `None` when the reader is free. A job past
/// its [`ReaderJob::limit`] is taken as hung: it no longer blocks.
fn blocking_job(current: Option<ReaderUse>, now: Instant) -> Option<ReaderJob> {
    current
        .filter(|holder| now.saturating_duration_since(holder.since) <= holder.job.limit())
        .map(|holder| holder.job)
}

/// A claim on the reader; dropping it frees the reader, unless a later claim took over.
struct ReaderClaim(u64);

impl ReaderClaim {
    /// Claims the reader for `job`, or says which job holds it.
    fn take(job: ReaderJob) -> Result<Self, ReaderJob> {
        let mut holder = READER.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(busy) = blocking_job(*holder, Instant::now()) {
            return Err(busy);
        }
        let token = NEXT_READER_TOKEN.fetch_add(1, Ordering::SeqCst);
        *holder = Some(ReaderUse { job, since: Instant::now(), token });
        Ok(Self(token))
    }
}

impl Drop for ReaderClaim {
    fn drop(&mut self) {
        let mut holder = READER.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if holder.is_some_and(|current| current.token == self.0) {
            *holder = None;
        }
    }
}

/// Loads the accurate text reader on a thread of its own, so the first lesson does not wait
/// for it. The first time in this app it compiles a model (about half a minute); after that
/// macOS keeps the result and it takes a fraction of a second.
pub(super) fn warm_up_text_reader() {
    let Ok(claim) = ReaderClaim::take(ReaderJob::WarmingUp) else { return };
    let spawned = std::thread::Builder::new().name("text-warm-up".to_owned()).spawn(move || {
        let _claim = claim;
        match osd_capture::macos::warm_up_accurate_text() {
            Ok(took) => {
                session_log::record("lesson", &format!("text reader ready in {} ms", took.as_millis()))
            }
            Err(error) => tracing::warn!(%error, "the text reader could not be loaded"),
        }
    });
    // A thread that did not start dropped its claim with it.
    if let Err(error) = spawned {
        tracing::warn!(%error, "the text reader's warm-up could not start");
    }
}

/// The text on a captured frame, being read on its own thread.
struct PendingText {
    result: mpsc::Receiver<Result<Vec<osd_capture::TextLine>, String>>,
    level: TextLevel,
    started: Instant,
}

impl PendingText {
    /// Starts reading `jpeg`, unless the reader is held: by the warm-up (a first launch's
    /// compile, which would hold this read for its whole length) or by an earlier frame.
    fn start(jpeg: Vec<u8>) -> Option<Self> {
        let claim = match ReaderClaim::take(ReaderJob::Reading) {
            Ok(claim) => claim,
            Err(ReaderJob::WarmingUp) => {
                session_log::record(
                    "lesson",
                    "screen text left out while the text reader prepares (first launch only)",
                );
                return None;
            }
            Err(ReaderJob::Reading) => {
                session_log::record("lesson", "screen text left out: still reading an earlier frame");
                return None;
            }
        };
        let level = osd_capture::quick_text_level(osd_capture::macos::is_accurate_text_ready());
        let (sender, result) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("frame-text".to_owned()).spawn(move || {
            let _claim = claim;
            let read =
                osd_capture::macos::recognize_text_lines_at(&jpeg, level).map_err(|error| error.to_string());
            // The receiver is gone when the lesson went on without the text.
            let _ = sender.send(read);
        });
        if let Err(error) = spawned {
            // The claim went with the thread that did not start.
            tracing::warn!(%error, "the frame's text could not be read");
            return None;
        }
        Some(Self { result, level, started: Instant::now() })
    }

    /// The text, waiting for it as [`text_wait`] allows after `spent` on the screen read. A
    /// read that is late is dropped: the lesson is planned from the rest.
    fn collect(self, spent: Duration) -> Option<Vec<osd_capture::TextLine>> {
        self.collect_within(text_wait(spent))
    }

    /// The lines read, waiting up to `wait` for them.
    fn collect_within(self, wait: Duration) -> Option<Vec<osd_capture::TextLine>> {
        let read = self.result.recv_timeout(wait);
        let ms = self.started.elapsed().as_millis();
        match read {
            Ok(Ok(lines)) => {
                let text = joined_text(&lines);
                session_log::record(
                    "lesson",
                    &format!("screen text: {:?} in {ms} ms ({} chars)", self.level, text.chars().count()),
                );
                Some(lines)
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "the frame's text could not be read");
                session_log::record("lesson", &format!("screen text failed after {ms} ms"));
                None
            }
            Err(_) => {
                session_log::record("lesson", &format!("screen text not ready after {ms} ms: left out"));
                None
            }
        }
    }
}

/// The lines' texts, one per line.
fn joined_text(lines: &[osd_capture::TextLine]) -> String {
    lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n")
}

/// How long to wait for the frame's text once `spent` went on the rest of the screen read:
/// what is left of [`SCREEN_READ_BUDGET`], but never less than [`MIN_TEXT_WAIT`] (a warm read
/// fits) nor more than [`MAX_TEXT_WAIT`].
fn text_wait(spent: Duration) -> Duration {
    SCREEN_READ_BUDGET.saturating_sub(spent).clamp(MIN_TEXT_WAIT, MAX_TEXT_WAIT)
}

/// A plain `k` the model pressed itself: when, and in which turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct KeyPress {
    /// The turn the press was in.
    pub(super) turn: u64,
    /// When it was pressed.
    pub(super) at: Instant,
    /// Whether the YouTube player was playing just before, when that could be read.
    pub(super) was_playing: Option<bool>,
}

/// The model's last `k` once it pressed another: a second toggle in the same turn undoes the
/// first, so neither is a pause any more.
pub(super) fn after_k_press(last: Option<KeyPress>, press: KeyPress) -> Option<KeyPress> {
    if last.is_some_and(|last| last.turn == press.turn) { None } else { Some(press) }
}

/// True when `command` toggles a YouTube player: a plain `k` pressed an odd number of times
/// (a row that presses it twice leaves the player as it was).
pub(super) fn presses_play_pause(command: &Command) -> bool {
    let is_plain_k =
        |chord: &KeyChord| chord.key == Some(Key::Char('k')) && chord.modifiers == Modifiers::default();
    let presses = match command {
        Command::Press(chord) => u64::from(is_plain_k(chord)),
        Command::Keys { chords, times } => {
            (chords.iter().filter(|chord| is_plain_k(chord)).count() as u64).saturating_mul(u64::from(*times))
        }
        _ => 0,
    };
    presses % 2 == 1
}

/// What the model's own `k` press means for the lesson.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnPress {
    /// None in this turn just now.
    Absent,
    /// It pressed `k` on a playing video: it paused it.
    PausedIt,
    /// It pressed `k`, but the player was paused or unreadable before, so the press may have
    /// started the video.
    Unsure,
}

/// Reads the model's last `k` for a lesson in `turn`: it counts only in the same turn and
/// within [`OWN_PAUSE_WINDOW`].
fn own_press(last: Option<KeyPress>, turn: u64, now: Instant) -> OwnPress {
    match last {
        Some(press) if press.turn == turn && now.saturating_duration_since(press.at) <= OWN_PAUSE_WINDOW => {
            if press.was_playing == Some(true) {
                OwnPress::PausedIt
            } else {
                OwnPress::Unsure
            }
        }
        _ => OwnPress::Absent,
    }
}

/// The model's last `k` still worth reading once the page is ready: none when an ad was in
/// the player first, since that press went to the ad and the video after it is read afresh.
fn press_left_after_ad(last: Option<KeyPress>, had_ad: bool) -> Option<KeyPress> {
    if had_ad { None } else { last }
}

/// How long after the model's `k` the player is read again when that press is in doubt: its
/// label can lag the key for a moment.
const RECHECK_AFTER: Duration = Duration::from_millis(400);

/// How long to wait before reading the player again, `since_press` after the model's `k`.
fn recheck_wait(since_press: Duration) -> Duration {
    RECHECK_AFTER.saturating_sub(since_press)
}

/// What `explain` does about the video before the lesson.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PauseStep {
    /// Press `k` to pause it.
    Press,
    /// The model just pressed `k` itself: the video counts as paused for the lesson, and is
    /// not pressed again. The player can still read as playing for a moment after a press,
    /// and a second `k` would start it again.
    TakeOwnPause,
    /// The model pressed `k` but may have started the video: read the player again a moment
    /// later and pause it if it plays.
    Recheck,
    /// Nothing: not a video, already paused, unknown, or the focus is in a field.
    Leave,
}

/// Decides [`PauseStep`] from the page, the player and whether the model just pressed `k`.
fn pause_step(
    is_youtube: bool,
    is_playing: Option<bool>,
    focus_role: Option<&str>,
    own: OwnPress,
) -> PauseStep {
    if !is_youtube {
        return PauseStep::Leave;
    }
    match own {
        // A `k` typed into a field paused nothing, and another would be typed too.
        OwnPress::PausedIt | OwnPress::Unsure if is_typing_role(focus_role) => PauseStep::Leave,
        OwnPress::PausedIt => PauseStep::TakeOwnPause,
        OwnPress::Unsure => PauseStep::Recheck,
        OwnPress::Absent if should_press_k(true, is_playing, false, focus_role) => PauseStep::Press,
        OwnPress::Absent => PauseStep::Leave,
    }
}

/// Why the player could not be read again for a [`PauseStep::Recheck`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RereadMiss {
    /// The read failed or ran over its budget: the page is likely the same.
    Failed,
    /// Another page or app is in front now: the video's state is unknown there.
    Moved,
}

/// Decides [`PauseStep`] after a [`PauseStep::Recheck`], from the first read's `is_playing`
/// (made just after the model's `k`) and the read made a moment later.
///
/// Paused on the second read means the model's `k` left it paused: that pause is taken, so
/// `close` with `resume_video` can play it again. When the second read failed, the first
/// read decides; a first read of paused may only be the label lagging the key, so only a
/// playing video is pressed. After the page changed, nothing is pressed.
fn recheck_step(
    first_is_playing: Option<bool>,
    again: Result<Option<bool>, RereadMiss>,
    focus_role: Option<&str>,
) -> PauseStep {
    let press_if_playing = |is_playing: Option<bool>| {
        if should_press_k(true, is_playing, false, focus_role) { PauseStep::Press } else { PauseStep::Leave }
    };
    match again {
        Ok(Some(false)) => PauseStep::TakeOwnPause,
        Ok(is_playing) => press_if_playing(is_playing),
        Err(RereadMiss::Failed) => press_if_playing(first_is_playing),
        Err(RereadMiss::Moved) => PauseStep::Leave,
    }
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

/// What came of playing a paused video again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Replay {
    /// Its page is no longer in front: nothing was pressed.
    NotInFront,
    /// It already plays: nothing was pressed.
    AlreadyPlaying,
    /// `k` was pressed and it plays again.
    Played,
    /// `k` could not be pressed.
    CouldNotPress,
    /// Its player could not be read: nothing was pressed.
    Unreadable,
    /// Listening is asleep or paused: nothing was read or pressed.
    Quiet,
}

impl Replay {
    /// True when the video plays now.
    pub(super) fn is_playing(self) -> bool {
        matches!(self, Self::Played | Self::AlreadyPlaying)
    }

    /// The sentence for a `close` with `resume_video`.
    fn sentence(self) -> &'static str {
        match self {
            Self::NotInFront => "The video was not resumed: its page is no longer in front.",
            Self::AlreadyPlaying => "The video is already playing.",
            Self::Played => "The video plays again.",
            Self::CouldNotPress => "The video could not be resumed.",
            Self::Unreadable => {
                "The video was not resumed: its player could not be read, so the person can press play."
            }
            Self::Quiet => "The video was not resumed: listening is asleep or paused.",
        }
    }
}

/// True when the video `paused` for an earlier board still belongs to a new one: the front
/// page (`process_id` at `address`) is that same video and its player does not read as
/// playing. Another page, or a video the person played again, drops it. A player that cannot
/// be read keeps it: `close` with `resume_video` reads it again before pressing anything.
fn keeps_paused_video(
    paused: &PausedVideo,
    process_id: i32,
    address: Option<&str>,
    is_playing: Option<bool>,
) -> bool {
    paused.is_on(process_id, address) && is_playing != Some(true)
}

/// Where a kept frame came from, which decides when a later `frame` shows it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrameOrigin {
    /// `explain` captured it for the lesson: every `frame` step of that lesson shows it.
    Lesson,
    /// A `frame` captured it: only marks go onto it; a new `frame` step captures afresh.
    FrameBoard,
}

/// The frame `explain` (or a fresh `frame`) captured, and the lines of text read off it with
/// their boxes. It lives exactly as long as the board that shows it.
pub(super) struct PausedFrame {
    jpeg: Vec<u8>,
    /// `None` while the text has not been read (the read was skipped or came too late), so a
    /// `frame` reads it then; `Some` of an empty list when it was read and nothing was found.
    lines: Option<Vec<osd_capture::TextLine>>,
    origin: FrameOrigin,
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

impl PendingRest {
    /// The same wait, back from under a closer look that took `parked_for`: nobody waited on
    /// the planner meanwhile, so that time does not count against its deadline.
    fn unparked(mut self, parked_for: Duration) -> Self {
        self.deadline = self.deadline.checked_add(parked_for).unwrap_or(self.deadline);
        self
    }
}

/// The result when the board did not say what it holds in time, so a closer look was not
/// opened. The lesson on it is left as it is rather than replaced.
const BOARD_BUSY: &str = "Not done: the board is busy and did not answer in time, so the closer look was not \
     opened and the lesson is unchanged. Try `explain` with `about` again in a moment.";

/// What the board holds says about an `explain` with `about`: its title when a board is open
/// to look closer at, `None` when no board is open (a new lesson starts instead), or the
/// result for the model when the board did not answer.
fn closer_look_base(contents: Option<osd_board::state::BoardContents>) -> Result<Option<String>, String> {
    match contents {
        None => Err(BOARD_BUSY.to_owned()),
        Some(contents) if contents.is_open => Ok(Some(contents.title)),
        Some(_) => Ok(None),
    }
}

/// What to do when a lesson step could not be drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterFailedStep {
    /// Leave the closer look for the lesson under it, which the board still holds.
    GoUp,
    /// Forget the lesson and every level under it: the board is gone or the person stopped.
    Forget,
}

/// A failed step in a closer look goes back up to its lesson; a failed step at the top, or
/// one stopped by the person, ends the lesson.
fn after_failed_step(is_closer_look: bool, board_text: &str) -> AfterFailedStep {
    if is_closer_look && board_text != osd_board::state::STOPPED {
        AfterFailedStep::GoUp
    } else {
        AfterFailedStep::Forget
    }
}

/// True when the board carried out a call, or did not answer in time (then it was sent and
/// is probably being carried out).
fn is_carried_out(outcome: &Outcome) -> bool {
    outcome.reply.as_ref().is_some_and(|reply| reply.is_ok) || outcome.text == osd_board::state::NO_ANSWER
}

/// The board step a lesson step just sent landed on: the page's count when it answered,
/// else `expected`, the count the board side expects once the step is drawn.
fn landed_on(outcome: &Outcome, expected: Option<usize>) -> Option<usize> {
    outcome.reply.as_ref().map(|reply| reply.steps).filter(|&steps| steps > 0).or(expected)
}

/// What was read off the screen for a lesson.
#[derive(Debug, Default)]
struct Screen {
    context: ScreenContext,
    /// Where the video is, in screen points.
    video: Option<Rect>,
    /// The paused frame (or the window), from this app's own capture.
    jpeg: Option<Vec<u8>>,
    /// Where the video is paused for this lesson: by this call, or kept from an earlier board
    /// on the same paused video.
    paused_at: Option<f64>,
    /// True when an ad still plays in the YouTube player after it was waited on: nothing
    /// else was read, and the video was not paused.
    is_ad_playing: bool,
}

/// What came of an ad in the way of the video.
enum AdOutcome {
    /// The ad is gone: the page read afterwards.
    Gone(FrontPage),
    /// It still plays after the wait.
    StillPlaying,
    /// The person stopped, or the session is ending.
    Stopped,
}

/// What came of getting the front video ready for a picture.
pub(super) enum VideoReady {
    /// No ad is in the way: the page as read, with the video paused when it played.
    Ready(Box<ReadyPage>),
    /// An ad still plays after the wait: nothing was pressed on the video or captured.
    AdPlaying,
    /// The person stopped, or the session is ending.
    Stopped,
}

/// The front page once an ad is out of the way, and what was done about its video.
pub(super) struct ReadyPage {
    page: FrontPage,
    /// How long reading the page (and waiting out an ad) took, in milliseconds.
    page_ms: u128,
    is_youtube: bool,
    player: PlayerState,
    /// Where the video was paused, when this call paused it (or took the model's own `k`).
    paused_at: Option<f64>,
    /// True when the video was paused for an earlier board and that pause was kept for this
    /// one (see [`keeps_paused_video`]).
    is_pause_kept: bool,
    own: OwnPress,
    step: PauseStep,
}

impl ReadyPage {
    /// What is worth logging about the page and the pause.
    fn summary(&self) -> String {
        format!(
            "page {} ms ({} items{}), youtube {}, playing {:?}, model's k {:?}, pause {:?}{}",
            self.page_ms,
            self.page.items.len(),
            if self.page.is_partial { ", partial" } else { "" },
            self.is_youtube,
            self.player.is_playing,
            self.own,
            self.step,
            if self.is_pause_kept { ", earlier pause kept" } else { "" },
        )
    }

    /// Where the video is paused for the board: where this call paused it, or where it stands
    /// when an earlier pause was kept (when the player says).
    pub(super) fn paused_time(&self) -> Option<f64> {
        self.paused_at.or(if self.is_pause_kept { self.player.time_s } else { None })
    }
}

/// The front page, or an empty one when it cannot be read.
fn read_page_for_lesson(budget: Duration) -> FrontPage {
    osd_inspect::macos::read_front_page(budget).unwrap_or_else(|error| {
        tracing::warn!(%error, "the front page could not be read for a lesson");
        FrontPage::default()
    })
}

/// What `page` shows of an ad in its player: nothing unless it is a YouTube video page.
fn ad_on(page: &FrontPage) -> video::AdState {
    if page.address.as_deref().is_some_and(video::is_youtube_video) {
        video::read_ad(&page.items, player_frame_on(page))
    } else {
        video::AdState::default()
    }
}

/// Where `page`'s player is on the screen, when its progress bar shows it.
fn player_frame_on(page: &FrontPage) -> Option<osd_inspect::Frame> {
    video::player_of(&page.items, page.window_frame)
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
        screen_text: usable_text(screen_text),
    }
}

/// The frame's text for the planner, or `None` when it is blank.
fn usable_text(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.trim().is_empty())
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
        // What already came is taken before the deadline is checked: a lesson that arrived
        // while nobody waited (under a closer look, between turns) is not thrown away.
        match events.try_recv() {
            Ok(event) => return Ok(event),
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err("the planner stopped unexpectedly".to_owned());
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return Err("it took too long".to_owned());
        }
        match events.recv_timeout(Duration::from_millis(50).min(deadline - now)) {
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
        // The tool stays offered whatever the mode (a session's tools are set when it starts),
        // so the mode is kept here.
        if self.shared.tutor_mode.get() == osd_engine::tutor_mode::TutorMode::Off {
            session_log::record("lesson", "refused: tutor mode is off");
            return osd_engine::tutor_mode::TutorMode::OFF_RESULT.to_owned();
        }
        let mut args = match lesson::parse_explain(arguments) {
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
        // `about` while a planned lesson is on the board opens a closer look at that part
        // over it; anything else starts a new lesson.
        let closer_look = match self.open_closer_look(board, &mut args, since) {
            Ok(closer_look) => closer_look,
            Err(reason) => return reason,
        };
        let is_drill = closer_look.is_some();
        let title = closer_look.unwrap_or_else(|| lesson::thinking_title(&args.topic));
        // A video paused for an earlier board is this lesson's only while it stays paused on
        // the same page: `read_screen` keeps it then (or records this lesson's own pause);
        // otherwise, and when the screen is not read, it is dropped.
        let earlier_pause = if is_drill { None } else { self.paused_video.borrow_mut().take() };
        if !is_drill {
            self.forget_lesson();
            // On the screen at once, before anything slow: the person sees their request taken.
            let thinking = LessonStage { is_thinking: true, ..LessonStage::default() };
            board.call_staged(
                BoardCall::Open { title: title.clone(), blocks: vec![] },
                Some(thinking),
                since,
                BOARD_WAIT,
            );
        }
        let board_up_ms = started.elapsed().as_millis();

        let read_started = Instant::now();
        // A closer look keeps the board where it is: the screen under it is the same.
        let (mut screen, text) = if args.use_screen && !is_drill {
            self.read_screen(turn, capturer, earlier_pause)
        } else {
            (Screen::default(), None)
        };
        let stage = LessonStage { video: screen.video, pin_jpeg: screen.jpeg.clone(), is_thinking: false };
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            self.abandon_lesson(board, is_drill, since);
            return batch::INTERRUPTED.to_owned();
        }
        // A lesson about an ad helps nobody: the thinking board goes and the video stays as it was.
        if screen.is_ad_playing {
            session_log::record("lesson", "ad playing, no lesson");
            self.abandon_lesson(board, is_drill, since);
            return ad_skip::still_playing_result();
        }
        if !is_drill && (screen.video.is_some() || screen.jpeg.is_some()) {
            // The board moves around the video and pins the frame while the lesson is written.
            let placed = LessonStage { is_thinking: true, ..stage.clone() };
            board.call_staged(
                BoardCall::Open { title: title.clone(), blocks: vec![] },
                Some(placed),
                since,
                BOARD_WAIT,
            );
        }
        // The frame's text was being read while the board moved; it is waited for only as
        // long as the screen read's budget allows.
        let lines = text.and_then(|text| text.collect(read_started.elapsed()));
        screen.context.screen_text = usable_text(lines.as_deref().map(joined_text));
        let read_ms = started.elapsed().as_millis();
        // A stop while the board moved or the text was read: no paid request goes out.
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            self.abandon_lesson(board, is_drill, since);
            return batch::INTERRUPTED.to_owned();
        }
        // Kept for `board` `frame`, which shows this frame large and points at its text. A
        // closer look reads nothing new: the lesson's frame stays.
        if !is_drill {
            *self.paused_frame.borrow_mut() =
                screen.jpeg.clone().map(|jpeg| PausedFrame { jpeg, lines, origin: FrameOrigin::Lesson });
        }

        let events = self.start_planner(planner, &args, &screen);
        let planner_started = Instant::now();
        let first = wait_for_plan(&events, planner_started + PLANNER_TIMEOUT, &|| self.is_interrupted(turn));
        let planner_ms = planner_started.elapsed().as_millis();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            self.abandon_lesson(board, is_drill, since);
            return batch::INTERRUPTED.to_owned();
        }
        // The video a closer look's lesson came from belongs to the lesson underneath.
        let has_paused_video = !is_drill && self.paused_video.borrow().is_some();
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
                if is_drill {
                    // An empty closer look helps nobody: the lesson underneath comes back.
                    self.abandon_lesson(board, true, since);
                    return format!(
                        "The closer look could not be prepared ({reason}); the lesson is back on the board. \
                         Explain that part yourself in a few sentences, then go on with `next`."
                    );
                }
                // The dots stop; the topic stays as the title for the model to teach under.
                board.call_staged(BoardCall::Open { title, blocks: vec![] }, Some(stage), since, BOARD_WAIT);
                return lesson::fallback_result(&reason, has_paused_video);
            }
        };
        let run = if is_drill { run.as_closer_look() } else { run };
        for repair in &repairs {
            session_log::record("lesson", &format!("repaired: {repair}"));
        }
        let lesson = run.lesson();
        let outcome = if is_drill {
            draw_planned(board, BoardCall::Add { blocks: lesson.steps[0].blocks.clone() }, None, since)
        } else {
            let first =
                BoardCall::Open { title: lesson.title.clone(), blocks: lesson.steps[0].blocks.clone() };
            draw_planned(board, first, Some(stage), since)
        };
        let drawing = step_drawing(&outcome);
        let step_one_ms = started.elapsed().as_millis();
        session_log::record(
            "lesson",
            &format!(
                "\"{}\" (depth {}, {}{}): board up {board_up_ms} ms, screen read {read_ms} ms, planner to step 1 {planner_ms} ms, step 1 drawn {step_one_ms} ms; {}",
                lesson.title,
                args.depth.word(),
                if is_drill { "closer look, " } else { "" },
                if run.is_complete() {
                    format!("{} steps", run.total())
                } else {
                    "the rest still coming".to_owned()
                },
                outcome.text
            ),
        );
        if drawing == StepDrawing::Failed {
            return self.give_up_failed_step(board, is_drill, &outcome.text, since);
        }
        let mut result = lesson::explain_result(&run, drawing, &outcome.text, screen.paused_at);
        if is_drill {
            result = format!(
                "This is a closer look over the lesson, which waits under it: `board` `up` returns to it.\n{result}"
            );
        }
        if !run.is_complete() {
            *self.lesson_rest.borrow_mut() =
                Some(PendingRest { events, args, deadline: planner_started + REST_TIMEOUT });
        }
        *self.lesson.borrow_mut() = Some(run);
        result
    }

    /// For an `explain` with `about` while a planned lesson is on the board: sets the lesson
    /// aside and opens a child board for the closer look, titled with the way down to it.
    /// Gives that title, or `None` when this is not a closer look (no `about`, no lesson, or
    /// a closed board), so a new lesson starts instead.
    ///
    /// # Errors
    /// Returns the result for the model when the closer look cannot be opened.
    fn open_closer_look(
        &self,
        board: &BoardHandle,
        args: &mut ExplainArgs,
        since: osd_board::state::Generation,
    ) -> Result<Option<String>, String> {
        let Some(about) = args.about.clone() else { return Ok(None) };
        let Some(parent) = self.lesson.borrow().as_ref().map(|run| run.lesson().title.clone()) else {
            return Ok(None);
        };
        let Some(board_title) = closer_look_base(board.contents(BOARD_WAIT))? else {
            return Ok(None);
        };
        let parked = Parked {
            run: self.lesson.borrow_mut().take(),
            rest: self.lesson_rest.borrow_mut().take(),
            children: std::mem::take(&mut *self.closer_looks.borrow_mut()),
            parked_at: Instant::now(),
        };
        if let Err((parked, reason)) = self.drill.borrow_mut().push(parked) {
            self.unpark(parked);
            return Err(reason);
        }
        let title = drill::breadcrumb(&board_title, &about);
        let outcome = board.call_unless_stopped(
            BoardCall::Drill { title: title.clone(), is_thinking: true },
            since,
            BOARD_WAIT,
        );
        // No answer in time means the page is slow, not that the board is not there.
        let is_open = outcome.reply.as_ref().is_some_and(|reply| reply.is_ok)
            || outcome.text == osd_board::state::NO_ANSWER;
        if !is_open {
            if let Some(parked) = self.drill.borrow_mut().pop() {
                self.unpark(parked);
            }
            session_log::record("lesson", &format!("closer look not opened: {}", outcome.text));
            return Err(format!("The closer look could not be opened: {}", outcome.text));
        }
        session_log::record("lesson", &format!("closer look {} deep", self.drill.borrow().depth()));
        args.parent_title = Some(parent);
        Ok(Some(title))
    }

    /// Gives up a lesson being prepared: a closer look goes back up to the lesson under it, a
    /// new lesson's board is closed.
    fn abandon_lesson(&self, board: &BoardHandle, is_drill: bool, since: osd_board::state::Generation) {
        if !is_drill {
            // The frame belongs to the lesson given up; a closer look's lesson keeps its own.
            *self.paused_frame.borrow_mut() = None;
            board.call_unless_stopped(BoardCall::Close, since, BOARD_WAIT);
            return;
        }
        board.call_unless_stopped(BoardCall::Up, since, BOARD_WAIT);
        if let Some(parked) = self.drill.borrow_mut().pop() {
            self.unpark(parked);
        }
    }

    /// Makes a level set aside the current one again.
    fn unpark(&self, parked: Parked) {
        let parked_for = parked.parked_at.elapsed();
        *self.lesson.borrow_mut() = parked.run;
        *self.lesson_rest.borrow_mut() = parked.rest.map(|rest| rest.unparked(parked_for));
        *self.closer_looks.borrow_mut() = parked.children;
    }

    /// After a lesson step could not be drawn: a closer look is given up and the board goes
    /// back up to the lesson under it, which the page still holds; otherwise the lesson ends.
    /// Gives the result for the model.
    fn give_up_failed_step(
        &self,
        board: &BoardHandle,
        is_closer_look: bool,
        board_text: &str,
        since: osd_board::state::Generation,
    ) -> String {
        if after_failed_step(is_closer_look, board_text) == AfterFailedStep::GoUp {
            let up = board.call_unless_stopped(BoardCall::Up, since, BOARD_WAIT);
            session_log::record("lesson", &format!("closer look given up, up: {}", up.text));
            if is_carried_out(&up) {
                if let Some(parked) = self.drill.borrow_mut().pop() {
                    self.unpark(parked);
                }
                return lesson::closer_look_failed_result(board_text, self.lesson.borrow().as_ref());
            }
        }
        // The board was closed or stopped under the lesson: there is nothing to go on with.
        self.forget_lesson();
        lesson::step_failed_result(board_text)
    }

    /// Leaves a closer look for `board` `up` (or a `back` past its first step): the board
    /// and the lesson it came from come back as they were.
    pub(super) fn go_up(&self, board: &BoardHandle, turn: u64) -> String {
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        if !self.drill.borrow().is_deeper() {
            return "This board is not a closer look, so there is no board to go up to.".to_owned();
        }
        // The closer look's notes are kept with the board it came from, for `save`.
        let contents = board.contents(BOARD_WAIT).unwrap_or_default();
        let outcome = board.call_unless_stopped(BoardCall::Up, since, BOARD_WAIT);
        let is_up = outcome.reply.as_ref().is_some_and(|reply| reply.is_ok)
            || outcome.text == osd_board::state::NO_ANSWER;
        session_log::record("board", &format!("up: {}", outcome.text));
        if !is_up {
            if outcome.reply.is_none() && outcome.text != osd_board::state::STOPPED {
                // The board no longer has the levels this side remembers (a stop, a reload).
                self.forget_lesson();
            }
            return outcome.text;
        }
        let child = notes::notes_of(
            self.lesson.borrow().as_ref(),
            &contents.title,
            &contents.steps,
            std::mem::take(&mut *self.closer_looks.borrow_mut()),
        );
        let Some(parked) = self.drill.borrow_mut().pop() else { return outcome.text };
        self.unpark(parked);
        self.closer_looks.borrow_mut().push(child);
        let note = lesson::up_note(self.lesson.borrow().as_ref());
        lesson::add_directions(&outcome.text, &note)
    }

    /// `board` `back` and `clear` with a lesson: the lesson steps back with the board, and a
    /// `back` on a closer look with no steps left goes up instead.
    pub(super) fn step_back(&self, board: &BoardHandle, call: BoardCall, turn: u64) -> String {
        let is_back = matches!(call, BoardCall::Back);
        let has_no_lesson_steps = self.lesson.borrow().as_ref().is_none_or(|run| run.drawn() == 0);
        if is_back && has_no_lesson_steps && self.drill.borrow().is_deeper() {
            let has_steps = board.contents(BOARD_WAIT).is_some_and(|contents| !contents.steps.is_empty());
            if !has_steps {
                return self.go_up(board, turn);
            }
        }
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let outcome = board.call_unless_stopped(call, since, BOARD_WAIT);
        session_log::record(
            "board",
            &format!("{}: {}", if is_back { "back" } else { "clear" }, outcome.text),
        );
        let Some(reply) = outcome.reply.as_ref().filter(|reply| reply.is_ok) else { return outcome.text };
        let mut slot = self.lesson.borrow_mut();
        let Some(run) = slot.as_mut() else { return outcome.text };
        run.sync_to_board(reply.steps);
        lesson::add_directions(&outcome.text, &lesson::back_note(run))
    }

    /// `board` `again`: the current lesson step's line once more, with the step highlighted.
    pub(super) fn repeat_step(&self, board: &BoardHandle, turn: u64) -> String {
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let slot = self.lesson.borrow();
        let Some(run) = slot.as_ref() else { return lesson::NO_LESSON.to_owned() };
        // The board step it is on: steps of the model's own may sit between lesson steps.
        if let Some(step) = run.current_board_step() {
            board.call_unless_stopped(BoardCall::Focus { step }, since, BOARD_WAIT);
        }
        lesson::again_result(run)
    }

    /// `board` `quiz`: the lesson's next check question on the board, or with `answer_shown`
    /// the current question's short answer.
    pub(super) fn quiz(&self, board: &BoardHandle, answer_shown: bool, turn: u64) -> String {
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let mut slot = self.lesson.borrow_mut();
        let Some(run) = slot.as_mut() else { return lesson::NO_LESSON.to_owned() };
        // The questions come with the whole lesson.
        if !run.is_complete() {
            match self.rest_of_lesson(turn) {
                Ok(full) => run.complete(full),
                Err(reason) if reason == batch::INTERRUPTED => return reason,
                Err(reason) => {
                    session_log::record("lesson", &format!("the rest did not come: {reason}"));
                    run.give_up();
                }
            }
        }
        let lesson = run.lesson();
        let total = lesson.questions.len();
        if answer_shown {
            let Some(number) = run.quiz().asked().checked_sub(1).map(|index| index + 1) else {
                return lesson::quiz_over_result(run, None);
            };
            let Some(answer) = lesson.answer(number - 1).map(str::to_owned) else {
                return "This question has no short answer: give one yourself in a sentence.".to_owned();
            };
            let question = lesson.questions[number - 1].clone();
            let call = BoardCall::Quiz { number, total, question, answer: Some(answer) };
            let outcome = board.call_unless_stopped(call, since, BOARD_WAIT);
            session_log::record("lesson", &format!("quiz answer {number}: {}", outcome.text));
            let drawing = step_drawing(&outcome);
            if drawing != StepDrawing::Failed {
                run.quiz_reveal();
            }
            return lesson::quiz_answer_result(run, number, drawing);
        }
        match run.quiz_next() {
            QuizTurn::Question(number) => {
                let question = run.lesson().questions[number - 1].clone();
                let call = BoardCall::Quiz { number, total, question, answer: None };
                let outcome = board.call_unless_stopped(call, since, BOARD_WAIT);
                session_log::record("lesson", &format!("quiz question {number}: {}", outcome.text));
                lesson::quiz_question_result(run, number, step_drawing(&outcome))
            }
            turn => lesson::quiz_over_result(run, Some(turn)),
        }
    }

    /// `board` `point`: what is under the person's pointer, circled on the board.
    pub(super) fn point(&self, board: &BoardHandle, turn: u64) -> String {
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let outcome = board.point(since, BOARD_WAIT);
        session_log::record("board", &format!("point: {}", outcome.text));
        let is_on_something = outcome.reply.as_ref().is_some_and(|reply| reply.hit.is_some());
        if is_on_something && self.planner.is_some() {
            return lesson::add_directions(
                &outcome.text,
                "Answer about it in a sentence or two; for a closer look on the board, call `explain` with `about` set to what the pointer is on.",
            );
        }
        outcome.text
    }

    /// `board` `save`: the lesson, its closer looks and the board's steps as `notes.md`, with a
    /// PDF of the board, in a new folder under `~/Documents/OpenSkyDrive Notes`.
    pub(super) fn save_notes(&self, board: &BoardHandle, turn: u64) -> String {
        let since = board.generation();
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let Some(contents) = board.contents(BOARD_WAIT) else {
            return "The board did not answer in time; nothing was saved.".to_owned();
        };
        if !contents.is_open {
            return "The board is not open: there is nothing to save.".to_owned();
        }
        let notes = self.notes_tree(&contents);
        let date = osd_board::save::today();
        let markdown = notes::markdown(&notes, &date);
        let pdf = match board.export_pdf(since, PDF_WAIT) {
            Ok(pdf) => Some(pdf),
            Err(reason) => {
                session_log::record("notes", &format!("no PDF: {reason}"));
                None
            }
        };
        if self.is_stale(turn) || IS_SHUTTING_DOWN.load(Ordering::SeqCst) {
            return batch::INTERRUPTED.to_owned();
        }
        let Some(home) =
            std::env::var_os("HOME").filter(|home| !home.is_empty()).map(std::path::PathBuf::from)
        else {
            return "Not saved: the home folder is not known.".to_owned();
        };
        let root = osd_board::save::notes_root(&home);
        let base = notes::folder_name(&date, &notes.title);
        match osd_board::save::save(&root, &base, &markdown, pdf.as_deref()) {
            Ok(saved) => {
                session_log::record(
                    "notes",
                    &format!(
                        "saved {} ({} bytes of notes, PDF {})",
                        saved.folder.display(),
                        markdown.len(),
                        saved.has_pdf
                    ),
                );
                let what = if saved.has_pdf {
                    "notes and a PDF of the board"
                } else {
                    "notes (the PDF could not be made)"
                };
                // The folder's name comes from the lesson's title: content, not a direction.
                lesson::with_content_text(
                    format!("Saved the {what} in the folder given as `folder`. Tell them where to find it."),
                    &[("folder", &saved.folder.display().to_string())],
                )
            }
            Err(reason) => {
                session_log::record("notes", &format!("not saved: {reason}"));
                format!("Not saved: {reason}.")
            }
        }
    }

    /// The notes of the whole board: the top board with the closer looks opened from it, the
    /// current one and those left before, nested where they were opened.
    fn notes_tree(&self, contents: &osd_board::state::BoardContents) -> notes::NotesBoard {
        let mut current = notes::notes_of(
            self.lesson.borrow().as_ref(),
            &contents.title,
            &contents.steps,
            self.closer_looks.borrow().clone(),
        );
        let drill = self.drill.borrow();
        // The board's levels and this side's should match; when they do not (after a reload),
        // the deepest ones are paired and the rest are left out.
        for (parked, (title, steps)) in drill.parked().iter().rev().zip(contents.parents.iter().rev()) {
            let mut children = parked.children.clone();
            children.push(current);
            current = notes::notes_of(parked.run.as_ref(), title, steps, children);
        }
        current
    }

    /// Forgets the planned lesson, the rest of it if it is still being written, and every
    /// level set aside under closer looks, and the frame the lesson captured: the board is
    /// replaced or gone.
    pub(super) fn forget_lesson(&self) {
        *self.paused_frame.borrow_mut() = None;
        *self.lesson.borrow_mut() = None;
        *self.lesson_rest.borrow_mut() = None;
        self.drill.borrow_mut().clear();
        self.closer_looks.borrow_mut().clear();
    }

    /// The reminder for a `board` `add` of the model's own while a lesson has steps left
    /// (see [`lesson::own_step_note`]); `None` with no lesson or none left.
    pub(super) fn own_step_note(&self) -> Option<&'static str> {
        self.lesson.borrow().as_ref().and_then(lesson::own_step_note)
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
            session_log::record("lesson", &format!("step {number} not drawn: {}", outcome.text));
            let is_closer_look = run.is_closer_look();
            drop(slot);
            return self.give_up_failed_step(board, is_closer_look, &outcome.text, since);
        }
        // A step still being drawn was sent and counts on the board, so the lesson goes on.
        // Where it landed is recorded: the model may have added steps of its own before it.
        let expected = if outcome.reply.is_none() {
            board.contents(BOARD_WAIT).map(|contents| contents.steps.len())
        } else {
            None
        };
        match landed_on(&outcome, expected) {
            Some(board_step) => run.advance_to(board_step),
            None => run.advance(),
        }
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
        // Also drops the lesson's frame: the next `frame` shows the screen as it is then.
        self.forget_lesson();
        // Taken either way: once the board is closed, a later resume must not play a video
        // paused for this lesson.
        let paused = self.paused_video.borrow_mut().take();
        if !resume_video {
            return None;
        }
        let Some(paused) = paused else {
            return Some("No video was paused for this board.".to_owned());
        };
        Some(self.play_paused_video(&paused, turn, capturer).sentence().to_owned())
    }

    /// Plays the `paused` video again with `k`, only when its page is still in front and its
    /// player reads as paused; see [`Replay`] for what came of it.
    pub(super) fn play_paused_video(
        &self,
        paused: &PausedVideo,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
    ) -> Replay {
        // Asleep or paused, the page is not read and no key is pressed.
        if self.shared.is_quiet() {
            session_log::record("lesson", "video not resumed: asleep or paused");
            return Replay::Quiet;
        }
        let page = osd_inspect::macos::read_front_page(RESUME_READ_BUDGET).ok();
        let is_same_video =
            page.as_ref().is_some_and(|page| paused.is_on(page.process_id, page.address.as_deref()));
        if !is_same_video {
            session_log::record("lesson", "video not resumed: its page is no longer in front");
            return Replay::NotInFront;
        }
        let is_playing =
            page.as_ref().map(|page| video::read_player(&page.items, page.window_frame).is_playing);
        let focus = osd_inspect::macos::focused_role().ok().flatten();
        match is_playing.flatten() {
            Some(true) => Replay::AlreadyPlaying,
            Some(false) if should_press_k(true, Some(false), true, focus.as_deref()) => {
                if self.press_k(turn, capturer) {
                    session_log::record("lesson", "video resumed");
                    Replay::Played
                } else {
                    Replay::CouldNotPress
                }
            }
            _ => Replay::Unreadable,
        }
    }

    /// Reads the front window, pauses a playing YouTube video, captures the frame and starts
    /// reading its text, which comes back to collect. What cannot be read is left out; a
    /// protected app is not read at all. `earlier_pause` is a video paused for an earlier
    /// board, kept when it is still paused in front (see [`Self::ready_video`]).
    fn read_screen(
        &self,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
        earlier_pause: Option<PausedVideo>,
    ) -> (Screen, Option<PendingText>) {
        if self.shared.is_quiet() || protected_frontmost_app().is_some() {
            return (Screen::default(), None);
        }
        let started = Instant::now();
        let ready = match self.ready_video(turn, capturer, "lesson", earlier_pause) {
            VideoReady::Ready(ready) => ready,
            VideoReady::AdPlaying => return (Screen { is_ad_playing: true, ..Screen::default() }, None),
            VideoReady::Stopped => return (Screen::default(), None),
        };
        let area = ready.player.player.or(ready.page.window_frame);
        let jpeg = area.and_then(|area| self.capture_area(area, capturer));
        let capture_ms = started.elapsed().as_millis();
        let text = jpeg.clone().and_then(PendingText::start);
        session_log::record(
            "lesson",
            &format!(
                "screen: {}, transcript {} lines, capture {} ms",
                ready.summary(),
                ready.player.transcript.len(),
                capture_ms.saturating_sub(ready.page_ms),
            ),
        );
        let context = screen_context(&ready.page, &ready.player, ready.is_youtube, None);
        let screen = Screen {
            context,
            video: ready.player.player.map(rect_of),
            jpeg,
            paused_at: ready.paused_time(),
            is_ad_playing: false,
        };
        (screen, text)
    }

    /// Reads the front page and gets a YouTube video on it ready for a picture: an ad in its
    /// player is skipped or waited out (see [`Self::wait_out_ad`]), then a playing video is
    /// paused, taking the model's own `k` into account, and recorded so `board` `close` with
    /// `resume_video` can play it again. Nothing is pressed off a YouTube video page. `tag`
    /// is the session log's heading for what is recorded.
    ///
    /// `earlier_pause`, given for a new board, is a video paused for an earlier one (already
    /// taken out of the record): it is recorded again when the page is still that video and
    /// it is still paused ([`keeps_paused_video`]), and dropped otherwise, so a later `close`
    /// with `resume_video` can play it. `None` leaves the record as it is.
    pub(super) fn ready_video(
        &self,
        turn: u64,
        capturer: &mut Option<ScreenCapturer>,
        tag: &str,
        earlier_pause: Option<PausedVideo>,
    ) -> VideoReady {
        let started = Instant::now();
        let mut page = read_page_for_lesson(PAGE_READ_BUDGET);
        let mut page_ms = started.elapsed().as_millis();
        // Decided before any press: an ad is neither paused nor captured. It is skipped or
        // waited out first, so the picture is of the video.
        let ad = ad_on(&page);
        if ad.is_playing {
            session_log::record(
                tag,
                &format!(
                    "screen: page {page_ms} ms ({} items), youtube true, ad playing, skip button {}",
                    page.items.len(),
                    ad.has_skip_button
                ),
            );
            match self.wait_out_ad(turn, ad, player_frame_on(&page), tag) {
                AdOutcome::Gone(fresh) => {
                    page = fresh;
                    page_ms = started.elapsed().as_millis();
                }
                AdOutcome::StillPlaying => return VideoReady::AdPlaying,
                AdOutcome::Stopped => return VideoReady::Stopped,
            }
        }
        let address = page.address.clone().unwrap_or_default();
        let is_youtube = video::is_youtube_video(&address);
        let player = if is_youtube {
            video::read_player(&page.items, page.window_frame)
        } else {
            PlayerState::default()
        };
        let kept_pause = earlier_pause.filter(|earlier| {
            keeps_paused_video(earlier, page.process_id, page.address.as_deref(), player.is_playing)
        });
        let is_pause_kept = kept_pause.is_some();
        if kept_pause.is_some() {
            *self.paused_video.borrow_mut() = kept_pause;
        }
        let mut paused_at = None;
        // Taken either way: a press the model made is used for this picture at most.
        let last_press = press_left_after_ad(self.last_k_press.take(), ad.is_playing);
        let focus = if is_youtube { osd_inspect::macos::focused_role().ok().flatten() } else { None };
        let own = own_press(last_press, turn, Instant::now());
        let mut step = pause_step(is_youtube, player.is_playing, focus.as_deref(), own);
        let mut time_s = player.time_s;
        if step == PauseStep::Recheck {
            let since_press = last_press.map_or(RECHECK_AFTER, |press| press.at.elapsed());
            std::thread::sleep(recheck_wait(since_press));
            let again = self.player_on(page.process_id, &address);
            match &again {
                Ok(player) => time_s = player.time_s.or(time_s),
                Err(RereadMiss::Failed) => {
                    session_log::record(tag, "the player could not be read again: the first read decides");
                }
                Err(RereadMiss::Moved) => {
                    session_log::record(
                        tag,
                        "the page changed before the recheck: the video's state is unknown",
                    );
                }
            }
            let is_playing = again.as_ref().map(|player| player.is_playing).map_err(|miss| *miss);
            step = recheck_step(player.is_playing, is_playing, focus.as_deref());
        }
        let is_paused_by_us = match step {
            PauseStep::Press => self.press_k(turn, capturer),
            PauseStep::TakeOwnPause => true,
            PauseStep::Recheck | PauseStep::Leave => false,
        };
        if is_paused_by_us {
            *self.paused_video.borrow_mut() = Some(PausedVideo { process_id: page.process_id, address });
            paused_at = Some(time_s.unwrap_or_default());
        }
        VideoReady::Ready(Box::new(ReadyPage {
            page,
            page_ms,
            is_youtube,
            player,
            paused_at,
            is_pause_kept,
            own,
            step,
        }))
    }

    /// Skips the YouTube ad read as `ad` when it shows a skip button, else waits for the
    /// button or the ad's end, reading the page again between steps; see [`ad_skip`]. Nothing
    /// is pressed once the person stops, in a protected app, or off a YouTube video page.
    fn wait_out_ad(
        &self,
        turn: u64,
        mut ad: video::AdState,
        mut player: Option<osd_inspect::Frame>,
        tag: &str,
    ) -> AdOutcome {
        let started = Instant::now();
        let mut skipper = ad_skip::AdSkipper::default();
        loop {
            if self.is_interrupted(turn) {
                return AdOutcome::Stopped;
            }
            match skipper.next(ad, started.elapsed()) {
                ad_skip::AdAction::Proceed => break,
                ad_skip::AdAction::GiveUp => {
                    session_log::record(
                        tag,
                        &format!(
                            "ad still playing after {} ms and {} skip presses",
                            started.elapsed().as_millis(),
                            skipper.skips()
                        ),
                    );
                    return AdOutcome::StillPlaying;
                }
                ad_skip::AdAction::Skip => {
                    if !self.press_skip(turn, player, tag) {
                        skipper.press_failed();
                    }
                }
                ad_skip::AdAction::Wait(pause) => {
                    if !self.sleep_unless_stopped(turn, pause) {
                        return AdOutcome::Stopped;
                    }
                }
            }
            if self.is_interrupted(turn) {
                return AdOutcome::Stopped;
            }
            let page = read_page_for_lesson(AD_READ_BUDGET);
            ad = ad_on(&page);
            player = player_frame_on(&page);
        }
        // The page is read again in full: the short reads above may have stopped early.
        let page = read_page_for_lesson(PAGE_READ_BUDGET);
        session_log::record(
            tag,
            &format!(
                "ad gone after {} ms and {} skip presses",
                started.elapsed().as_millis(),
                skipper.skips()
            ),
        );
        AdOutcome::Gone(page)
    }

    /// Presses the skip button of the ad on the front YouTube video page, inside `player`
    /// when its frame is known. True when it went.
    fn press_skip(&self, turn: u64, player: Option<osd_inspect::Frame>, tag: &str) -> bool {
        if self.is_interrupted(turn) || protected_frontmost_app().is_some() {
            return false;
        }
        let may_press = |bundle_id: Option<&str>, address: Option<&str>| {
            !batch::is_protected_app(bundle_id) && address.is_some_and(video::is_youtube_video)
        };
        match osd_inspect::macos::press_skip_button(SKIP_PRESS_BUDGET, player, &may_press) {
            Ok(video::SkipPress::Pressed) => {
                session_log::record(tag, "ad skipped");
                true
            }
            Ok(other) => {
                session_log::record(tag, &format!("ad skip failed: {}", other.word()));
                false
            }
            Err(error) => {
                session_log::record(tag, &format!("ad skip failed: {error}"));
                false
            }
        }
    }

    /// Waits `pause` unless the person stops first. True when the whole wait passed.
    fn sleep_unless_stopped(&self, turn: u64, pause: Duration) -> bool {
        let until = Instant::now() + pause;
        loop {
            if self.is_interrupted(turn) {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(STOP_CHECK));
        }
    }

    /// Sends `k`, YouTube's play/pause key, the way a `press` line does. True when it went.
    fn press_k(&self, turn: u64, capturer: &mut Option<ScreenCapturer>) -> bool {
        let mut log = CallLog::default();
        // This app's own press is not one the model made, so it is not recorded as one.
        self.is_pressing_own_k.set(true);
        self.run_line("press k", turn, &mut log, capturer);
        self.is_pressing_own_k.set(false);
        !log.has_failed()
    }

    /// The YouTube player on the front page, read again: only when the page is still the one
    /// in `process_id` at exactly `address`.
    fn player_on(&self, process_id: i32, address: &str) -> Result<PlayerState, RereadMiss> {
        let page = match osd_inspect::macos::read_front_page(RESUME_READ_BUDGET) {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "the player could not be read again");
                return Err(RereadMiss::Failed);
            }
        };
        let is_same = page.process_id == process_id && page.address.as_deref() == Some(address);
        if !is_same {
            return Err(RereadMiss::Moved);
        }
        Ok(video::read_player(&page.items, page.window_frame))
    }

    /// Whether the front page's YouTube player is playing, read just before the model's own
    /// `k`; `None` when it is not a YouTube video, cannot be read, or this app presses the key.
    pub(super) fn player_before_model_k(&self) -> Option<bool> {
        if self.is_pressing_own_k.get() || self.shared.is_quiet() || protected_frontmost_app().is_some() {
            return None;
        }
        let page = osd_inspect::macos::read_front_page(BEFORE_K_READ_BUDGET).ok()?;
        let is_youtube = page.address.as_deref().is_some_and(video::is_youtube_video);
        if !is_youtube {
            return None;
        }
        video::read_player(&page.items, page.window_frame).is_playing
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
        let (provider, client, api_key, model, meter) = (
            planner.provider,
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
            let result =
                client.respond_streaming_for(provider, &api_key, &model, request, &mut on_text, &on_usage);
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
        let reply = |blocks| PageReply {
            id: 1,
            is_ok: false,
            error: None,
            blocks,
            steps: 0,
            first_stroke_ms: None,
            ..PageReply::default()
        };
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
    fn an_earlier_pause_is_kept_for_a_new_board_only_on_the_same_still_paused_video() {
        let video = paused();
        let address = Some("https://www.youtube.com/watch?v=abc");
        // Still paused on the same page: `close` with `resume_video` must be able to play it.
        assert!(keeps_paused_video(&video, 4242, address, Some(false)));
        // A player that cannot be read is kept: `close` reads it again before any press.
        assert!(keeps_paused_video(&video, 4242, address, None));
        // The person played it again: the pause is no longer this app's.
        assert!(!keeps_paused_video(&video, 4242, address, Some(true)));
        // Another video, tab or app: dropped whatever its player says.
        for is_playing in [Some(false), None, Some(true)] {
            assert!(!keeps_paused_video(
                &video,
                4242,
                Some("https://www.youtube.com/watch?v=xyz"),
                is_playing
            ));
            assert!(!keeps_paused_video(&video, 4243, address, is_playing));
            assert!(!keeps_paused_video(&video, 4242, None, is_playing));
        }
    }

    #[test]
    fn a_replay_counts_as_playing_only_when_it_plays_and_close_keeps_its_wording() {
        assert!(Replay::Played.is_playing() && Replay::AlreadyPlaying.is_playing());
        for replay in [Replay::NotInFront, Replay::CouldNotPress, Replay::Unreadable, Replay::Quiet] {
            assert!(!replay.is_playing(), "{replay:?}");
        }
        assert_eq!(Replay::Played.sentence(), "The video plays again.");
        assert_eq!(Replay::AlreadyPlaying.sentence(), "The video is already playing.");
        assert_eq!(Replay::CouldNotPress.sentence(), "The video could not be resumed.");
        assert!(Replay::NotInFront.sentence().contains("no longer in front"));
        assert!(Replay::Unreadable.sentence().contains("the person can press play"));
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
        let reply = |blocks| PageReply {
            id: 1,
            is_ok: true,
            error: None,
            blocks,
            steps: 1,
            first_stroke_ms: None,
            ..PageReply::default()
        };
        let mixed = Outcome {
            text: String::new(),
            reply: Some(reply(vec![BlockOutcome::Drawn, BlockOutcome::Failed("x".to_owned())])),
        };
        assert!(has_refused_block(&mixed));
        assert!(!has_refused_block(&Outcome { text: String::new(), reply: Some(reply(vec![])) }));
    }

    fn explain_args() -> ExplainArgs {
        ExplainArgs {
            topic: "tcp".to_owned(),
            depth: lesson::Depth::Normal,
            use_screen: false,
            about: None,
            parent_title: None,
        }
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

    #[test]
    fn a_lesson_that_came_while_nobody_waited_is_taken_even_past_its_deadline() {
        // The planner finished while its lesson was parked under a closer look and the old
        // deadline has passed: what is in the channel is still the answer.
        let (sender, rest) = pending(Duration::ZERO);
        sender.send(PlanEvent::Done(Ok("the whole lesson".to_owned()))).expect("send");
        assert!(matches!(wait_for_rest(rest, &|| false), RestWait::Text(text) if text == "the whole lesson"));
        // Step 1's report first, then the whole answer, both already queued.
        let (sender, rest) = pending(Duration::ZERO);
        sender
            .send(PlanEvent::Start(lesson::EarlyStart { lesson: sample_lesson(), repairs: vec![] }))
            .expect("send");
        sender.send(PlanEvent::Done(Ok("all".to_owned()))).expect("send");
        assert!(matches!(wait_for_rest(rest, &|| false), RestWait::Text(text) if text == "all"));
        // A planner that finished with nothing and stopped is reported as stopped, not late.
        let (sender, rest) = pending(Duration::ZERO);
        drop(sender);
        assert!(
            matches!(wait_for_rest(rest, &|| false), RestWait::Failed(reason) if reason.contains("stopped"))
        );
    }

    #[test]
    fn a_parked_rest_gets_the_time_it_was_parked_back() {
        let (_sender, rest) = pending(Duration::ZERO);
        let before = rest.deadline;
        let rest = rest.unparked(Duration::from_secs(30));
        assert_eq!(rest.deadline, before + Duration::from_secs(30));
        assert!(rest.deadline > Instant::now(), "a planner still writing is waited on again");
        // An absurd span leaves the deadline as it was rather than overflowing.
        let rest = rest.unparked(Duration::MAX);
        assert_eq!(rest.deadline, before + Duration::from_secs(30));
    }

    #[test]
    fn a_busy_board_refuses_the_closer_look_and_only_no_board_starts_a_new_lesson() {
        use osd_board::state::BoardContents;
        assert_eq!(closer_look_base(None), Err(BOARD_BUSY.to_owned()));
        assert!(BOARD_BUSY.contains("unchanged") && BOARD_BUSY.contains("again"));
        let closed = BoardContents { is_open: false, title: "Old".to_owned(), ..BoardContents::default() };
        assert_eq!(closer_look_base(Some(closed)), Ok(None));
        let open = BoardContents { is_open: true, title: "TCP".to_owned(), ..BoardContents::default() };
        assert_eq!(closer_look_base(Some(open)), Ok(Some("TCP".to_owned())));
    }

    #[test]
    fn a_failed_closer_look_step_goes_up_but_a_stop_or_a_top_lesson_ends() {
        let text = "The board could not add: gone.";
        assert_eq!(after_failed_step(true, text), AfterFailedStep::GoUp);
        assert_eq!(after_failed_step(true, osd_board::state::NO_ANSWER), AfterFailedStep::GoUp);
        assert_eq!(after_failed_step(true, osd_board::state::STOPPED), AfterFailedStep::Forget);
        assert_eq!(after_failed_step(false, text), AfterFailedStep::Forget);
        assert_eq!(after_failed_step(false, osd_board::state::STOPPED), AfterFailedStep::Forget);
    }

    #[test]
    fn a_step_lands_where_the_page_says_or_where_the_board_side_expects() {
        let answered = |steps| Outcome {
            text: String::new(),
            reply: Some(PageReply { id: 1, is_ok: true, steps, ..PageReply::default() }),
        };
        // The model's own steps 2 and 3 came before: lesson step 2 is board step 4.
        assert_eq!(landed_on(&answered(4), Some(9)), Some(4), "the page's count wins");
        let slow = Outcome { text: osd_board::state::NO_ANSWER.to_owned(), reply: None };
        assert_eq!(landed_on(&slow, Some(4)), Some(4));
        assert_eq!(landed_on(&slow, None), None, "unknown: the lesson guesses the next step");
        assert_eq!(landed_on(&answered(0), Some(3)), Some(3), "a zero count is no answer");
        // Carried out: a yes, or no answer in time; not a refusal or a stop.
        assert!(is_carried_out(&answered(1)));
        assert!(is_carried_out(&slow));
        let refused = Outcome {
            text: "no".to_owned(),
            reply: Some(PageReply { id: 1, is_ok: false, ..PageReply::default() }),
        };
        assert!(!is_carried_out(&refused));
        assert!(!is_carried_out(&Outcome { text: osd_board::state::STOPPED.to_owned(), reply: None }));
    }

    fn sample_lesson() -> lesson::Lesson {
        lesson::Lesson {
            title: "T".to_owned(),
            outline: vec![],
            steps: vec![lesson::Step { say: "One.".to_owned(), blocks: vec![] }],
            pitfalls: vec![],
            questions: vec![],
            answers: vec![],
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
        let reply = |is_ok, blocks| PageReply {
            id: 1,
            is_ok,
            error: None,
            blocks,
            steps: 1,
            first_stroke_ms: None,
            ..PageReply::default()
        };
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
    fn the_frame_text_gets_what_is_left_of_the_screen_budget_within_bounds() {
        assert_eq!(text_wait(Duration::ZERO), MAX_TEXT_WAIT, "never more than the most");
        assert_eq!(text_wait(Duration::from_millis(250)), MAX_TEXT_WAIT);
        assert_eq!(text_wait(Duration::from_millis(1000)), Duration::from_millis(1000));
        assert_eq!(text_wait(Duration::from_millis(1600)), Duration::from_millis(400));
        assert_eq!(text_wait(Duration::from_millis(1800)), MIN_TEXT_WAIT, "a warm read still fits");
        assert_eq!(text_wait(Duration::from_secs(30)), MIN_TEXT_WAIT, "a slow page read");
        // The live case: a page read of about 0.1 s and a capture of 0.15 s leave 1.5 s at most,
        // so a reader compiling its model (25 s) never holds the lesson.
        assert!(Duration::from_millis(250) + text_wait(Duration::from_millis(250)) <= SCREEN_READ_BUDGET);
        assert!(MIN_TEXT_WAIT < MAX_TEXT_WAIT && MAX_TEXT_WAIT <= SCREEN_READ_BUDGET);
    }

    fn command(line: &str) -> Command {
        osd_command::parse_line(line).expect("a command")
    }

    #[test]
    fn only_a_plain_k_an_odd_number_of_times_toggles_the_player() {
        assert!(presses_play_pause(&command("press k")));
        assert!(presses_play_pause(&command("press K")), "keys are stored in lower case");
        for line in ["press cmd+k", "press shift+k", "press j", "press space", "text k", "click 10,10"] {
            assert!(!presses_play_pause(&command(line)), "{line}");
        }
        assert!(presses_play_pause(&command("press k j")));
        assert!(!presses_play_pause(&command("press k k")), "pressed twice: as it was");
        assert!(!presses_play_pause(&command("press k x2")));
        assert!(presses_play_pause(&command("press k x3")));
    }

    fn press_at(turn: u64, at: Instant, was_playing: Option<bool>) -> KeyPress {
        KeyPress { turn, at, was_playing }
    }

    #[test]
    fn the_model_s_own_k_counts_only_in_the_same_turn_and_only_just_now() {
        let now = Instant::now();
        let press = |turn, ago: Duration, was_playing| {
            Some(press_at(turn, now.checked_sub(ago).unwrap_or(now), was_playing))
        };
        let recent = Duration::from_millis(100);
        assert_eq!(own_press(press(7, recent, Some(true)), 7, now), OwnPress::PausedIt);
        assert_eq!(own_press(press(7, OWN_PAUSE_WINDOW, Some(true)), 7, now), OwnPress::PausedIt);
        // Paused or unreadable before: the press may have started the video.
        assert_eq!(own_press(press(7, recent, Some(false)), 7, now), OwnPress::Unsure);
        assert_eq!(own_press(press(7, recent, None), 7, now), OwnPress::Unsure);
        let too_old = OWN_PAUSE_WINDOW + Duration::from_secs(1);
        assert_eq!(own_press(press(7, too_old, Some(true)), 7, now), OwnPress::Absent, "too long ago");
        assert_eq!(own_press(press(6, recent, Some(true)), 7, now), OwnPress::Absent, "an earlier turn");
        assert_eq!(own_press(None, 7, now), OwnPress::Absent);
        // A press stamped after `now` (another thread's clock read) still counts.
        let later = Some(press_at(7, now + Duration::from_millis(5), Some(true)));
        assert_eq!(own_press(later, 7, now), OwnPress::PausedIt);
    }

    #[test]
    fn a_k_pressed_while_an_ad_played_is_not_taken_as_the_videos_pause() {
        let now = Instant::now();
        let press = Some(press_at(7, now, Some(true)));
        assert_eq!(press_left_after_ad(press, false), press);
        assert_eq!(press_left_after_ad(press, true), None);
        assert_eq!(press_left_after_ad(None, true), None);
        // With the press dropped, a video that plays after the ad is paused by this app.
        let own = own_press(press_left_after_ad(press, true), 7, now);
        assert_eq!(own, OwnPress::Absent);
        assert_eq!(pause_step(true, Some(true), None, own), PauseStep::Press);
    }

    #[test]
    fn a_second_k_in_the_same_turn_undoes_the_first() {
        let now = Instant::now();
        let first = press_at(3, now, Some(true));
        assert_eq!(after_k_press(None, first), Some(first));
        let second = press_at(3, now + Duration::from_millis(300), Some(false));
        assert_eq!(after_k_press(Some(first), second), None, "pressed twice: as it was");
        // A third press counts again, from the state read just before it.
        let third = press_at(3, now + Duration::from_millis(600), Some(true));
        assert_eq!(after_k_press(None, third), Some(third));
        // A press from an earlier turn is replaced, not undone.
        let next_turn = press_at(4, now, Some(true));
        assert_eq!(after_k_press(Some(first), next_turn), Some(next_turn));
    }

    #[test]
    fn a_k_the_model_pressed_on_a_playing_video_is_the_pause_and_is_not_pressed_again() {
        // The live case: the model pressed `k` on a playing video, then `explain` read the
        // player as still playing (its label lags).
        assert_eq!(pause_step(true, Some(true), None, OwnPress::PausedIt), PauseStep::TakeOwnPause);
        assert_eq!(
            pause_step(true, Some(false), Some("AXWebArea"), OwnPress::PausedIt),
            PauseStep::TakeOwnPause
        );
        assert_eq!(pause_step(true, None, None, OwnPress::PausedIt), PauseStep::TakeOwnPause);
        // A press that may have started the video is checked again before anything is said.
        assert_eq!(pause_step(true, Some(true), None, OwnPress::Unsure), PauseStep::Recheck);
        assert_eq!(pause_step(true, Some(false), None, OwnPress::Unsure), PauseStep::Recheck);
        // A `k` typed into a field paused nothing, and none is pressed there.
        for own in [OwnPress::PausedIt, OwnPress::Unsure] {
            assert_eq!(pause_step(true, Some(true), Some("AXSearchField"), own), PauseStep::Leave);
        }
        // Without a press of its own, the player state decides.
        assert_eq!(pause_step(true, Some(true), None, OwnPress::Absent), PauseStep::Press);
        assert_eq!(pause_step(true, Some(false), None, OwnPress::Absent), PauseStep::Leave);
        assert_eq!(pause_step(true, None, None, OwnPress::Absent), PauseStep::Leave);
        assert_eq!(pause_step(true, Some(true), Some("AXTextField"), OwnPress::Absent), PauseStep::Leave);
        // Not a video: nothing.
        for own in [OwnPress::PausedIt, OwnPress::Unsure, OwnPress::Absent] {
            assert_eq!(pause_step(false, Some(true), None, own), PauseStep::Leave);
        }
    }

    #[test]
    fn a_recheck_that_reads_paused_takes_the_models_pause() {
        // Paused just after the model's `k`: the pause is taken (recorded, so `close` with
        // `resume_video` plays it), whatever the first read said.
        for first in [Some(true), Some(false), None] {
            assert_eq!(recheck_step(first, Ok(Some(false)), None), PauseStep::TakeOwnPause);
        }
        // Playing on the second read: the model's `k` started it, so it is paused now.
        assert_eq!(recheck_step(Some(false), Ok(Some(true)), None), PauseStep::Press);
        assert_eq!(recheck_step(Some(false), Ok(Some(true)), Some("AXTextField")), PauseStep::Leave);
        // A player that cannot be read is left alone.
        assert_eq!(recheck_step(Some(true), Ok(None), None), PauseStep::Leave);
    }

    #[test]
    fn a_failed_recheck_falls_back_to_the_first_read() {
        // The second read failed on the same page: a first read of playing is pressed.
        assert_eq!(recheck_step(Some(true), Err(RereadMiss::Failed), None), PauseStep::Press);
        assert_eq!(
            recheck_step(Some(true), Err(RereadMiss::Failed), Some("AXSearchField")),
            PauseStep::Leave
        );
        // A first read of paused may be the label lagging the key: nothing is pressed.
        assert_eq!(recheck_step(Some(false), Err(RereadMiss::Failed), None), PauseStep::Leave);
        assert_eq!(recheck_step(None, Err(RereadMiss::Failed), None), PauseStep::Leave);
        // Another page is in front: its video's state is unknown, so nothing is pressed.
        for first in [Some(true), Some(false), None] {
            assert_eq!(recheck_step(first, Err(RereadMiss::Moved), None), PauseStep::Leave);
        }
    }

    #[test]
    fn a_recheck_waits_out_what_is_left_of_the_label_lag() {
        assert_eq!(recheck_wait(Duration::ZERO), RECHECK_AFTER);
        assert_eq!(recheck_wait(Duration::from_millis(150)), Duration::from_millis(250));
        assert_eq!(recheck_wait(RECHECK_AFTER), Duration::ZERO);
        assert_eq!(recheck_wait(Duration::from_secs(5)), Duration::ZERO);
    }

    #[test]
    fn a_held_reader_blocks_until_its_job_runs_past_its_limit() {
        let now = Instant::now();
        let held = |job: ReaderJob, ago: Duration| {
            Some(ReaderUse { job, since: now.checked_sub(ago).unwrap_or(now), token: 1 })
        };
        assert_eq!(blocking_job(None, now), None);
        assert_eq!(
            blocking_job(held(ReaderJob::WarmingUp, Duration::from_secs(10)), now),
            Some(ReaderJob::WarmingUp)
        );
        assert_eq!(
            blocking_job(held(ReaderJob::Reading, Duration::from_secs(1)), now),
            Some(ReaderJob::Reading)
        );
        // A read hung past its limit no longer holds lessons up; a compile gets longer.
        let past_read = ReaderJob::Reading.limit() + Duration::from_secs(1);
        assert_eq!(blocking_job(held(ReaderJob::Reading, past_read), now), None);
        assert_eq!(blocking_job(held(ReaderJob::WarmingUp, past_read), now), Some(ReaderJob::WarmingUp));
        let past_warm_up = ReaderJob::WarmingUp.limit() + Duration::from_secs(1);
        assert_eq!(blocking_job(held(ReaderJob::WarmingUp, past_warm_up), now), None);
        assert!(ReaderJob::Reading.limit() < ReaderJob::WarmingUp.limit());
    }

    #[test]
    fn a_reader_claim_is_freed_when_dropped_but_never_frees_a_later_claim() {
        // The only test that touches the process-wide reader.
        let claim = ReaderClaim::take(ReaderJob::Reading).expect("a free reader");
        assert!(matches!(ReaderClaim::take(ReaderJob::Reading), Err(ReaderJob::Reading)));
        assert!(matches!(ReaderClaim::take(ReaderJob::WarmingUp), Err(ReaderJob::Reading)));
        drop(claim);
        let warm_up = ReaderClaim::take(ReaderJob::WarmingUp).expect("freed");
        assert!(matches!(ReaderClaim::take(ReaderJob::Reading), Err(ReaderJob::WarmingUp)));
        // A stale claim that drops late leaves the newer holder in place.
        let stale = ReaderClaim(0);
        drop(stale);
        assert!(matches!(ReaderClaim::take(ReaderJob::Reading), Err(ReaderJob::WarmingUp)));
        drop(warm_up);
        assert!(ReaderClaim::take(ReaderJob::Reading).is_ok());
    }

    #[test]
    fn the_planner_stream_outlasts_the_lesson_deadline() {
        assert!(REST_TIMEOUT < osd_engine::locate::STREAM_TIMEOUT);
        assert!(PLANNER_TIMEOUT < REST_TIMEOUT);
    }
}
