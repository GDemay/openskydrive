//! Scripted sessions for the conductor: a scenario sends signals (model events, the stop
//! key, failures) and states what must come out of it, all without a screen, a
//! microphone, a network or a real keyboard.
//!
//! The conductor runs on its own thread as in a session. What it hands the worker, what it
//! sends the model and each time it lets go of held input are collected on channels and
//! checked in order, each channel on its own.

use super::*;
use clap::Parser;

/// How long to wait for something the conductor should do.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long to watch for something the conductor should not do.
const QUIET: Duration = Duration::from_millis(150);

/// One line of a scenario.
pub(super) enum Step {
    /// Hand the conductor a signal.
    Send(Signal),
    /// The worker must be given this next.
    Work(Work),
    /// The worker must be given something that passes this check next.
    WorkWhere(&'static str, fn(&Work) -> bool),
    /// The model must be sent this next.
    Input(EngineInput),
    /// The model must be sent something that passes this check next.
    InputWhere(&'static str, fn(&EngineInput) -> bool),
    /// Held keys and buttons must be let go.
    LetGo,
    /// Nothing more reaches the worker or the model, and nothing is let go, for a moment.
    Quiet,
    /// The shared state must pass this check now.
    Check(&'static str, fn(&Shared) -> bool),
    /// The conductor must end this way.
    Ends(Ending),
}

/// A conductor running on its own thread, and the far ends of its channels.
pub(super) struct Harness {
    signals: mpsc::Sender<Signal>,
    work: mpsc::Receiver<Work>,
    inputs: UnboundedReceiver<EngineInput>,
    let_go: mpsc::Receiver<()>,
    ending: mpsc::Receiver<Ending>,
    shared: Arc<Shared>,
    /// The speaker's queue, without a speaker.
    pub(super) playback: osd_audio::Playback,
    /// The conductor's own shutdown flag.
    pub(super) is_shutting_down: &'static AtomicBool,
}

/// The options of `start`, read from its command-line flags.
#[derive(Parser)]
struct StartFlags {
    #[command(flatten)]
    options: StartOptions,
}

impl Harness {
    /// Starts a conductor with the options of `start` given as flags.
    pub(super) fn start(flags: &[&str]) -> Self {
        let options = StartFlags::try_parse_from(std::iter::once("start").chain(flags.iter().copied()))
            .expect("the scenario's flags are valid")
            .options;
        let (inputs, input_queue) = unbounded_channel();
        let shared = Arc::new(Shared {
            has_person_typed: AtomicBool::new(false),
            is_executing: AtomicBool::new(false),
            last_chess_call: AtomicU64::new(NO_CHESS_CALL),
            chess_nudges: AtomicU32::new(0),
            chess_turn: AtomicU64::new(0),
            is_chess_stopped: AtomicBool::new(false),
            is_watch_queued: AtomicBool::new(false),
            is_held: AtomicBool::new(false),
            is_reply_expected: AtomicBool::new(false),
            is_replying: AtomicBool::new(false),
            is_person_speaking: AtomicBool::new(false),
            microphone_level: AtomicU32::new(0),
            is_looking: AtomicBool::new(false),
            is_asleep: AtomicBool::new(false),
            is_paused: AtomicBool::new(false),
            is_cursor_wanted: AtomicBool::new(true),
            inputs,
            turn: AtomicU64::new(0),
            cancel: Arc::new(AtomicBool::new(false)),
            task: std::sync::Mutex::new(osd_engine::task_desk::TaskDesk::default()),
            started: std::time::Instant::now(),
            is_menu_open: AtomicBool::new(false),
            menu_seen: AtomicU64::new(0),
            reply_mode: osd_engine::reply_mode::SharedReplyMode::default(),
            tutor_mode: osd_engine::tutor_mode::SharedTutorMode::default(),
            language: osd_engine::language::SharedLanguage::new(options.language.unwrap_or_default()),
            control_mode: osd_engine::control_mode::SharedControlMode::new(if options.observe_only {
                osd_engine::control_mode::ControlMode::ObserveOnly
            } else {
                osd_engine::control_mode::ControlMode::AllowInput
            }),
            active_display_id: AtomicU32::new(0),
            active_picture_size: Mutex::new((1280, 800)),
            persist_settings: false,
        });
        let (work, work_queue) = mpsc::channel();
        let (signals, signal_queue) = mpsc::channel();
        let (let_go, let_go_queue) = mpsc::channel();
        let (ended, ending) = mpsc::channel();
        let playback = osd_audio::Playback::new(SAMPLE_RATE, SAMPLE_RATE);
        // Each scenario has its own flag, so scenarios running side by side never meet.
        let is_shutting_down: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
        let initial_language = shared.language.get();
        let conductor = Conductor {
            shared: Arc::clone(&shared),
            work,
            playback: Some(playback.clone()),
            let_go: Box::new(move || {
                // The scenario may already have finished checking.
                let _ = let_go.send(());
            }),
            is_shutting_down,
            options,
            is_ready: Arc::new(AtomicBool::new(false)),
            call_turns: HashMap::new(),
            gate: gate::Gate::new(initial_language),
            signals: signals.clone(),
            transcript: batch::Transcript::default(),
            has_started: false,
            is_reply_active: false,
            is_reply_interrupted: false,
            captions: None,
            meter: Arc::default(),
            board: None,
            instructed_tutor_mode: None,
        };
        std::thread::spawn(move || {
            let _ = ended.send(conductor.run(signal_queue));
        });
        Self {
            signals,
            work: work_queue,
            inputs: input_queue,
            let_go: let_go_queue,
            ending,
            shared,
            playback,
            is_shutting_down,
        }
    }

    /// Plays the steps in order, failing at the first one that does not hold.
    pub(super) fn play(&mut self, steps: Vec<Step>) {
        for (index, step) in steps.into_iter().enumerate() {
            let at = index + 1;
            match step {
                Step::Send(signal) => self.signals.send(signal).expect("the conductor is running"),
                Step::Work(expected) => {
                    let work = self.work.recv_timeout(PATIENCE);
                    assert_eq!(work.ok(), Some(expected), "step {at}: work for the worker");
                }
                Step::WorkWhere(what, check) => {
                    let work = self.work.recv_timeout(PATIENCE).ok();
                    assert!(work.as_ref().is_some_and(check), "step {at}: {what}, got {work:?}");
                }
                Step::Input(expected) => {
                    assert_eq!(self.next_input(), Some(expected), "step {at}: input for the model");
                }
                Step::InputWhere(what, check) => {
                    let input = self.next_input();
                    assert!(input.as_ref().is_some_and(check), "step {at}: {what}, got {input:?}");
                }
                Step::LetGo => {
                    assert!(self.let_go.recv_timeout(PATIENCE).is_ok(), "step {at}: held input let go");
                }
                Step::Quiet => {
                    std::thread::sleep(QUIET);
                    assert_eq!(self.work.try_recv().ok(), None, "step {at}: no more work");
                    assert_eq!(self.inputs.try_recv().ok(), None, "step {at}: no more input");
                    assert!(self.let_go.try_recv().is_err(), "step {at}: nothing let go");
                }
                Step::Check(what, check) => {
                    // The conductor works through its signals on its own thread; give it
                    // a moment to catch up with the ones just sent.
                    let deadline = Instant::now() + PATIENCE;
                    while !check(&self.shared) && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    assert!(check(&self.shared), "step {at}: {what}");
                }
                Step::Ends(expected) => {
                    assert_eq!(
                        self.ending.recv_timeout(PATIENCE).ok(),
                        Some(expected),
                        "step {at}: how it ended"
                    );
                }
            }
        }
    }

    fn next_input(&mut self) -> Option<EngineInput> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            match self.inputs.try_recv() {
                Ok(input) => return Some(input),
                Err(_) if Instant::now() >= deadline => return None,
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }
}

/// A model event, as a signal.
pub(super) fn event(event: EngineEvent) -> Step {
    Step::Send(Signal::Engine(event))
}

/// A line of a batch, as the worker is given it.
pub(super) fn line(call_id: &str, line: &str, turn: u64) -> Work {
    Work::Line { call_id: call_id.to_owned(), line: line.to_owned(), turn }
}

/// What an interruption sends, in order on each channel: the reply is cancelled, held input
/// is let go, and a fresh picture is taken.
pub(super) fn interruption() -> Vec<Step> {
    vec![Step::Input(EngineInput::Cancel), Step::LetGo, Step::Work(Work::Picture)]
}

/// What Escape twice or the menu does while listening: interrupt, and drop the speech that
/// was coming in, since listening pauses.
#[cfg(test)]
fn pause_by_person() -> Vec<Step> {
    let mut steps = interruption();
    steps.push(Step::Input(EngineInput::ClearAudio));
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status_item::TaskShown;

    fn command(call_id: &str, text: &str) -> Step {
        event(EngineEvent::CommandLine { call_id: call_id.to_owned(), line: text.to_owned() })
    }

    fn finished(call_id: &str) -> Step {
        event(EngineEvent::CallFinished { call_id: call_id.to_owned(), is_complete: true })
    }

    fn reply_done(status: &str) -> Step {
        event(EngineEvent::ResponseDone { status: status.to_owned(), is_followup_requested: false })
    }

    fn then(mut steps: Vec<Step>, more: Vec<Step>) -> Vec<Step> {
        steps.extend(more);
        steps
    }

    #[test]
    fn the_first_session_looks_at_the_screen_and_sends_typed_text() {
        Harness::start(&["--say", "open safari"]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Work(Work::Say("open safari".to_owned())),
            Step::Check("a reply is expected", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_batch_goes_to_the_worker_in_the_turn_it_began() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            command("c1", "click 10,10"),
            command("c1", "type hello"),
            finished("c1"),
            Step::Work(line("c1", "click 10,10", 0)),
            Step::Work(line("c1", "type hello", 0)),
            Step::Work(Work::Finish { call_id: "c1".to_owned(), turn: 0, is_complete: true }),
            Step::Check("its result is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_board_call_goes_to_the_worker_and_its_result_is_awaited() {
        let arguments = r#"{"action":"open","title":"TCP"}"#.to_owned();
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::ToolCall {
                call_id: "b1".to_owned(),
                name: osd_board::TOOL_NAME.to_owned(),
                arguments: arguments.clone(),
            }),
            Step::Work(Work::Tool {
                call_id: "b1".to_owned(),
                name: osd_board::TOOL_NAME.to_owned(),
                arguments,
                turn: 0,
            }),
            Step::Check("its result is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
    }

    fn board_call(call_id: &str, arguments: &str) -> Step {
        event(EngineEvent::ToolCall {
            call_id: call_id.to_owned(),
            name: osd_board::TOOL_NAME.to_owned(),
            arguments: arguments.to_owned(),
        })
    }

    fn board_work(call_id: &str, arguments: &str, turn: u64) -> Step {
        Step::Work(Work::Tool {
            call_id: call_id.to_owned(),
            name: osd_board::TOOL_NAME.to_owned(),
            arguments: arguments.to_owned(),
            turn,
        })
    }

    #[test]
    fn a_board_call_from_a_stopped_reply_keeps_its_old_turn_and_awaits_no_result() {
        let arguments = r#"{"action":"add","blocks":[{"type":"text","text":"late"}]}"#;
        let mut harness = Harness::start(&[]);
        harness.play(then(
            vec![
                event(EngineEvent::Ready),
                Step::Work(Work::Picture),
                event(EngineEvent::ResponseStarted { is_cancelled: false }),
                Step::Send(Signal::StopKey),
            ],
            pause_by_person(),
        ));
        // The stopped reply's board call is handed over with its own turn, so the worker
        // answers it as interrupted instead of drawing on a board the stop just hid.
        harness.play(vec![
            board_call("b1", arguments),
            board_work("b1", arguments, 0),
            Step::Check("the stopped call awaits no result", |shared| {
                !shared.is_reply_expected.load(Ordering::SeqCst)
            }),
            reply_done("cancelled"),
            // Listening again: the next reply's board calls belong to the new turn.
            Step::Send(Signal::StopKey),
            Step::Work(Work::Picture),
            board_call("b2", arguments),
            board_work("b2", arguments, 1),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_board_call_is_not_an_action_on_the_computer() {
        let arguments = r#"{"action":"close"}"#;
        let mut harness = Harness::start(&[]);
        harness.play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            board_call("b1", arguments),
            board_work("b1", arguments, 0),
            Step::Check("its result is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Check("nothing is held or running", |shared| {
                !shared.is_held.load(Ordering::SeqCst) && !shared.is_executing.load(Ordering::SeqCst)
            }),
            Step::Quiet,
        ]);
    }

    #[test]
    fn the_stop_key_cancels_the_reply_lets_go_and_looks_again() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            vec![
                event(EngineEvent::Ready),
                Step::Work(Work::Picture),
                event(EngineEvent::ResponseStarted { is_cancelled: false }),
                command("c1", "press space"),
                Step::Work(line("c1", "press space", 0)),
                Step::Send(Signal::StopKey),
            ],
            pause_by_person(),
        ));
        harness.play(vec![
            Step::Check("a new turn", |shared| shared.turn() == 1),
            Step::Check("the running command is told to stop", |shared| shared.cancel.load(Ordering::SeqCst)),
            Step::Check("nothing is held", |shared| !shared.is_held.load(Ordering::SeqCst)),
            // Lines still streaming from the stopped reply keep its old turn, so the
            // worker drops them.
            command("c1", "press space"),
            Step::Work(line("c1", "press space", 0)),
            // So does a batch that begins while the stopped reply winds down.
            command("c2", "click 5,5"),
            Step::Work(line("c2", "click 5,5", 0)),
            // Once it has ended, new batches belong to the new turn.
            reply_done("cancelled"),
            command("c3", "click 6,6"),
            Step::Work(line("c3", "click 6,6", 1)),
        ]);
    }

    #[test]
    fn stopping_pauses_listening_and_stopping_again_resumes_it() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            vec![event(EngineEvent::Ready), Step::Work(Work::Picture), Step::Send(Signal::StopKey)],
            pause_by_person(),
        ));
        harness.play(vec![
            Step::Check("listening is paused", |shared| shared.is_paused.load(Ordering::SeqCst)),
            Step::Check("nothing leaves this Mac", Shared::is_quiet),
            Step::Send(Signal::StopKey),
            // Listening again, the model gets the screen as it is now; nothing is cancelled.
            Step::Work(Work::Picture),
            Step::Check("listening again", |shared| !shared.is_paused.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
    }

    #[test]
    fn audio_from_a_stopped_reply_is_not_played() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            vec![
                event(EngineEvent::Ready),
                Step::Work(Work::Picture),
                event(EngineEvent::ResponseStarted { is_cancelled: false }),
                Step::Send(Signal::StopKey),
            ],
            pause_by_person(),
        ));
        harness.play(vec![event(EngineEvent::Audio(vec![9000; 2400])), Step::Quiet]);
        assert!(!harness.playback.is_active(), "the stopped reply stays silent");
    }

