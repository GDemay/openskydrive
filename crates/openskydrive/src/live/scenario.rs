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
            is_watch_queued: AtomicBool::new(false),
            is_held: AtomicBool::new(false),
            is_reply_expected: AtomicBool::new(false),
            is_replying: AtomicBool::new(false),
            is_person_speaking: AtomicBool::new(false),
            microphone_level: AtomicU32::new(0),
            is_looking: AtomicBool::new(false),
            is_asleep: AtomicBool::new(false),
            inputs,
            turn: AtomicU64::new(0),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        let (work, work_queue) = mpsc::channel();
        let (signals, signal_queue) = mpsc::channel();
        let (let_go, let_go_queue) = mpsc::channel();
        let (ended, ending) = mpsc::channel();
        let playback = osd_audio::Playback::new(SAMPLE_RATE, SAMPLE_RATE);
        // Each scenario has its own flag, so scenarios running side by side never meet.
        let is_shutting_down: &'static AtomicBool = Box::leak(Box::new(AtomicBool::new(false)));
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
            gate: gate::Gate::default(),
            signals: signals.clone(),
            transcript: batch::Transcript::default(),
            has_started: false,
            is_reply_active: false,
            is_reply_interrupted: false,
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

#[cfg(test)]
mod tests {
    use super::*;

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
            interruption(),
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
    fn audio_from_a_stopped_reply_is_not_played() {
        let mut harness = Harness::start(&[]);
        harness.play(then(
            vec![
                event(EngineEvent::Ready),
                Step::Work(Work::Picture),
                event(EngineEvent::ResponseStarted { is_cancelled: false }),
                Step::Send(Signal::StopKey),
            ],
            interruption(),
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
        Harness::start(&[]).play(vec![
            event(EngineEvent::Error("invalid key sk-test-123456789".to_owned())),
            Step::Ends(Ending::Failed(format!(
                "the service rejected the session: {}",
                batch::without_key("invalid key sk-test-123456789")
            ))),
        ]);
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
        Harness::start(&["--exit-when-idle", "--linger", "0"]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            command("c1", "click 1,1"),
            reply_done("completed"),
            Step::Work(line("c1", "click 1,1", 0)),
            Step::Quiet,
            event(EngineEvent::ResponseStarted { is_cancelled: false }),
            reply_done("completed"),
            Step::Ends(Ending::Exit(0)),
        ]);
    }

    #[test]
    fn with_exit_when_idle_a_service_error_with_nothing_running_ends_it() {
        Harness::start(&["--exit-when-idle"]).play(vec![
            event(EngineEvent::Ready),
            Step::Work(Work::Picture),
            event(EngineEvent::Error("rate limited".to_owned())),
            Step::Ends(Ending::Exit(1)),
        ]);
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
            interruption(),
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
            interruption(),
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
            interruption(),
        ));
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
}