    #[test]
    fn a_sound_while_busy_pauses_and_a_request_stops_the_assistant() {
        let mut harness = Harness::start(&[]);
        harness.play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::SpeechStarted),
            Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            event(EngineEvent::UserText {
                item_id: "i1".to_owned(),
                text: "stop, open mail instead".to_owned(),
            }),
        ]);
        harness.play(then(interruption(), vec![Step::Work(Work::Reply)]));
        harness.play(vec![Step::Check("no longer paused", |shared| !shared.is_held.load(Ordering::SeqCst))]);
    }

    #[test]
    fn a_cough_while_busy_only_pauses_and_then_carries_on() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::SpeechStarted),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            event(EngineEvent::UserText { item_id: "i1".to_owned(), text: "hm".to_owned() }),
            Step::Input(EngineInput::Discard("i1".to_owned())),
            Step::Check("carrying on", |shared| !shared.is_held.load(Ordering::SeqCst) && shared.turn() == 0),
            Step::Quiet,
        ]);
    }

    #[test]
    fn speech_while_idle_looks_at_the_screen_then_asks_for_a_reply() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::SpeechStarted),
            Step::Work(Work::Picture),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            Step::Work(Work::Reply),
            Step::Quiet,
        ]);
    }

    #[test]
    fn going_to_sleep_stops_like_an_interruption() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            vec![
                event(EngineEvent::Ready),
                Step::Work(Work::Picture),
                event(EngineEvent::ResponseStarted { is_cancelled: false }),
                Step::Send(Signal::Asleep),
            ],
            interruption(),
        ));
        harness.play(vec![Step::Check("nobody is heard", |shared| {
            !shared.is_person_speaking.load(Ordering::SeqCst)
        })]);
    }

    #[test]
    fn a_failure_lets_go_of_everything_and_ends_with_its_reason() {
        let mut harness = Harness::start(&[]);
        harness.play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::Failed("dictation is off".to_owned())),
            Step::LetGo,
            Step::Ends(Ending::Failed("dictation is off".to_owned())),
            Step::Check("the running command is told to stop", |shared| shared.cancel.load(Ordering::SeqCst)),
        ]);
        assert!(harness.is_shutting_down.load(Ordering::SeqCst), "nothing new may start");
    }

    #[test]
    fn a_session_the_service_rejects_ends_without_the_key() {
        let mut harness = Harness::start(&[]);
        harness.play(vec![
            event(EngineEvent::Error("invalid key sk-test-123456789".to_owned())),
            Step::LetGo,
            Step::Ends(Ending::Failed(format!(
                "the service rejected the session: {}",
                batch::without_key("invalid key sk-test-123456789")
            ))),
            Step::Check("the running command is told to stop", |shared| shared.cancel.load(Ordering::SeqCst)),
        ]);
        assert!(harness.is_shutting_down.load(Ordering::SeqCst), "nothing new may start");
    }

    #[test]
    fn a_renewed_session_gets_the_conversation_and_the_screen() {
        Harness::start(&["--say", "find an ML course"]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Work(Work::Say("find an ML course".to_owned())),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::AssistantText("Looking now.".to_owned())),
            reply_done("completed"),
            Step::Send(Signal::Reconnecting),
            Step::Input(EngineInput::Cancel),
            Step::LetGo,
            Step::Work(Work::Picture),
            Step::Work(Work::Reset),
            event(EngineEvent::Ready),
            Step::InputWhere("the conversation so far", |input| {
                matches!(input, EngineInput::Context(text) if text.contains("find an ML course") && text.contains("Looking now."))
            }),
            Step::Work(Work::Picture),
            Step::Quiet,
        ]);
    }

    #[test]
    fn with_exit_when_idle_a_reply_without_commands_ends_the_session() {
        let mut harness = Harness::start(&["--exit-when-idle", "--linger", "0"]);
        harness.play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            command("c1", "click 1,1"),
            reply_done("completed"),
            Step::Work(line("c1", "click 1,1", 0)),
            Step::Quiet,
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            reply_done("completed"),
            Step::LetGo,
            Step::Ends(Ending::Exit(0)),
            Step::Check("the running command is told to stop", |shared| shared.cancel.load(Ordering::SeqCst)),
        ]);
        assert!(harness.is_shutting_down.load(Ordering::SeqCst), "nothing new may start");
    }

    #[test]
    fn with_exit_when_idle_a_service_error_with_nothing_running_ends_it() {
        let mut harness = Harness::start(&["--exit-when-idle"]);
        harness.play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::Error("rate limited".to_owned())),
            Step::LetGo,
            Step::Ends(Ending::Exit(1)),
            Step::Check("the running command is told to stop", |shared| shared.cancel.load(Ordering::SeqCst)),
        ]);
        assert!(harness.is_shutting_down.load(Ordering::SeqCst), "nothing new may start");
    }

    #[test]
    fn without_exit_when_idle_a_service_error_keeps_the_session() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::Error("rate limited".to_owned())),
            Step::Check("no reply is awaited", |shared| !shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
    }

    /// A session that is ready and busy with a reply, as most pauses begin.
    fn busy_session() -> Vec<Step> {
        vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
        ]
    }

    /// Waits for the conductor to have queued some audio.
    fn wait_for_queued_audio(playback: &osd_audio::Playback) {
        let deadline = Instant::now() + PATIENCE;
        while !playback.is_active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(playback.is_active(), "the audio is queued for the speaker");
    }

    #[test]
    fn words_that_never_arrive_for_a_paused_sound_count_as_a_request() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            then(
                busy_session(),
                vec![
                    event(EngineEvent::SpeechStarted),
                    Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
                    event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
                    Step::Send(Signal::WordsOverdue("i1".to_owned())),
                ],
            ),
            interruption(),
        ));
        harness.play(vec![
            Step::Work(Work::Reply),
            Step::Check("no longer paused", |shared| !shared.is_held.load(Ordering::SeqCst)),
            // The timer thread of the session fires again later; the sound is already dealt with.
            Step::Send(Signal::WordsOverdue("i1".to_owned())),
            Step::Quiet,
            Step::Check("still one new turn", |shared| shared.turn() == 1),
        ]);
    }

    #[test]
    fn overdue_words_for_a_sound_nobody_waits_for_do_nothing() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::WordsOverdue("unknown".to_owned())),
            Step::Quiet,
            Step::Check("not interrupted", |shared| shared.turn() == 0),
        ]);
    }

    #[test]
    fn a_word_of_agreement_while_paused_resumes_and_asks_for_a_reply() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::SpeechStarted),
            Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            event(EngineEvent::UserText { item_id: "i1".to_owned(), text: "Yeah.".to_owned() }),
            // Kept in the conversation, so it is not discarded.
            Step::Input(EngineInput::Reply),
            Step::Check("carrying on", |shared| !shared.is_held.load(Ordering::SeqCst) && shared.turn() == 0),
            Step::Quiet,
        ]);
    }

    #[test]
    fn okay_while_paused_is_a_request_and_stops_the_assistant() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            then(
                busy_session(),
                vec![
                    event(EngineEvent::SpeechStarted),
                    event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
                    event(EngineEvent::UserText { item_id: "i1".to_owned(), text: "Okay.".to_owned() }),
                ],
            ),
            interruption(),
        ));
        harness.play(vec![Step::Work(Work::Reply), Step::Quiet]);
    }

    #[test]
    fn an_aborted_call_goes_to_the_worker_and_is_forgotten() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            then(
                busy_session(),
                vec![
                    command("c1", "click 1,1"),
                    Step::Work(line("c1", "click 1,1", 0)),
                    Step::Send(Signal::StopKey),
                ],
            ),
            pause_by_person(),
        ));
        harness.play(vec![
            reply_done("cancelled"),
            event(EngineEvent::CallAborted { call_id: "c1".to_owned() }),
            Step::Work(Work::Abort { call_id: "c1".to_owned() }),
            // The id is free again, so a new batch with it belongs to the new turn.
            command("c1", "click 2,2"),
            Step::Work(line("c1", "click 2,2", 1)),
        ]);
    }

    #[test]
    fn a_batch_of_an_older_turn_finishing_does_not_expect_a_reply() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            then(
                busy_session(),
                vec![
                    command("c1", "click 1,1"),
                    Step::Work(line("c1", "click 1,1", 0)),
                    Step::Send(Signal::StopKey),
                ],
            ),
            pause_by_person(),
        ));
        harness.play(vec![
            finished("c1"),
            Step::Work(Work::Finish { call_id: "c1".to_owned(), turn: 0, is_complete: true }),
            Step::Check("no reply is awaited", |shared| !shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_reply_cancelled_as_it_starts_keeps_the_awaited_reply_and_its_batch_runs_in_the_old_turn() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            vec![event(EngineEvent::Ready), Step::Work(Work::Picture), Step::Send(Signal::StopKey)],
            pause_by_person(),
        ));
        // Listening again before the person speaks.
        harness.play(vec![Step::Send(Signal::StopKey), Step::Work(Work::Picture)]);
        harness.play(vec![
            event(EngineEvent::SpeechStarted),
            Step::Work(Work::Picture),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            Step::Work(Work::Reply),
            Step::Check("a reply is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            event(EngineEvent::ResponseStarted { is_cancelled: true }),
            Step::Check("the awaited reply is still awaited", |shared| {
                shared.is_reply_expected.load(Ordering::SeqCst) && shared.is_replying.load(Ordering::SeqCst)
            }),
            // What the cancelled reply still sends belongs to the turn before.
            command("c1", "click 3,3"),
            Step::Work(line("c1", "click 3,3", 0)),
            reply_done("cancelled"),
            // The reply that was asked for starts normally and is the one awaited.
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            Step::Check("the awaited reply has begun", |shared| {
                !shared.is_reply_expected.load(Ordering::SeqCst)
            }),
            command("c2", "click 4,4"),
            Step::Work(line("c2", "click 4,4", 1)),
        ]);
    }

    #[test]
    fn speech_that_ends_while_paused_asks_for_no_reply() {
        let mut harness = Harness::start(&[]);
        // The person is still finishing a sentence when Esc Esc pauses.
        harness.play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::SpeechStarted),
            Step::Work(Work::Picture),
        ]);
        harness.play(then(vec![Step::Send(Signal::StopKey)], pause_by_person()));
        // The end of that sentence, and any later sound, arrive while paused.
        harness.play(vec![
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            event(EngineEvent::SpeechStarted),
            event(EngineEvent::SpeechStopped { item_id: "i2".to_owned() }),
            Step::Check("no reply is awaited", |shared| !shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Check("nobody is taken for speaking", |shared| {
                !shared.is_person_speaking.load(Ordering::SeqCst)
            }),
            Step::Quiet,
        ]);
        // Listening again, speech is answered as usual.
        harness.play(vec![
            Step::Send(Signal::StopKey),
            Step::Work(Work::Picture),
            event(EngineEvent::SpeechStarted),
            Step::Work(Work::Picture),
            event(EngineEvent::SpeechStopped { item_id: "i3".to_owned() }),
            Step::Work(Work::Reply),
        ]);
    }

    #[test]
    fn a_renewed_session_without_a_conversation_gets_only_the_screen() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::Reconnecting),
            Step::Input(EngineInput::Cancel),
            Step::LetGo,
            Step::Work(Work::Picture),
            Step::Work(Work::Reset),
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            // No context was sent: the model's next input would show up here.
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_second_sound_while_already_paused_does_nothing() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::SpeechStarted),
            Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
            event(EngineEvent::SpeechStarted),
            Step::Check("heard", |shared| shared.is_person_speaking.load(Ordering::SeqCst)),
            Step::Quiet,
            Step::Check("still paused", |shared| shared.is_held.load(Ordering::SeqCst) && shared.turn() == 0),
        ]);
    }

    #[test]
    fn audio_during_a_normal_reply_is_queued_for_the_speaker() {
        let mut harness = Harness::start(&[]);
        harness.play(busy_session());
        assert!(!harness.playback.is_active(), "nothing is queued yet");
        harness.play(vec![event(EngineEvent::Audio(vec![9000; 2400]))]);
        wait_for_queued_audio(&harness.playback);
        harness.play(vec![Step::Quiet]);
    }

    #[test]
    fn exiting_when_idle_waits_for_the_queued_speech_to_play() {
        let mut harness = Harness::start(&["--exit-when-idle", "--linger", "0"]);
        harness.play(busy_session());
        harness.play(vec![event(EngineEvent::Audio(vec![9000; 2400]))]);
        wait_for_queued_audio(&harness.playback);
        harness.play(vec![reply_done("completed")]);
        // Nobody is playing the speech, so the session stays open.
        std::thread::sleep(QUIET);
        assert!(harness.ending.try_recv().is_err(), "the session waits for the speech");
        // The speaker takes what is queued.
        let mut buffer = vec![0.0_f32; 4800];
        harness.playback.fill(&mut buffer, 1);
        harness.play(vec![Step::Ends(Ending::Exit(0))]);
    }

    #[test]
    fn exiting_when_idle_plays_speech_that_was_paused() {
        let mut harness = Harness::start(&["--exit-when-idle", "--linger", "0"]);
        harness.play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::Audio(vec![9000; 2400])),
            event(EngineEvent::SpeechStarted),
            Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
            reply_done("completed"),
            Step::Check("the pause is over", |shared| !shared.is_held.load(Ordering::SeqCst)),
        ]);
        wait_for_queued_audio(&harness.playback);
        let mut buffer = vec![0.0_f32; 4800];
        harness.playback.fill(&mut buffer, 1);
        harness.play(vec![Step::Ends(Ending::Exit(0))]);
    }

    const PLAN: &str = r#"{"goal":"find an ML course","steps":["search","open the top result"]}"#;

    fn task_call(call_id: &str, name: &str, arguments: Option<&str>) -> Step {
        event(EngineEvent::TaskCall {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.map(str::to_owned),
        })
    }

    fn is_task_result(input: &EngineInput, start: &str, should_reply: bool) -> bool {
        matches!(
            input,
            EngineInput::CallResult { report, picture: None, zoom: None, should_reply: reply, .. }
                if report.starts_with(start) && *reply == should_reply
        )
    }

    fn is_nudge_to_carry_on(work: &Work) -> bool {
        matches!(work, Work::Nudge(text) if text.contains("Carry on with step 1"))
    }

    fn is_nudge_that_it_is_paused(work: &Work) -> bool {
        matches!(work, Work::Tell { text, .. } if text.contains("paused"))
    }

    /// A ready session in which the model planned a task with two steps, and its reply ended.
    fn planned_session() -> Vec<Step> {
        then(
            busy_session(),
            vec![
                task_call("t1", "plan", Some(PLAN)),
                Step::InputWhere("the plan is answered with the card", |input| {
                    is_task_result(input, "Planned", true)
                        && matches!(input, EngineInput::CallResult { report, .. } if report.contains("Task: find an ML course"))
                }),
                reply_done("completed"),
            ],
        )
    }

    /// A reply that ends without any call.
    fn idle_reply() -> Vec<Step> {
        vec![event(EngineEvent::ResponseStarted { is_cancelled: false }), reply_done("completed")]
    }

    #[test]
    fn a_renewed_session_gets_the_task_card_with_notes_before_the_screen() {
        Harness::start(&[]).play(then(
            planned_session(),
            vec![
                event(EngineEvent::ResponseStarted { is_cancelled: false }),
                task_call("t2", "step", Some(r#"{"number":1,"state":"done","note":"three courses listed"}"#)),
                Step::InputWhere("the step is answered", |input| {
                    is_task_result(input, "Step 1 is done", true)
                }),
                reply_done("completed"),
                Step::Send(Signal::Reconnecting),
                Step::Input(EngineInput::Cancel),
                Step::LetGo,
                Step::Work(Work::Picture),
                Step::Work(Work::Reset),
                event(EngineEvent::Ready),
                Step::InputWhere("the task card, its notes and what to do next", |input| {
                    matches!(input, EngineInput::Context(text)
                        if text.contains("Task: find an ML course")
                            && text.contains("three courses listed")
                            && text.contains("Carry on from the current step"))
                }),
                Step::Work(Work::Picture),
            ],
        ));
    }

    /// What a renewal sends: the interruption, the reset and a ready session.
    fn renewal_until_ready() -> Vec<Step> {
        vec![
            Step::Send(Signal::Reconnecting),
            Step::Input(EngineInput::Cancel),
            Step::LetGo,
            Step::Work(Work::Picture),
            Step::Work(Work::Reset),
            event(EngineEvent::Ready),
        ]
    }

    fn finish_the_task() -> Vec<Step> {
        vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            task_call("t9", "finish", Some(r#"{"summary":"opened it"}"#)),
            Step::InputWhere("finish answered", |input| is_task_result(input, "The task is finished", true)),
            reply_done("completed"),
        ]
    }

    #[test]
    fn a_renewed_session_is_told_a_paused_task_waits() {
        let mut steps = planned_session();
        for _ in 0..2 {
            steps.extend(idle_reply());
            steps.push(Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on));
        }
        steps.extend(idle_reply());
        steps.push(Step::WorkWhere("the text that says the task is paused", is_nudge_that_it_is_paused));
        steps.push(Step::Check("the task is paused", |shared| !shared.task().is_running()));
        steps.extend(renewal_until_ready());
        steps.push(Step::InputWhere("the card, saying the task is paused", |input| {
            matches!(input, EngineInput::Context(text)
                if text.contains("Task: find an ML course")
                    && text.contains("The task is paused")
                    && !text.contains("Carry on"))
        }));
        steps.push(Step::Work(Work::Picture));
        steps.push(Step::Quiet);
        Harness::start(&[]).play(steps);
    }

    #[test]
    fn a_renewal_after_the_task_finished_sends_no_card() {
        let mut steps = planned_session();
        steps.extend(finish_the_task());
        steps.extend(renewal_until_ready());
        steps.push(Step::Work(Work::Picture));
        // No context was sent: the model's next input would show up here.
        steps.push(Step::Quiet);
        Harness::start(&[]).play(steps);
    }

    #[test]
    fn a_renewal_after_the_task_finished_sends_only_the_conversation() {
        let mut steps = vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Work(Work::Say("find an ML course".to_owned())),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            task_call("t1", "plan", Some(PLAN)),
            Step::InputWhere("the plan is answered", |input| is_task_result(input, "Planned", true)),
            event(EngineEvent::AssistantText("Looking now.".to_owned())),
            reply_done("completed"),
        ];
        steps.extend(finish_the_task());
        steps.extend(renewal_until_ready());
        steps.push(Step::InputWhere("only the conversation", |input| {
            matches!(input, EngineInput::Context(text)
                if text.contains("Looking now.") && !text.contains("Task:") && !text.contains("A task was under way"))
        }));
        steps.push(Step::Work(Work::Picture));
        steps.push(Step::Quiet);
        Harness::start(&["--say", "find an ML course"]).play(steps);
    }

    #[test]
    fn two_renewals_in_a_row_each_get_the_task_card() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        for _ in 0..2 {
            let mut steps = renewal_until_ready();
            steps.push(Step::InputWhere("the task card", |input| {
                matches!(input, EngineInput::Context(text)
                    if text.contains("Task: find an ML course") && text.contains("Carry on from the current step"))
            }));
            steps.push(Step::Work(Work::Picture));
            harness.play(steps);
        }
    }

    #[test]
    fn a_renewal_with_a_task_but_no_conversation_sends_only_the_card() {
        let mut steps = planned_session();
        steps.extend(renewal_until_ready());
        steps.push(Step::InputWhere("the card alone", |input| {
            matches!(input, EngineInput::Context(text)
                if text.starts_with("A task was under way when the connection was renewed.")
                    && text.contains("Task: find an ML course"))
        }));
        steps.push(Step::Work(Work::Picture));
        Harness::start(&[]).play(steps);
    }

    #[test]
    fn a_renewal_hands_over_the_conversation_first_and_the_card_second() {
        let mut steps = vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Work(Work::Say("find an ML course".to_owned())),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::AssistantText("Looking now.".to_owned())),
            task_call("t1", "plan", Some(PLAN)),
            Step::InputWhere("the plan is answered", |input| is_task_result(input, "Planned", true)),
            reply_done("completed"),
        ];
        steps.extend(renewal_until_ready());
        steps.push(Step::InputWhere("the conversation, then the card", |input| {
            matches!(input, EngineInput::Context(text)
                if matches!((text.find("Looking now."), text.find("Task: find an ML course")),
                    (Some(talk), Some(card)) if talk < card))
        }));
        steps.push(Step::Work(Work::Picture));
        Harness::start(&["--say", "find an ML course"]).play(steps);
    }

    #[test]
    fn a_plan_is_answered_with_the_card_and_asks_for_a_reply() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            busy_session(),
            vec![
                task_call("t1", "plan", Some(PLAN)),
                Step::InputWhere("a result that starts with Planned and holds the card", |input| {
                    is_task_result(input, "Planned", true)
                        && matches!(input, EngineInput::CallResult { report, .. }
                            if report.contains("Task: find an ML course") && report.contains("search"))
                }),
                Step::Check("a reply is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
                Step::Quiet,
            ],
        ));
    }

    #[test]
    fn a_task_call_with_unreadable_arguments_is_refused_in_its_result() {
        Harness::start(&[]).play(then(
            busy_session(),
            vec![
                task_call("t1", "plan", None),
                Step::InputWhere("a refusal", |input| is_task_result(input, "Not done:", true)),
            ],
        ));
    }

    #[test]
    fn an_idle_reply_while_a_task_runs_nudges_the_model() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(then(
            idle_reply(),
            vec![
                Step::WorkWhere("a reminder to carry on with step 1", is_nudge_to_carry_on),
                Step::Check("a reply is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
                Step::Quiet,
            ],
        ));
    }

    #[test]
    fn an_idle_reply_with_no_task_sends_no_nudge() {
        Harness::start(&[]).play(then(busy_session(), then(idle_reply(), vec![Step::Quiet])));
    }

    #[test]
    fn a_reply_that_made_a_call_is_not_nudged() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            command("c1", "click 1,1"),
            Step::Work(line("c1", "click 1,1", 0)),
            reply_done("completed"),
            Step::Quiet,
        ]);
    }

    #[test]
    fn nothing_nudges_while_the_person_is_speaking() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(vec![
            event(EngineEvent::SpeechStarted),
            Step::Check("heard", |shared| shared.is_person_speaking.load(Ordering::SeqCst)),
        ]);
        harness.play(then(idle_reply(), vec![Step::Quiet]));
    }

    #[test]
    fn after_two_nudges_without_progress_the_third_idle_reply_pauses_the_task() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        for _ in 0..2 {
            harness.play(then(
                idle_reply(),
                vec![Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on)],
            ));
        }
        harness.play(then(
            idle_reply(),
            vec![Step::WorkWhere("the text that says the task is paused", is_nudge_that_it_is_paused)],
        ));
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        harness
            .play(vec![Step::Check("the task is no longer running", |shared| !shared.task().is_running())]);
    }

    #[test]
    fn progress_between_nudges_keeps_the_task_going() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        for _ in 0..2 {
            harness.play(then(
                idle_reply(),
                vec![Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on)],
            ));
        }
        // The model records step 1, which is progress.
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            task_call("t2", "step", Some(r#"{"number":1,"state":"done"}"#)),
            Step::InputWhere("step answered", |input| is_task_result(input, "Step 1 is done", true)),
            reply_done("completed"),
        ]);
        harness.play(then(
            idle_reply(),
            vec![Step::WorkWhere(
                "a reminder for step 2",
                |work| matches!(work, Work::Nudge(text) if text.contains("step 2")),
            )],
        ));
    }

    #[test]
    fn the_stop_key_stops_the_task_so_no_nudge_follows() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(then(vec![Step::Send(Signal::StopKey)], pause_by_person()));
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        harness.play(vec![Step::Check("the task is not running", |shared| !shared.task().is_running())]);
    }

    #[test]
    fn a_task_nudge_while_paused_sends_nothing_and_comes_once_listening_again() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        // Paused with the task still running, which Esc Esc never leaves behind (it stops the
        // task), so every path that could nudge the model must check the pause on its own.
        harness.play(vec![Step::Check("paused with a running task", |shared| {
            shared.is_paused.store(true, Ordering::SeqCst);
            shared.task().is_running()
        })]);
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        harness.play(vec![Step::Send(Signal::TaskCheck), Step::Quiet]);
        harness.play(vec![Step::Check("nothing is awaited from the model", |shared| {
            !shared.is_reply_expected.load(Ordering::SeqCst)
        })]);
        // Listening again, the model gets the screen, and the next idle reply nudges it on.
        harness.play(vec![Step::Send(Signal::StopKey), Step::Work(Work::Picture)]);
        harness.play(then(
            idle_reply(),
            vec![Step::WorkWhere("a reminder to carry on with step 1", is_nudge_to_carry_on), Step::Quiet],
        ));
    }

    #[test]
    fn a_task_call_from_before_an_interruption_is_refused_without_touching_the_task() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            then(
                busy_session(),
                vec![
                    command("c1", "click 1,1"),
                    Step::Work(line("c1", "click 1,1", 0)),
                    Step::Send(Signal::StopKey),
                ],
            ),
            pause_by_person(),
        ));
        harness.play(vec![
            task_call("t1", "plan", Some(PLAN)),
            Step::InputWhere("a refusal that says the person interrupted and asks for no reply", |input| {
                matches!(
                    input,
                    EngineInput::CallResult { report, picture: None, zoom: None, should_reply: false, .. }
                        if *report == format!("Not done: {}.", batch::INTERRUPTED)
                )
            }),
            Step::Check("no reply is awaited", |shared| !shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Check("the desk was not touched", |shared| shared.task().task().is_none()),
            Step::Quiet,
        ]);
    }

    /// A task is planned, then the person asks for something else while the reply runs: the
    /// reply is cancelled and a new one asked for.
    fn planned_then_person_interrupts() -> Vec<Step> {
        then(
            then(
                planned_session(),
                vec![
                    event(EngineEvent::ResponseStarted { is_cancelled: false }),
                    command("c1", "click 1,1"),
                    Step::Work(line("c1", "click 1,1", 0)),
                    event(EngineEvent::SpeechStarted),
                    Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
                    event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
                    event(EngineEvent::UserText {
                        item_id: "i1".to_owned(),
                        text: "stop, open mail instead".to_owned(),
                    }),
                ],
            ),
            vec![
                Step::Input(EngineInput::Cancel),
                Step::LetGo,
                Step::Work(Work::Picture),
                Step::Work(Work::Reply),
            ],
        )
    }

    #[test]
    fn a_batch_of_an_older_turn_does_not_carry_the_task_on() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_then_person_interrupts());
        harness.play(vec![
            Step::Check("the person's request paused the task", |shared| {
                !shared.task().is_running() && shared.task().task().is_some_and(|task| task.calls() == 1)
            }),
            finished("c1"),
            Step::Work(Work::Finish { call_id: "c1".to_owned(), turn: 0, is_complete: true }),
            Step::Check("the stale batch did not count or resume the task", |shared| {
                !shared.task().is_running() && shared.task().task().is_some_and(|task| task.calls() == 1)
            }),
        ]);
    }

    #[test]
    fn after_the_person_speaks_an_idle_reply_is_not_nudged_until_the_model_records_a_step() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_then_person_interrupts());
        harness.play(vec![reply_done("cancelled")]);
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        // An act alone may be for something else the person asked: the task still waits.
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            command("c3", "click 6,6"),
            Step::Work(line("c3", "click 6,6", 1)),
            finished("c3"),
            Step::Work(Work::Finish { call_id: "c3".to_owned(), turn: 1, is_complete: true }),
            Step::Check("the task still waits", |shared| !shared.task().is_running()),
            reply_done("completed"),
        ]);
        // The model records a step at the person's word: the task carries on and is nudged again.
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            task_call("t3", "step", Some(r#"{"number":1,"state":"doing"}"#)),
            Step::InputWhere("answered", |input| is_task_result(input, "Step 1 is doing", true)),
            Step::Check("the task runs again", |shared| shared.task().is_running()),
            reply_done("completed"),
        ]);
        harness.play(then(
            idle_reply(),
            vec![Step::WorkWhere("a reminder to carry on", |work| matches!(work, Work::Nudge(_)))],
        ));
    }

    #[test]
    fn a_word_of_agreement_while_paused_lets_the_task_carry_on() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::SpeechStarted),
            Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            event(EngineEvent::UserText { item_id: "i1".to_owned(), text: "Yeah.".to_owned() }),
            Step::Input(EngineInput::Reply),
            Step::Check("the task still runs", |shared| shared.task().is_running()),
        ]);
    }

    #[test]
    fn a_task_call_after_the_person_spoke_resumes_the_task() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_then_person_interrupts());
        harness.play(vec![
            reply_done("cancelled"),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            task_call("t2", "step", Some(r#"{"number":1,"state":"done"}"#)),
            Step::InputWhere("answered", |input| is_task_result(input, "Step 1 is done", true)),
            Step::Check("the task runs again", |shared| shared.task().is_running()),
        ]);
    }

    #[test]
    fn going_to_sleep_stops_the_task_so_nothing_nudges_it() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(then(vec![Step::Send(Signal::Asleep)], interruption()));
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        harness.play(vec![Step::Check("the task was stopped", |shared| {
            !shared.task().is_running() && shared.task().task().is_some_and(|task| !task.is_open())
        })]);
    }

    #[test]
    fn with_exit_when_idle_a_running_task_is_nudged_instead_of_ending_the_session() {
        let mut harness = Harness::start(&["--exit-when-idle", "--linger", "0"]);
        harness.play(planned_session());
        harness.play(then(
            idle_reply(),
            vec![Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on), Step::Quiet],
        ));
        // Once the model finishes the task, the next idle reply ends the session.
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            task_call("t2", "finish", Some(r#"{"summary":"opened it"}"#)),
            Step::InputWhere("finish answered", |input| is_task_result(input, "The task is finished", true)),
            reply_done("completed"),
            Step::Quiet,
        ]);
        harness.play(then(idle_reply(), vec![Step::Ends(Ending::Exit(0))]));
    }

    #[test]
    fn with_exit_when_idle_a_paused_task_lets_the_session_end() {
        let mut harness = Harness::start(&["--exit-when-idle", "--linger", "0"]);
        harness.play(planned_session());
        for _ in 0..2 {
            harness.play(then(
                idle_reply(),
                vec![Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on)],
            ));
        }
        harness
            .play(then(idle_reply(), vec![Step::WorkWhere("the paused text", is_nudge_that_it_is_paused)]));
        harness.play(then(idle_reply(), vec![Step::Ends(Ending::Exit(0))]));
    }

    #[test]
    fn a_repeating_task_starts_its_next_round_when_the_time_comes() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            busy_session(),
            vec![
                task_call(
                    "t1",
                    "plan",
                    Some(r#"{"goal":"watch","steps":["look"],"until":"it changes","every_seconds":1}"#),
                ),
                Step::InputWhere("planned", |input| is_task_result(input, "Planned", true)),
                reply_done("completed"),
                event(EngineEvent::ResponseStarted { is_cancelled: false }),
                task_call("t2", "step", Some(r#"{"number":1,"state":"done"}"#)),
                Step::InputWhere("step answered", |input| is_task_result(input, "Step 1 is done", true)),
                reply_done("completed"),
            ],
        ));
        // The round is done and the model says nothing: the app waits, then starts round 2.
        harness.play(then(
            idle_reply(),
            vec![Step::WorkWhere(
                "round 2 begins",
                |work| matches!(work, Work::Nudge(text) if text.contains("Round 2")),
            )],
        ));
    }

    #[test]
    fn a_round_signal_with_no_task_does_nothing() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::TaskCheck),
            Step::Quiet,
        ]);
    }

    fn is_tell_that_it_is_stopped(work: &Work) -> bool {
        matches!(work, Work::Tell { text, .. } if text.contains("stopped the task"))
    }

    fn is_tell_that_the_person_took_over(work: &Work) -> bool {
        matches!(work, Work::Tell { text, .. } if text.contains("you have the Mac"))
    }

    /// The person takes over a running task: the assistant is interrupted, told why, and
    /// says so in a reply that asks for nothing.
    fn taken_over() -> Vec<Step> {
        let mut steps = then(
            vec![Step::Send(Signal::TakenOver { at: Duration::ZERO })],
            then(
                interruption(),
                vec![Step::WorkWhere("the text about the takeover", is_tell_that_the_person_took_over)],
            ),
        );
        steps.extend(idle_reply());
        steps
    }

    fn is_tell_that_it_is_paused_by_word(work: &Work) -> bool {
        matches!(work, Work::Tell { text, .. } if text.contains("Paused"))
    }

    fn user_text(item_id: &str, text: &str) -> Step {
        event(EngineEvent::UserText { item_id: item_id.to_owned(), text: text.to_owned() })
    }

    /// The person says `text` while the model is busy with a reply: the sound pauses it first.
    fn said_while_busy(text: &str) -> Vec<Step> {
        vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::SpeechStarted),
            Step::Check("paused", |shared| shared.is_held.load(Ordering::SeqCst)),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            user_text("i1", text),
        ]
    }

    /// The model asks the person a question and waits: nothing is expected and nothing runs.
    fn question_to_the_person() -> Vec<Step> {
        vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::AssistantText("Which one do you mean?".to_owned())),
            reply_done("completed"),
            Step::Check("no reply is awaited", |shared| !shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Quiet,
        ]
    }

    /// The person says `text` while the model is idle: the gate looks at the screen and asks
    /// for a reply as soon as the sound stops.
    fn said_while_idle(text: &str) -> Vec<Step> {
        vec![
            event(EngineEvent::SpeechStarted),
            Step::Work(Work::Picture),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            Step::Work(Work::Reply),
            user_text("i1", text),
        ]
    }

    /// What a task word does to the model: the reply is cancelled, held input is let go, a
    /// fresh picture is taken, and the model is told what happened.
    fn then_told(check: fn(&Work) -> bool, what: &'static str) -> Vec<Step> {
        then(
            vec![Step::Input(EngineInput::Cancel), Step::LetGo, Step::Work(Work::Picture)],
            vec![Step::WorkWhere(what, check)],
        )
    }

    #[test]
    fn stop_while_busy_ends_the_task_cancels_the_reply_and_tells_the_model() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(said_while_busy("Stop."));
        harness.play(then_told(is_tell_that_it_is_stopped, "the text that says the task was stopped"));
        harness.play(vec![
            Step::Check("the task has ended", |shared| !shared.task().is_open()),
            Step::Check("a reply is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Check("nothing is held", |shared| !shared.is_held.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
        // The model's confirmation is an idle reply: nothing nudges a task that ended.
        harness.play(then(idle_reply(), vec![Step::Quiet]));
    }

    #[test]
    fn stop_while_idle_ends_a_paused_task_cancels_the_reply_and_tells_the_model() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        // The person took over the keyboard, which interrupted the assistant: it is idle.
        harness.play(taken_over());
        harness.play(said_while_idle("Stop."));
        harness.play(then_told(is_tell_that_it_is_stopped, "the text that says the task was stopped"));
        harness.play(vec![Step::Check("the task has ended", |shared| !shared.task().is_open()), Step::Quiet]);
        harness.play(then(idle_reply(), vec![Step::Quiet]));
    }

    #[test]
    fn a_word_after_a_question_of_the_model_goes_to_the_model_not_to_the_shortcut() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(question_to_the_person());
        harness.play(said_while_idle("Cancel."));
        harness.play(vec![
            Step::Check("the task is still open, waiting for the answer", |shared| {
                shared.task().is_open() && shared.task().is_paused()
            }),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_stopped_task_word_is_matched_with_polite_words_around_it() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(said_while_busy("Okay, please stop the task now."));
        harness.play(then_told(is_tell_that_it_is_stopped, "the text that says the task was stopped"));
        harness.play(vec![Step::Check("the task has ended", |shared| !shared.task().is_open())]);
    }

    #[test]
    fn pause_holds_the_task_and_tells_the_model_to_say_paused() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(said_while_busy("Pause."));
        harness.play(then_told(is_tell_that_it_is_paused_by_word, "the text that says to say Paused"));
        harness.play(vec![
            Step::Check("the task is paused and still open", |shared| {
                let desk = shared.task();
                desk.is_open() && desk.is_paused() && !desk.is_running()
            }),
            Step::Quiet,
        ]);
        // The model says "Paused": a spoken reply that is not a question does not nudge.
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            event(EngineEvent::AssistantText("Paused.".to_owned())),
            reply_done("completed"),
            Step::Quiet,
        ]);
    }

    #[test]
    fn continue_after_pause_resumes_and_reminds_the_model_when_no_reply_is_on_its_way() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(said_while_busy("Pause."));
        harness.play(then_told(is_tell_that_it_is_paused_by_word, "the text that says to say Paused"));
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        // The words arrive with no sound before them, so no reply was asked for.
        harness.play(vec![user_text("i2", "Continue.")]);
        harness.play(vec![
            // The word was for the app: it leaves the conversation.
            Step::Input(EngineInput::Discard("i2".to_owned())),
            Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on),
            Step::Check("the task runs again", |shared| shared.task().is_running()),
            Step::Check("a reply is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            Step::Quiet,
        ]);
    }

    #[test]
    fn continue_while_a_reply_is_active_resumes_without_a_reminder() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(said_while_busy("Pause."));
        harness.play(then_told(is_tell_that_it_is_paused_by_word, "the text that says to say Paused"));
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            user_text("i2", "Continue."),
            // Said over a reply: it is answered once that reply ends.
            Step::Input(EngineInput::Reply),
            Step::Check("the task runs again", |shared| shared.task().is_running()),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_click_on_the_menu_bar_menu_is_not_taking_over() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(vec![
            Step::Check("the menu opens", |shared| {
                shared.on_menu_shown(true);
                true
            }),
            Step::Send(Signal::TakenOver { at: Duration::ZERO }),
            Step::Quiet,
            Step::Check("the task still runs", |shared| shared.task().is_running()),
        ]);
    }

    #[test]
    fn a_task_word_inside_a_longer_request_goes_through_the_normal_gate() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(said_while_busy("Stop the music and open Spotify."));
        harness.play(then(interruption(), vec![Step::Work(Work::Reply)]));
        harness.play(vec![
            Step::Check("the task was not stopped", |shared| shared.task().is_open()),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_task_word_with_no_open_task_is_an_ordinary_request() {
        let mut harness = Harness::start(&[]);
        harness.play(busy_session());
        harness.play(vec![
            event(EngineEvent::SpeechStarted),
            event(EngineEvent::SpeechStopped { item_id: "i1".to_owned() }),
            user_text("i1", "Stop."),
        ]);
        harness.play(then(interruption(), vec![Step::Work(Work::Reply)]));
        harness.play(vec![Step::Quiet]);
    }

    #[test]
    fn a_task_word_after_the_task_ended_is_an_ordinary_request() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness
            .play(then(vec![Step::Send(Signal::TaskStop)], then_told(is_tell_that_it_is_stopped, "stopped")));
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        // Idle, so the word is a plain request: a reply was asked for and no news is told.
        harness.play(said_while_idle("Stop."));
        harness.play(vec![Step::Quiet]);
    }

    #[test]
    fn taking_over_pauses_a_running_task_so_no_idle_reply_nudges_it() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        // Taking over also interrupts the assistant, which says why it went quiet.
        harness.play(taken_over());
        harness.play(vec![Step::Check("the task is paused and still open", |shared| {
            let desk = shared.task();
            desk.is_open() && desk.is_paused()
        })]);
        harness.play(then(idle_reply(), vec![Step::Quiet]));
    }

    #[test]
    fn taking_over_with_no_task_does_nothing() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::TakenOver { at: Duration::ZERO }),
            Step::Quiet,
        ]);
    }

    #[test]
    fn a_step_call_does_not_resume_a_task_the_person_took_over_but_continue_does() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(taken_over());
        harness.play(vec![Step::Check("paused", |shared| shared.task().is_paused())]);
        harness.play(vec![
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            task_call("t2", "step", Some(r#"{"number":1,"state":"doing"}"#)),
            Step::InputWhere("step answered, and told to wait", |input| {
                matches!(input, EngineInput::CallResult { report, .. }
                    if report.starts_with("Step 1 is doing") && report.contains("do nothing for it"))
            }),
            Step::Check("the task still waits", |shared| shared.task().is_paused()),
            reply_done("completed"),
        ]);
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        harness.play(vec![
            user_text("i2", "Continue."),
            Step::WorkWhere("a reminder to carry on", |work| matches!(work, Work::Nudge(_))),
            Step::Check("the task runs again", |shared| shared.task().is_running()),
        ]);
    }

    #[test]
    fn the_menu_toggle_pauses_a_running_task_then_resumes_it() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(vec![Step::Send(Signal::TaskToggle(TaskShown::Running))]);
        harness.play(then_told(is_tell_that_it_is_paused_by_word, "the text that says to say Paused"));
        harness.play(vec![Step::Check("the task is paused", |shared| shared.task().is_paused())]);
        // The model answers the news, then the person picks Resume.
        harness.play(then(idle_reply(), vec![Step::Quiet]));
        harness.play(vec![
            Step::Send(Signal::TaskToggle(TaskShown::Paused)),
            Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on),
            Step::Check("the task runs again", |shared| shared.task().is_running()),
        ]);
    }

    #[test]
    fn the_menu_toggle_on_a_running_label_holds_a_task_the_person_took_over() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(taken_over());
        harness.play(vec![
            Step::Check("paused", |shared| shared.task().is_paused()),
            Step::Send(Signal::TaskToggle(TaskShown::Running)),
        ]);
        harness.play(then_told(is_tell_that_it_is_paused_by_word, "the text that says to say Paused"));
        harness.play(vec![
            Step::Check("the task is held, not resumed", |shared| {
                let desk = shared.task();
                desk.is_paused() && !desk.is_running()
            }),
            Step::Quiet,
        ]);
    }

    #[test]
    fn the_menu_toggle_with_no_task_does_nothing() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::TaskToggle(TaskShown::None)),
            Step::Quiet,
        ]);
    }

    #[test]
    fn the_menu_stop_ends_an_open_task_and_tells_the_model() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(vec![Step::Send(Signal::TaskStop)]);
        harness.play(then_told(is_tell_that_it_is_stopped, "the text that says the task was stopped"));
        harness.play(vec![Step::Check("the task has ended", |shared| !shared.task().is_open())]);
    }

    #[test]
    fn the_menu_stop_also_ends_a_paused_task() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        harness.play(taken_over());
        harness.play(vec![Step::Check("paused", |s| s.task().is_paused()), Step::Send(Signal::TaskStop)]);
        harness.play(then_told(is_tell_that_it_is_stopped, "the text that says the task was stopped"));
        harness.play(vec![Step::Check("the task has ended", |shared| !shared.task().is_open())]);
    }

    #[test]
    fn the_menu_stop_with_no_open_task_does_nothing() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::TaskStop),
            Step::Quiet,
        ]);
    }

    #[test]
    fn the_tell_for_a_stuck_pause_is_queued_for_the_worker_not_dropped() {
        let mut harness = Harness::start(&[]);
        harness.play(planned_session());
        for _ in 0..2 {
            harness.play(then(
                idle_reply(),
                vec![Step::WorkWhere("a reminder to carry on", is_nudge_to_carry_on)],
            ));
        }
        harness.play(then(
            idle_reply(),
            vec![
                Step::WorkWhere("the news that the task is paused", is_nudge_that_it_is_paused),
                Step::Check("a reply is awaited", |shared| shared.is_reply_expected.load(Ordering::SeqCst)),
            ],
        ));
    }

    #[test]
    fn switching_language_updates_state_and_requests_session_renewal() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::LanguageChanged(osd_engine::language::Language::French)),
            Step::Check("language switched to French", |shared| {
                shared.language.get() == osd_engine::language::Language::French
            }),
            Step::InputWhere(
                "context note names French",
                |input| matches!(input, EngineInput::Context(text) if text.contains("French")),
            ),
            Step::Input(EngineInput::Renew),
        ]);
    }

    #[test]
    fn switching_display_from_menu_queues_switch_work() {
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            Step::Send(Signal::DisplayChanged(42)),
            Step::Work(Work::SwitchDisplay(42)),
        ]);
    }

    #[test]
    fn pause_input_tool_enters_observe_only_and_only_human_menu_re_enables_control() {
        use osd_engine::control_mode::{self, ControlMode};
        Harness::start(&[]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ToolCall {
                call_id: "c-obs".to_owned(),
                name: control_mode::TOOL_NAME.to_owned(),
                arguments: "{}".to_owned(),
            }),
            Step::Check("entered observe-only", |shared| shared.control_mode.is_observe_only()),
            Step::LetGo,
            Step::InputWhere("tool result confirms observe-only", |input| {
                matches!(input, EngineInput::CallResult { call_id, report, should_reply: true, .. }
                    if call_id == "c-obs" && report.contains("Observe-only mode is ON"))
            }),
            // Human re-enables mouse & keyboard from the menu bar.
            Step::Send(Signal::ControlModeChanged(ControlMode::AllowInput)),
            Step::Check("control re-enabled by human", |shared| !shared.control_mode.is_observe_only()),
            Step::InputWhere("context note informs model control is back", |input| {
                matches!(input, EngineInput::Context(text) if text.contains("Mouse and keyboard control is enabled"))
            }),
        ]);
    }
}
