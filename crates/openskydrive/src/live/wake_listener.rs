//! The wake word in a live session (`--wake-word`).
//!
//! While the assistant sleeps the microphone feeds only a recogniser on this Mac and a few
//! seconds of memory: nothing reaches the model, and no picture of the screen is sent. When
//! the name is heard, the words said just before it go to the model as text, then the audio
//! from the name on, then the live microphone, until it sleeps again.

use super::{Shared, Signal, Work};
use crate::session_log;
use osd_audio::speech::{self, LocalSpeech, STANDARD_LANGUAGE};
use osd_audio::{AudioRing, HeardWord, Playback, SpeechAccess, SpeechEnd, SpeechEvent};
use osd_engine::wake::{WakePhrase, words};
use osd_engine::wake_cache::TimedWord;
use osd_engine::wake_gate::{WakeAction, WakeGate, WakeSettings};
use osd_engine::{EngineInput, SAMPLE_RATE};
use osd_input::PersonKey;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak, mpsc};
use std::time::{Duration, Instant};

/// How much microphone audio is kept while asleep. The name is recognised a moment after it
/// is said, and its audio has to be there still when that happens.
const KEPT_AUDIO: Duration = Duration::from_secs(10);
/// How often the gate is asked whether the quiet time is over.
const TICK: Duration = Duration::from_millis(250);
/// The shortest time between two starts of the recogniser after it ended by itself, so a
/// recogniser that keeps failing does not spin.
const RESTART_GAP: Duration = Duration::from_millis(500);
/// A recognition that ends sooner than this without hearing a word has failed: the
/// recogniser is broken, not waiting through a silence (that ends much later).
const QUICK_END: Duration = Duration::from_secs(2);
/// The longest wait between two starts of a recogniser that keeps failing.
const MAX_RESTART_GAP: Duration = Duration::from_secs(30);
/// Failures in a row before the reason goes to the session log.
const FAILURES_BEFORE_LOGGING: u32 = 3;
/// Why the session ends when the name can never be heard and there is no talk key.
const DICTATION_OFF: &str = "the wake word needs Dictation, which is turned off: turn it on in System Settings > Keyboard > Dictation, then start again";
/// What is logged when the name can never be heard but the talk key still works.
const DICTATION_OFF_TALK_KEY: &str = "the name cannot be heard because Dictation is turned off (System Settings > Keyboard > Dictation); holding the talk key still wakes it";
/// How long the talk key must be held on its own to wake the assistant. Option with a
/// letter types a character; that must not wake it.
const TALK_HOLD: Duration = Duration::from_millis(400);
/// How long to wait for the person to answer the Speech Recognition prompt.
const PERMISSION_WAIT: Duration = Duration::from_secs(120);

/// The phrase to listen for: the standard one with its long form ("hey skydrive"), or any
/// other phrase as written. `None` when the phrase is too short or too long to be safe.
pub(super) fn wake_phrase(text: &str) -> Option<WakePhrase> {
    if words(text) == words("hey sky") {
        return Some(WakePhrase::standard());
    }
    WakePhrase::new(text, &[])
}

/// Makes sure the assistant may recognise speech, asking macOS once when it has not asked
/// yet.
///
/// # Errors
/// Returns an error when access is refused or the prompt was not answered in time.
pub(super) fn ensure_access() -> anyhow::Result<()> {
    match speech::access() {
        SpeechAccess::Granted => return Ok(()),
        SpeechAccess::Denied => anyhow::bail!(
            "Speech Recognition is turned off for OpenSkyDrive; turn it on in System Settings > Privacy & Security > Speech Recognition, or start without --wake-word"
        ),
        SpeechAccess::NotAsked => {}
    }
    let (answer, answered) = mpsc::channel();
    speech::request_access(move |is_granted| {
        let _ = answer.send(is_granted);
    });
    match answered.recv_timeout(PERMISSION_WAIT) {
        Ok(true) => Ok(()),
        Ok(false) => anyhow::bail!("Speech Recognition was not allowed, so the wake word cannot be used"),
        Err(_) => anyhow::bail!("the Speech Recognition prompt was not answered"),
    }
}

/// What the audio thread and the wake thread share. One lock, so the audio sent on a wake
/// and the live audio after it reach the model in the order they were heard.
struct State {
    gate: WakeGate,
    ring: AudioRing,
    /// A wake not yet passed on because the session was not ready (starting, or renewing).
    /// The kept audio from `audio_from` on still holds the request when it is.
    held_wake: Option<HeldWake>,
    talk_key: TalkKey,
    /// Where the kept audio stood when the talk key went down: the request starts there.
    talk_key_audio: Duration,
    /// When to start the recogniser again after it ends.
    pacer: RestartPacer,
    /// Dictation is off: the recogniser is not started again.
    is_recogniser_off: bool,
    /// The last failure written to the session log, so a repeated one is written once.
    logged_failure: Option<String>,
}

struct HeldWake {
    audio_from: Duration,
    said_before: String,
}

/// When to start the recogniser again after it ended. A recognition that ends at once
/// without hearing anything means the recogniser is failing, not that the room is quiet:
/// each failure in a row doubles the wait, up to [`MAX_RESTART_GAP`], so it neither spins
/// nor fills the log.
#[derive(Debug)]
struct RestartPacer {
    /// When the current recognition started.
    started: Instant,
    /// It has reported words.
    has_heard: bool,
    failures_in_a_row: u32,
}

impl RestartPacer {
    fn new(now: Instant) -> Self {
        Self { started: now, has_heard: false, failures_in_a_row: 0 }
    }

    /// A new recognition started at `now`.
    fn started(&mut self, now: Instant) {
        self.started = now;
        self.has_heard = false;
    }

    /// The current recognition reported words: the recogniser works.
    fn heard(&mut self) {
        self.has_heard = true;
        self.failures_in_a_row = 0;
    }

    /// The current recognition ended at `now`. Returns how long after its start the next
    /// one may begin.
    fn ended(&mut self, now: Instant) -> Duration {
        let lasted = now.saturating_duration_since(self.started);
        if self.has_heard || lasted >= QUICK_END {
            self.failures_in_a_row = 0;
            return RESTART_GAP;
        }
        self.failures_in_a_row = self.failures_in_a_row.saturating_add(1);
        let doublings = self.failures_in_a_row.saturating_sub(1).min(16);
        RESTART_GAP.saturating_mul(1 << doublings).min(MAX_RESTART_GAP)
    }

    /// The recogniser has failed often enough in a row to tell the person why.
    fn is_failing(&self) -> bool {
        self.failures_in_a_row >= FAILURES_BEFORE_LOGGING
    }
}

/// The failure to write to the session log, if any: only once the recogniser is failing,
/// and only when it differs from the last one written. Hearing words clears `logged`, so
/// the same failure is written again after a recovery.
fn failure_to_log_once(pacer: &RestartPacer, logged: &mut Option<String>, reason: String) -> Option<String> {
    if !pacer.is_failing() || logged.as_deref() == Some(reason.as_str()) {
        return None;
    }
    *logged = Some(reason.clone());
    Some(reason)
}

/// What to do when macOS says Dictation is off, so the name can never be heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DictationOff {
    /// Nothing else can wake the assistant: end the session and say why.
    EndSession,
    /// The talk key still wakes it: carry on without the recogniser.
    KeepTalkKey,
}

impl DictationOff {
    fn when(is_talk_key_on: bool) -> Self {
        if is_talk_key_on { Self::KeepTalkKey } else { Self::EndSession }
    }
}

/// The talk key: held on its own for [`TALK_HOLD`], it wakes the assistant once. Letting
/// go does not send it to sleep, so the reply is not cut off; the quiet time or "go to
/// sleep" ends the conversation as after the name.
#[derive(Debug, Default)]
struct TalkKey {
    /// When the key went down, while it is held and nothing else was pressed.
    down_since: Option<Instant>,
    /// A hold long enough was let go before the wake thread looked: it still counts.
    is_due: bool,
}

impl TalkKey {
    fn down(&mut self, now: Instant) {
        self.down_since = Some(now);
    }

    fn up(&mut self, now: Instant) {
        if self.down_since.is_some_and(|since| now.saturating_duration_since(since) >= TALK_HOLD) {
            self.is_due = true;
        }
        self.down_since = None;
    }

    /// Another key while the talk key is held: the person is typing a character.
    fn other_key(&mut self) {
        self.down_since = None;
    }

    /// True once per hold, when the key has been held long enough.
    fn is_held_long_enough(&mut self, now: Instant) -> bool {
        if std::mem::take(&mut self.is_due) {
            return true;
        }
        let is_long_enough =
            self.down_since.is_some_and(|since| now.saturating_duration_since(since) >= TALK_HOLD);
        if is_long_enough {
            self.down_since = None;
        }
        is_long_enough
    }

    fn clear(&mut self) {
        *self = Self::default();
    }
}

/// What a step of the wake thread did.
enum Outcome {
    Nothing,
    Woke { words_before: usize },
    Slept,
}

/// Listens for the name and opens the microphone to the model while awake. Recognition stops
/// when it is dropped.
pub(super) struct WakeListener {
    state: Arc<Mutex<State>>,
    speech: Arc<LocalSpeech>,
    shared: Arc<Shared>,
    is_ready: Arc<AtomicBool>,
    work: mpsc::Sender<Work>,
    signals: mpsc::Sender<Signal>,
    /// For the chime; `None` when there is to be no chime.
    playback: Option<Playback>,
    /// True with `--talk-key`: holding right Option wakes the assistant.
    is_talk_key_on: bool,
}

/// Configuration for starting a [`WakeListener`].
pub(super) struct WakeOptions {
    pub(super) phrase: WakePhrase,
    pub(super) language: osd_engine::language::Language,
    pub(super) is_talk_key_on: bool,
}

impl WakeListener {
    /// Starts listening. The assistant starts asleep.
    ///
    /// # Errors
    /// Returns an error when this Mac cannot recognise speech without the network.
    pub(super) fn start(
        options: WakeOptions,
        shared: Arc<Shared>,
        is_ready: Arc<AtomicBool>,
        work: mpsc::Sender<Work>,
        signals: mpsc::Sender<Signal>,
        playback: Option<Playback>,
    ) -> anyhow::Result<Arc<Self>> {
        let (events, event_queue) = mpsc::channel();
        let locale = options.language.bcp47().unwrap_or(STANDARD_LANGUAGE);
        let speech = LocalSpeech::start(SAMPLE_RATE, locale, move |recognition, event| {
            // A closed channel means the session is over.
            let _ = events.send((recognition, event));
        })?;
        shared.is_asleep.store(true, Ordering::SeqCst);
        let listener = Arc::new(Self {
            state: Arc::new(Mutex::new(State {
                gate: WakeGate::new(options.phrase, WakeSettings::default()),
                ring: AudioRing::new(SAMPLE_RATE, KEPT_AUDIO),
                held_wake: None,
                talk_key: TalkKey::default(),
                talk_key_audio: Duration::ZERO,
                pacer: RestartPacer::new(Instant::now()),
                is_recogniser_off: false,
                logged_failure: None,
            })),
            speech: Arc::new(speech),
            shared,
            is_ready,
            work,
            signals,
            playback,
            is_talk_key_on: options.is_talk_key_on,
        });
        session_log::record("wake", "asleep until the name is heard");
        // Hold only a weak reference: `self.speech` owns the sender for `event_queue`, so a strong
        // reference here would keep the listener and this thread alive forever.
        let thread_listener = Arc::downgrade(&listener);
        std::thread::spawn(move || {
            run_loop(
                thread_listener,
                &event_queue,
                TICK,
                WakeListener::step,
                WakeListener::restart_recogniser,
            );
        });
        Ok(listener)
    }

    /// Takes microphone audio. The recogniser always hears it; the model only while awake.
    pub(super) fn hear(&self, samples: Vec<i16>) {
        self.speech.feed(&samples);
        let mut state = self.lock();
        state.ring.push(&samples);
        // Not while a wake waits to be passed on: the kept audio goes first.
        let is_open = state.gate.is_awake() && state.held_wake.is_none();
        if let Some(input) = live_audio(is_open, self.is_ready.load(Ordering::SeqCst), samples) {
            self.shared.send(input);
        }
    }

    /// Takes a key the person pressed, for the talk key.
    pub(super) fn on_key(&self, key: PersonKey) {
        let now = Instant::now();
        let mut state = self.lock();
        match key {
            PersonKey::TalkKeyDown if self.is_talk_key_on => {
                state.talk_key.down(now);
                state.talk_key_audio = state.ring.heard();
            }
            PersonKey::TalkKeyDown => {}
            PersonKey::TalkKeyUp => state.talk_key.up(now),
            // Option with a letter or a click (Option-drag) is not a call.
            PersonKey::Pressed | PersonKey::Stop | PersonKey::Clicked => state.talk_key.other_key(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn restart_recogniser(&self) {
        self.speech.restart();
        self.lock().pacer.started(Instant::now());
    }

    /// Handles one event, or a tick when there is none. Returns how long after the current
    /// recognition's start the recogniser should be started again, when it has ended.
    fn step(&self, event: Option<(u64, SpeechEvent)>) -> Option<Duration> {
        // An event of a recognition already replaced says nothing about the current
        // one; acting on its end would cancel the recognition that replaced it.
        let event = event
            .and_then(|(recognition, event)| (recognition == self.speech.recognition()).then_some(event));
        let mut restart_after = None;
        let mut is_newly_off = false;
        let mut failure_to_log = None;
        let outcome = {
            let mut state = self.lock();
            let now = state.ring.heard();
            if self.is_conversation_going_on() {
                state.gate.note_activity(now);
            }
            let action = match event {
                Some(SpeechEvent::Partial(heard)) => {
                    // Only words prove the recogniser works: an empty result says nothing.
                    if !heard.is_empty() {
                        state.pacer.heard();
                        state.logged_failure = None;
                    }
                    state.gate.heard(timed(heard), false, now)
                }
                Some(SpeechEvent::Final(heard)) => {
                    if !heard.is_empty() {
                        state.pacer.heard();
                        state.logged_failure = None;
                    }
                    restart_after = Some(state.pacer.ended(Instant::now()));
                    state.gate.heard(timed(heard), true, now)
                }
                Some(SpeechEvent::Ended(SpeechEnd::DictationOff)) => {
                    is_newly_off = !state.is_recogniser_off;
                    state.is_recogniser_off = true;
                    state.gate.new_utterance();
                    None
                }
                Some(SpeechEvent::Ended(SpeechEnd::Other(reason))) => {
                    tracing::debug!(reason, "the recogniser ended");
                    restart_after = Some(state.pacer.ended(Instant::now()));
                    let State { pacer, logged_failure, .. } = &mut *state;
                    failure_to_log = failure_to_log_once(pacer, logged_failure, reason);
                    state.gate.new_utterance();
                    None
                }
                None => None,
            };
            let action = action
                .or_else(|| {
                    let from = state.talk_key_audio;
                    let is_held = state.talk_key.is_held_long_enough(Instant::now());
                    is_held.then(|| state.gate.wake_now(now)).flatten().map(|wake| from_key_down(wake, from))
                })
                .or_else(|| state.gate.tick(now));
            self.apply(&mut state, action)
        };
        self.after(outcome);
        if is_newly_off {
            self.dictation_is_off();
        }
        if let Some(reason) = failure_to_log {
            session_log::record(
                "wake",
                &format!("the speech recogniser keeps stopping ({reason}); trying again less often"),
            );
            tracing::warn!(reason, "the speech recogniser keeps stopping");
        }
        restart_after
    }

    /// Dictation is off, so the recogniser can never hear the name. Says so, and ends the
    /// session unless the talk key can still wake it.
    fn dictation_is_off(&self) {
        match DictationOff::when(self.is_talk_key_on) {
            DictationOff::EndSession => {
                // Through the conductor, which lets go of held keys and buttons first.
                let _ = self.signals.send(Signal::Failed(DICTATION_OFF.to_owned()));
            }
            DictationOff::KeepTalkKey => {
                session_log::record("wake", DICTATION_OFF_TALK_KEY);
                tracing::warn!("{DICTATION_OFF_TALK_KEY}");
            }
        }
    }

    /// True while the assistant is answering or acting, or the person is being heard.
    fn is_conversation_going_on(&self) -> bool {
        [
            &self.shared.is_replying,
            &self.shared.is_reply_expected,
            &self.shared.is_executing,
            &self.shared.is_person_speaking,
        ]
        .iter()
        .any(|flag| flag.load(Ordering::SeqCst))
            // A running task is a conversation still going on, even while it waits between
            // rounds: a quiet spell must not put it to sleep (and so stop it).
            || self.shared.task().is_running()
            // So is a chess game while the opponent thinks.
            || self.shared.is_chess_game_going_on()
    }

    /// What has to happen under the lock, so no live audio slips in before the audio kept.
    fn apply(&self, state: &mut State, action: Option<WakeAction>) -> Outcome {
        match action {
            Some(WakeAction::Wake { audio_from, said_before }) => {
                state.held_wake = Some(HeldWake { audio_from, said_before });
            }
            Some(WakeAction::Sleep) => {
                state.held_wake = None;
                state.talk_key.clear();
                self.shared.is_asleep.store(true, Ordering::SeqCst);
                self.shared.send(EngineInput::ClearAudio);
                return Outcome::Slept;
            }
            None => {}
        }
        // A wake is passed on once the session can take it: at once, or when it is ready.
        let is_ready = self.is_ready.load(Ordering::SeqCst);
        if !is_ready || !state.gate.is_awake() {
            return Outcome::Nothing;
        }
        let Some(wake) = state.held_wake.take() else { return Outcome::Nothing };
        for input in wake_inputs(&wake.said_before, state.ring.since(wake.audio_from), is_ready) {
            self.shared.send(input);
        }
        self.shared.is_asleep.store(false, Ordering::SeqCst);
        Outcome::Woke { words_before: words(&wake.said_before).len() }
    }

    /// What can happen after the lock is let go.
    fn after(&self, outcome: Outcome) {
        let is_waking = match outcome {
            Outcome::Nothing => return,
            Outcome::Woke { words_before } => {
                // The count only: what was said stays out of the log.
                session_log::record("wake", &format!("awake ({words_before} words before the name)"));
                // The model has had no picture while asleep.
                let _ = self.work.send(Work::Picture);
                true
            }
            Outcome::Slept => {
                session_log::record("wake", "asleep");
                // Stops what is being said or done.
                let _ = self.signals.send(Signal::Asleep);
                false
            }
        };
        if let Some(playback) = &self.playback {
            playback.push(&chime(is_waking, SAMPLE_RATE));
        }
    }
}

/// Drives the wake thread until `events` disconnects or `listener` is dropped. When `step`
/// asks for a restart it gives the time after the last start before which it must not
/// happen; the loop keeps handling events and ticks while it waits, so the talk key and
/// the quiet time still work during a long back-off.
fn run_loop<T, E>(
    listener: Weak<T>,
    events: &mpsc::Receiver<E>,
    tick: Duration,
    step: impl Fn(&T, Option<E>) -> Option<Duration>,
    restart: impl Fn(&T),
) {
    let mut last_restart = Instant::now();
    let mut restart_at: Option<Instant> = None;
    loop {
        let wait = restart_at.map_or(tick, |at| at.saturating_duration_since(Instant::now()).min(tick));
        let event = match events.recv_timeout(wait) {
            Ok(event) => Some(event),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Some(active) = listener.upgrade() else { return };
        if let Some(gap) = step(&active, event) {
            // A restart already planned stands: one recognition ends once.
            restart_at.get_or_insert(last_restart + gap);
        }
        drop(active);
        if restart_at.is_some_and(|at| Instant::now() >= at) {
            let Some(active) = listener.upgrade() else { return };
            restart_at = None;
            restart(&active);
            last_restart = Instant::now();
        }
    }
}

/// A wake by the talk key sends the audio from when the key went down: people start
/// talking as they press it, before the hold is long enough.
fn from_key_down(wake: WakeAction, key_down: Duration) -> WakeAction {
    match wake {
        WakeAction::Wake { audio_from, said_before } => {
            WakeAction::Wake { audio_from: audio_from.min(key_down), said_before }
        }
        WakeAction::Sleep => WakeAction::Sleep,
    }
}

/// What live microphone audio becomes: sent only while awake and once the session is ready.
fn live_audio(is_awake: bool, is_ready: bool, samples: Vec<i16>) -> Option<EngineInput> {
    (is_awake && is_ready).then_some(EngineInput::Audio(samples))
}

/// What to send on a wake, in this order: the words said before the name, as text, then the
/// audio kept from just before the name. Nothing before the session is ready: it would reach
/// a session without its instructions, and the live audio follows soon after anyway.
fn wake_inputs(said_before: &str, kept_audio: Vec<i16>, is_ready: bool) -> Vec<EngineInput> {
    if !is_ready {
        return Vec::new();
    }
    let words = (!said_before.trim().is_empty()).then(|| EngineInput::Words(said_before.to_owned()));
    words.into_iter().chain([EngineInput::Audio(kept_audio)]).collect()
}

fn timed(heard: Vec<HeardWord>) -> Vec<TimedWord> {
    heard.into_iter().map(|word| TimedWord::new(&word.text, word.at)).collect()
}

/// Two short soft notes at `rate`: rising on waking, falling on going to sleep.
fn chime(is_rising: bool, rate: u32) -> Vec<i16> {
    const NOTE: Duration = Duration::from_millis(90);
    const VOLUME: f64 = 0.12;
    let (low, high) = (660.0, 880.0);
    let notes = if is_rising { [low, high] } else { [high, low] };
    let length = (NOTE.as_secs_f64() * f64::from(rate)) as usize;
    let fade = (length / 6).max(1);
    notes
        .iter()
        .flat_map(|&frequency| {
            (0..length).map(move |index| {
                let edge = index.min(length - 1 - index);
                let envelope = (edge as f64 / fade as f64).min(1.0);
                let phase = std::f64::consts::TAU * frequency * index as f64 / f64::from(rate);
                (phase.sin() * envelope * VOLUME * f64::from(i16::MAX)) as i16
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn a_long_enough_hold_let_go_before_the_next_look_still_wakes() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        key.up(start + TALK_HOLD + Duration::from_millis(50));
        assert!(key.is_held_long_enough(start + TALK_HOLD + Duration::from_millis(100)));
        assert!(!key.is_held_long_enough(start + TALK_HOLD + Duration::from_millis(200)), "once");
    }

    #[test]
    fn a_short_hold_let_go_does_not_count_later() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        key.up(start + Duration::from_millis(100));
        assert!(!key.is_held_long_enough(start + Duration::from_millis(400)));
    }

    #[test]
    fn clearing_the_talk_key_drops_any_pending_hold() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        key.up(start + TALK_HOLD + Duration::from_millis(50));
        key.clear();
        assert!(!key.is_held_long_enough(start + TALK_HOLD + Duration::from_millis(100)));
    }

    #[test]
    fn a_talk_key_wake_sends_the_audio_from_the_key_going_down() {
        let wake = WakeAction::Wake { audio_from: Duration::from_millis(5600), said_before: String::new() };
        assert_eq!(
            from_key_down(wake, Duration::from_millis(5000)),
            WakeAction::Wake { audio_from: Duration::from_millis(5000), said_before: String::new() }
        );
        assert_eq!(from_key_down(WakeAction::Sleep, Duration::ZERO), WakeAction::Sleep);
    }

    #[test]
    fn holding_the_talk_key_long_enough_wakes_once() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        assert!(!key.is_held_long_enough(start + Duration::from_millis(249)));
        assert!(key.is_held_long_enough(start + TALK_HOLD));
        assert!(!key.is_held_long_enough(start + Duration::from_secs(5)), "once per hold");
    }

    #[test]
    fn a_short_tap_or_option_with_a_letter_does_not_wake() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        key.up(start);
        assert!(!key.is_held_long_enough(start + Duration::from_secs(1)));
        key.down(start);
        key.other_key();
        assert!(!key.is_held_long_enough(start + Duration::from_secs(1)));
    }

    #[test]
    fn a_new_hold_after_letting_go_wakes_again() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        assert!(key.is_held_long_enough(start + TALK_HOLD));
        key.up(start);
        let again = start + Duration::from_secs(3);
        key.down(again);
        assert!(key.is_held_long_enough(again + TALK_HOLD));
    }

    #[test]
    fn nothing_held_never_wakes() {
        let mut key = TalkKey::default();
        assert!(!key.is_held_long_enough(Instant::now()));
        key.up(Instant::now());
        key.other_key();
        assert!(!key.is_held_long_enough(Instant::now() + Duration::from_secs(9)));
    }

    #[test]
    fn a_second_down_without_an_up_restarts_the_hold() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        let again = start + Duration::from_millis(200);
        key.down(again);
        assert!(!key.is_held_long_enough(start + TALK_HOLD));
        assert!(key.is_held_long_enough(again + TALK_HOLD));
    }

    #[test]
    fn an_up_without_a_down_does_not_arm_the_key() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.up(start);
        assert!(!key.is_held_long_enough(start + Duration::from_secs(5)));
    }

    #[test]
    fn another_key_after_the_hold_already_woke_changes_nothing_and_a_new_hold_still_wakes() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        assert!(key.is_held_long_enough(start + TALK_HOLD));
        key.other_key();
        assert!(!key.is_held_long_enough(start + Duration::from_secs(2)));
        key.up(start);
        let again = start + Duration::from_secs(3);
        key.down(again);
        assert!(key.is_held_long_enough(again + TALK_HOLD));
    }

    #[test]
    fn a_hold_one_nanosecond_short_does_not_wake_and_is_not_spent() {
        let start = Instant::now();
        let mut key = TalkKey::default();
        key.down(start);
        assert!(!key.is_held_long_enough(start + TALK_HOLD - Duration::from_nanos(1)));
        assert!(key.is_held_long_enough(start + TALK_HOLD));
    }

    #[test]
    fn a_check_earlier_than_the_key_down_never_wakes() {
        let start = Instant::now() + Duration::from_secs(10);
        let mut key = TalkKey::default();
        key.down(start);
        assert!(!key.is_held_long_enough(start - Duration::from_secs(5)));
        assert!(key.is_held_long_enough(start + TALK_HOLD), "the early check must not spend the hold");
    }

    #[test]
    fn live_audio_reaches_the_model_only_while_awake_and_ready() {
        assert_eq!(live_audio(true, true, vec![1, 2]), Some(EngineInput::Audio(vec![1, 2])));
        assert_eq!(live_audio(false, true, vec![1, 2]), None);
        assert_eq!(live_audio(true, false, vec![1, 2]), None);
        assert_eq!(live_audio(false, false, vec![1, 2]), None);
    }

    #[test]
    fn a_wake_sends_the_words_before_the_name_then_the_kept_audio() {
        assert_eq!(
            wake_inputs("open the mail", vec![7, 8], true),
            [EngineInput::Words("open the mail".to_owned()), EngineInput::Audio(vec![7, 8])]
        );
    }

    #[test]
    fn a_wake_with_nothing_said_before_sends_only_the_audio() {
        assert_eq!(wake_inputs("", vec![7], true), [EngineInput::Audio(vec![7])]);
        assert_eq!(wake_inputs("   ", vec![7], true), [EngineInput::Audio(vec![7])]);
    }

    #[test]
    fn a_wake_before_the_session_is_ready_sends_nothing() {
        assert!(wake_inputs("open the mail", vec![7], false).is_empty());
    }

    #[test]
    fn hey_sky_in_any_spelling_is_the_standard_phrase_with_its_long_form() {
        for text in ["hey sky", "Hey Sky", "  hey   SKY "] {
            let phrase = wake_phrase(text).expect("the standard phrase");
            assert!(phrase.find(&["hey", "skydrive"]).is_some(), "{text}");
        }
    }

    #[test]
    fn another_phrase_is_used_as_written() {
        let phrase = wake_phrase("hello computer").expect("long enough");
        assert!(phrase.find(&["hello", "computer"]).is_some());
        assert!(phrase.find(&["hey", "sky"]).is_none());
    }

    #[test]
    fn a_phrase_that_would_wake_on_everyday_speech_is_refused() {
        assert!(wake_phrase("hi").is_none());
        assert!(wake_phrase("").is_none());
    }

    #[test]
    fn the_chime_rises_on_waking_and_falls_on_sleeping() {
        let rate = 24_000;
        let rising = chime(true, rate);
        let falling = chime(false, rate);
        assert_eq!(rising.len(), falling.len());
        let half = rising.len() / 2;
        assert!(crossings(&rising[..half]) < crossings(&rising[half..]));
        assert!(crossings(&falling[..half]) > crossings(&falling[half..]));
    }

    #[test]
    fn the_chime_is_soft_and_starts_and_ends_silent() {
        let samples = chime(true, 24_000);
        let loudest = samples.iter().map(|sample| sample.unsigned_abs()).max().unwrap_or(0);
        assert!(loudest > 0 && loudest < i16::MAX.unsigned_abs() / 5, "{loudest}");
        assert_eq!(samples.first(), Some(&0));
        assert!(samples.last().is_some_and(|sample| sample.unsigned_abs() < 200));
    }

    #[test]
    fn a_tiny_rate_still_gives_a_chime_without_panicking() {
        let _ = chime(true, 1);
        let _ = chime(false, 30);
    }

    #[test]
    fn punctuation_and_case_do_not_stop_the_standard_phrase() {
        let phrase = wake_phrase("Hey, Sky!").expect("the standard phrase");
        assert!(phrase.find(&["hey", "skydrive"]).is_some());
    }

    #[test]
    fn a_phrase_of_only_spaces_or_symbols_is_refused() {
        assert!(wake_phrase("   ").is_none());
        assert!(wake_phrase("!!! ???").is_none());
    }

    #[test]
    fn a_phrase_of_five_words_is_refused_and_four_is_accepted() {
        assert!(wake_phrase("one two three four five").is_none());
        assert!(wake_phrase("wake up my computer").is_some());
    }

    #[test]
    fn a_very_long_phrase_is_refused_or_accepted_without_panicking() {
        let many_words = vec!["computer"; 5_000].join(" ");
        assert!(wake_phrase(&many_words).is_none());
        let one_long_word = "a".repeat(100_000);
        let _ = wake_phrase(&one_long_word);
    }

    #[test]
    fn a_phrase_made_only_of_non_ascii_letters_does_not_panic() {
        let _ = wake_phrase("\u{4f60}\u{597d}\u{4e16}\u{754c}");
        let _ = wake_phrase("\u{1f600} \u{1f600} \u{1f600}");
    }

    #[test]
    fn a_chime_at_rate_zero_is_empty() {
        assert!(chime(true, 0).is_empty());
        assert!(chime(false, 0).is_empty());
    }

    #[test]
    fn a_chime_at_a_high_rate_has_two_notes_of_equal_length() {
        let samples = chime(true, 192_000);
        assert_eq!(samples.len() % 2, 0);
        assert_eq!(samples.len(), 2 * (192_000 * 90 / 1000));
    }

    #[test]
    fn each_note_of_the_chime_starts_silent() {
        let samples = chime(false, 24_000);
        let note = samples.len() / 2;
        assert_eq!(samples[0], 0);
        assert_eq!(samples[note], 0);
    }

    #[test]
    fn the_two_chimes_are_different_sounds() {
        assert_ne!(chime(true, 24_000), chime(false, 24_000));
    }

    /// How often the signal changes sign: higher for a higher note.
    fn crossings(samples: &[i16]) -> usize {
        samples.windows(2).filter(|pair| (pair[0] < 0) != (pair[1] < 0)).count()
    }

    struct OwnedListener {
        events: mpsc::Sender<()>,
        dropped: Arc<AtomicBool>,
    }

    impl Drop for OwnedListener {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn dropping_the_listener_handle_releases_it_and_stops_the_loop() {
        let (events, event_queue) = mpsc::channel();
        let dropped = Arc::new(AtomicBool::new(false));
        let listener = Arc::new(OwnedListener { events, dropped: Arc::clone(&dropped) });
        let weak = Arc::downgrade(&listener);
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        listener.events.send(()).expect("seed event");

        let thread_listener = Arc::downgrade(&listener);
        std::thread::spawn(move || {
            run_loop(
                thread_listener,
                &event_queue,
                Duration::from_secs(60),
                |_, _| {
                    let _ = started_tx.send(());
                    None
                },
                |_| {},
            );
            let _ = done_tx.send(());
        });

        started_rx.recv_timeout(Duration::from_secs(5)).expect("loop started");
        drop(listener);
        assert!(done_rx.recv_timeout(Duration::from_secs(5)).is_ok(), "loop thread leaked");
        assert!(dropped.load(Ordering::SeqCst), "listener was not dropped");
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn dropping_the_listener_during_a_step_skips_the_pending_restart() {
        let (events, event_queue) = mpsc::channel();
        let dropped = Arc::new(AtomicBool::new(false));
        let restarted = Arc::new(AtomicBool::new(false));
        let listener = Arc::new(OwnedListener { events, dropped: Arc::clone(&dropped) });
        let (in_step_tx, in_step_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        listener.events.send(()).expect("seed event");

        let thread_listener = Arc::downgrade(&listener);
        let restarted_flag = Arc::clone(&restarted);
        std::thread::spawn(move || {
            run_loop(
                thread_listener,
                &event_queue,
                Duration::from_secs(60),
                |_, _| {
                    let _ = in_step_tx.send(());
                    let _ = release_rx.recv();
                    Some(Duration::ZERO)
                },
                move |_| {
                    restarted_flag.store(true, Ordering::SeqCst);
                },
            );
            let _ = done_tx.send(());
        });

        in_step_rx.recv_timeout(Duration::from_secs(5)).expect("entered step");
        drop(listener);
        release_tx.send(()).expect("release step");
        assert!(done_rx.recv_timeout(Duration::from_secs(5)).is_ok(), "loop thread did not stop");
        assert!(dropped.load(Ordering::SeqCst));
        assert!(!restarted.load(Ordering::SeqCst), "restart must not run after drop");
    }

    /// A recognition that ends soon after it starts, as a refusing recogniser does.
    const SOON: Duration = Duration::from_millis(100);

    /// A recognition that starts at `at` and ends `lasting` later without a word. Returns how
    /// long after its start the pacer lets the next one begin.
    fn end_without_words(pacer: &mut RestartPacer, at: Instant, lasting: Duration) -> Duration {
        pacer.started(at);
        pacer.ended(at + lasting)
    }

    /// `count` recognitions in a row that end [`SOON`] without a word; the wait asked after each.
    fn fail_quickly(pacer: &mut RestartPacer, at: Instant, count: u32) -> Vec<Duration> {
        (0..count).map(|_| end_without_words(pacer, at, SOON)).collect()
    }

    fn millis<const COUNT: usize>(waits: [u64; COUNT]) -> [Duration; COUNT] {
        waits.map(Duration::from_millis)
    }

    #[test]
    fn quick_failures_in_a_row_double_the_wait_up_to_the_longest() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        let waits = fail_quickly(&mut pacer, at, 9);
        assert_eq!(waits, millis([500, 1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000]));
    }

    #[test]
    fn a_hundred_quick_failures_in_a_row_wait_the_longest_without_overflowing() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        let waits = fail_quickly(&mut pacer, at, 100);
        assert_eq!(waits.len(), 100);
        assert!(waits.windows(2).all(|pair| pair[0] <= pair[1]), "never shorter than before: {waits:?}");
        assert!(waits[6..].iter().all(|wait| *wait == MAX_RESTART_GAP), "{waits:?}");
        assert!(pacer.is_failing());
    }

    #[test]
    fn a_failure_count_already_at_its_largest_number_stays_there_and_waits_the_longest() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        pacer.failures_in_a_row = u32::MAX;
        assert_eq!(end_without_words(&mut pacer, at, SOON), MAX_RESTART_GAP);
        assert_eq!(pacer.failures_in_a_row, u32::MAX);
        assert!(pacer.is_failing());
    }

    #[test]
    fn a_new_pacer_is_not_failing_and_counts_its_first_recognition_from_its_creation() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        assert!(!pacer.is_failing());
        assert_eq!(pacer.ended(at + SOON), RESTART_GAP);
        assert_eq!(pacer.ended(at + SOON), 2 * RESTART_GAP, "a second quick end is the second failure");
        assert_eq!(pacer.ended(at + QUICK_END), RESTART_GAP, "an end long after the start is not a failure");
    }

    #[test]
    fn a_recognition_that_lasted_long_enough_resets_the_wait() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        fail_quickly(&mut pacer, at, 4);
        assert_eq!(end_without_words(&mut pacer, at, QUICK_END), RESTART_GAP);
        assert!(!pacer.is_failing());
        assert_eq!(fail_quickly(&mut pacer, at, 2), millis([500, 1_000]), "counting starts again from one");
    }

    #[test]
    fn a_recognition_one_nanosecond_short_of_the_quick_end_is_still_a_failure() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        let just_short = QUICK_END - Duration::from_nanos(1);
        assert_eq!(end_without_words(&mut pacer, at, just_short), RESTART_GAP);
        assert_eq!(end_without_words(&mut pacer, at, just_short), 2 * RESTART_GAP);
    }

    #[test]
    fn words_heard_reset_the_wait_even_when_the_end_then_comes_quickly() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        fail_quickly(&mut pacer, at, 3);
        assert!(pacer.is_failing());
        pacer.started(at);
        pacer.heard();
        assert_eq!(pacer.ended(at + SOON), RESTART_GAP);
        assert!(!pacer.is_failing());
        assert_eq!(fail_quickly(&mut pacer, at, 2), millis([500, 1_000]), "counting starts again from one");
    }

    #[test]
    fn hearing_words_clears_the_failures_at_once_not_only_when_the_recognition_ends() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        fail_quickly(&mut pacer, at, 5);
        pacer.started(at);
        pacer.heard();
        assert!(!pacer.is_failing());
    }

    #[test]
    fn a_new_recognition_that_hears_nothing_is_a_failure_even_after_one_that_heard_words() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        pacer.started(at);
        pacer.heard();
        assert_eq!(pacer.ended(at + SOON), RESTART_GAP);
        // The words belonged to the recognition before; these two hear nothing.
        assert_eq!(fail_quickly(&mut pacer, at, 2), millis([500, 1_000]));
    }

    #[test]
    fn the_pacer_is_failing_exactly_from_the_third_failure_until_a_reset() {
        let at = Instant::now();
        let mut pacer = RestartPacer::new(at);
        assert!(!pacer.is_failing());
        let is_failing_after_each: Vec<bool> = (0..5)
            .map(|_| {
                end_without_words(&mut pacer, at, SOON);
                pacer.is_failing()
            })
            .collect();
        assert_eq!(is_failing_after_each, [false, false, true, true, true]);

        end_without_words(&mut pacer, at, QUICK_END);
        assert!(!pacer.is_failing(), "a long recognition resets it");

        fail_quickly(&mut pacer, at, 3);
        assert!(pacer.is_failing());
        pacer.heard();
        assert!(!pacer.is_failing(), "words heard reset it");
    }

    #[test]
    fn a_start_earlier_than_the_previous_one_does_not_panic() {
        let base = Instant::now();
        let (earlier, later) = (base + Duration::from_secs(5), base + Duration::from_secs(10));
        let mut pacer = RestartPacer::new(later);
        pacer.started(later);
        pacer.started(earlier);
        assert_eq!(pacer.ended(earlier + SOON), RESTART_GAP);
        // An end earlier than its own start lasted no time at all: a failure, not a panic.
        pacer.started(later);
        assert_eq!(pacer.ended(earlier), 2 * RESTART_GAP);
        assert!(!pacer.is_failing());
    }

    #[test]
    fn a_failure_is_logged_only_once_the_recogniser_is_failing_and_once_per_reason() {
        let start = Instant::now();
        let mut pacer = RestartPacer::new(start);
        let mut logged = None;
        for failure in 1..=2 {
            pacer.ended(start);
            assert_eq!(failure_to_log_once(&pacer, &mut logged, "x".to_owned()), None, "failure {failure}");
        }
        pacer.ended(start);
        assert_eq!(failure_to_log_once(&pacer, &mut logged, "x".to_owned()), Some("x".to_owned()));
        pacer.ended(start);
        assert_eq!(failure_to_log_once(&pacer, &mut logged, "x".to_owned()), None, "the same reason again");
        assert_eq!(failure_to_log_once(&pacer, &mut logged, "y".to_owned()), Some("y".to_owned()));
        // After a recovery (words heard clear what was logged) the same reason is news again.
        logged = None;
        assert_eq!(failure_to_log_once(&pacer, &mut logged, "y".to_owned()), Some("y".to_owned()));
    }

    #[test]
    fn without_the_talk_key_dictation_off_ends_the_session() {
        assert_eq!(DictationOff::when(false), DictationOff::EndSession);
    }

    #[test]
    fn with_the_talk_key_dictation_off_carries_on_without_the_recogniser() {
        assert_eq!(DictationOff::when(true), DictationOff::KeepTalkKey);
    }

    #[test]
    fn both_dictation_off_messages_say_where_to_turn_it_on_and_the_talk_key_one_says_what_still_works() {
        for message in [DICTATION_OFF, DICTATION_OFF_TALK_KEY] {
            assert!(message.contains("System Settings > Keyboard > Dictation"), "{message}");
        }
        assert!(DICTATION_OFF_TALK_KEY.contains("talk key"));
        assert!(DICTATION_OFF.contains("start again"));
    }

    /// The longest a test waits for something that must happen. Far above the times the
    /// tests use, so a loaded machine makes them slower, never red.
    const PATIENCE: Duration = Duration::from_secs(10);
    /// A tick short enough to count many of them while a restart waits.
    const FAST_TICK: Duration = Duration::from_millis(10);
    /// A restart gap long enough to watch, short enough to keep the tests quick.
    const SHORT_GAP: Duration = Duration::from_millis(200);

    /// What a fake listener saw the loop do.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Happened {
        /// `step` was given an event.
        Event,
        /// `step` was given nothing: a tick.
        Tick,
        /// `step` asked for a restart.
        Asked,
        /// The recogniser was restarted.
        Restart,
    }

    /// A listener that only writes down what the loop does to it, and when.
    #[derive(Default)]
    struct Recorder {
        log: Mutex<Vec<(Instant, Happened)>>,
    }

    impl Recorder {
        fn note(&self, what: Happened) {
            self.log.lock().unwrap_or_else(PoisonError::into_inner).push((Instant::now(), what));
        }

        fn log(&self) -> Vec<(Instant, Happened)> {
            self.log.lock().unwrap_or_else(PoisonError::into_inner).clone()
        }

        fn count(&self, what: Happened) -> usize {
            self.log().iter().filter(|(_, seen)| *seen == what).count()
        }

        fn times_of(&self, what: Happened) -> Vec<Instant> {
            self.log().iter().filter(|(_, seen)| *seen == what).map(|(at, _)| *at).collect()
        }
    }

    /// `run_loop` on its own thread over a [`Recorder`]. Dropping it ends the loop.
    struct RunningLoop {
        recorder: Arc<Recorder>,
        events: mpsc::Sender<()>,
        stopped: mpsc::Receiver<()>,
        /// Taken before the loop starts, so the loop's own start is never earlier than this.
        began: Instant,
    }

    impl RunningLoop {
        /// Starts the loop; `answer` is what `step` returns after it has been written down.
        fn start(tick: Duration, answer: impl Fn(&Recorder) -> Option<Duration> + Send + 'static) -> Self {
            let (events, event_queue) = mpsc::channel::<()>();
            let (stopped_sender, stopped) = mpsc::channel::<()>();
            let recorder = Arc::new(Recorder::default());
            let listener = Arc::downgrade(&recorder);
            let began = Instant::now();
            std::thread::spawn(move || {
                run_loop(
                    listener,
                    &event_queue,
                    tick,
                    |recorder: &Recorder, event: Option<()>| {
                        recorder.note(if event.is_some() { Happened::Event } else { Happened::Tick });
                        let asked = answer(recorder);
                        if asked.is_some() {
                            recorder.note(Happened::Asked);
                        }
                        asked
                    },
                    |recorder: &Recorder| recorder.note(Happened::Restart),
                );
                let _ = stopped_sender.send(());
            });
            Self { recorder, events, stopped, began }
        }

        fn wait_until(&self, what: &str, is_done: impl Fn(&Recorder) -> bool) {
            let give_up = Instant::now() + PATIENCE;
            while !is_done(&self.recorder) {
                assert!(Instant::now() < give_up, "gave up waiting for {what}: {:?}", self.recorder.log());
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn wait_for_restarts(&self, count: usize) {
            self.wait_until(&format!("{count} restart(s)"), |recorder| {
                recorder.count(Happened::Restart) >= count
            });
        }

        /// How long after `began` something happened.
        fn since_began(&self, at: Instant) -> Duration {
            at.saturating_duration_since(self.began)
        }

        /// Ends the events and waits for the loop to return.
        fn stop(self) -> Arc<Recorder> {
            let Self { recorder, events, stopped, .. } = self;
            drop(events);
            assert!(stopped.recv_timeout(PATIENCE).is_ok(), "the loop did not stop when its events ended");
            recorder
        }
    }

    /// An `answer` that asks for a restart after `gap` once, on the first step.
    fn ask_once(gap: Duration) -> impl Fn(&Recorder) -> Option<Duration> + Send + 'static {
        let has_asked = AtomicBool::new(false);
        move |_| (!has_asked.swap(true, Ordering::SeqCst)).then_some(gap)
    }

    #[test]
    fn a_restart_does_not_happen_before_its_gap_since_the_loop_began_and_does_happen_after() {
        let run = RunningLoop::start(FAST_TICK, ask_once(SHORT_GAP));
        run.wait_for_restarts(1);
        let restarts = run.recorder.times_of(Happened::Restart);
        assert_eq!(restarts.len(), 1, "one request, one restart");
        let waited = run.since_began(restarts[0]);
        assert!(waited >= SHORT_GAP, "restarted after {waited:?}, before the gap of {SHORT_GAP:?}");
        run.stop();
    }

    #[test]
    fn step_keeps_being_called_on_every_tick_while_a_restart_waits() {
        let run = RunningLoop::start(FAST_TICK, ask_once(SHORT_GAP));
        run.wait_for_restarts(1);
        let log = run.recorder.log();
        let restart_index = log.iter().position(|(_, what)| *what == Happened::Restart).expect("one restart");
        let ticks_while_waiting =
            log[..restart_index].iter().filter(|(_, what)| *what == Happened::Tick).count();
        // About twenty are expected in 200 ms at a tick of 10 ms; three is far from the edge.
        assert!(ticks_while_waiting >= 3, "only {ticks_while_waiting} ticks before the restart: {log:?}");
        run.stop();
    }

    #[test]
    fn events_are_handled_at_once_while_a_long_back_off_waits() {
        let run = RunningLoop::start(FAST_TICK, ask_once(MAX_RESTART_GAP));
        for _ in 0..3 {
            run.events.send(()).expect("the loop is listening");
        }
        // A loop that slept out its back-off would not look at them for thirty seconds.
        run.wait_until("three events to be handled", |recorder| recorder.count(Happened::Event) >= 3);
        assert_eq!(run.recorder.count(Happened::Restart), 0, "the back-off is not over");
        run.stop();
    }

    #[test]
    fn a_restart_that_is_due_happens_right_after_the_step_that_asked_without_waiting_for_a_tick() {
        let run = RunningLoop::start(Duration::from_secs(60), |_| Some(Duration::ZERO));
        run.events.send(()).expect("the loop is listening");
        run.wait_for_restarts(1);
        assert_eq!(run.recorder.count(Happened::Tick), 0, "no tick was needed");
        let recorder = run.stop();
        assert_eq!(recorder.count(Happened::Event), 1);
    }

    #[test]
    fn a_second_request_while_one_is_planned_neither_adds_a_restart_nor_brings_it_forward() {
        let first_gap = Duration::from_millis(400);
        let earlier_gap = Duration::from_millis(100);
        let calls = AtomicUsize::new(0);
        let run = RunningLoop::start(FAST_TICK, move |_| match calls.fetch_add(1, Ordering::SeqCst) {
            0 => Some(first_gap),
            1 => Some(earlier_gap),
            _ => None,
        });
        run.wait_for_restarts(1);
        let log = run.recorder.log();
        let restart_index = log.iter().position(|(_, what)| *what == Happened::Restart).expect("one restart");
        let asks_while_planned =
            log[..restart_index].iter().filter(|(_, what)| *what == Happened::Asked).count();
        assert_eq!(asks_while_planned, 2, "both requests came before the restart: {log:?}");
        let waited = run.since_began(log[restart_index].0);
        assert!(waited >= first_gap, "restarted after {waited:?}: the second request moved the first");
        // A second restart, if one had been planned, would be due within this time.
        std::thread::sleep(Duration::from_millis(500));
        let recorder = run.stop();
        assert_eq!(recorder.count(Happened::Restart), 1, "{:?}", recorder.log());
    }

    #[test]
    fn a_second_request_for_a_later_restart_does_not_postpone_the_one_planned() {
        let calls = AtomicUsize::new(0);
        let run = RunningLoop::start(FAST_TICK, move |_| match calls.fetch_add(1, Ordering::SeqCst) {
            0 => Some(SHORT_GAP),
            1 => Some(MAX_RESTART_GAP),
            _ => None,
        });
        // Postponed to thirty seconds, it would not come within the time this waits.
        run.wait_for_restarts(1);
        let log = run.recorder.log();
        let restart_index = log.iter().position(|(_, what)| *what == Happened::Restart).expect("one restart");
        let asks_while_planned =
            log[..restart_index].iter().filter(|(_, what)| *what == Happened::Asked).count();
        assert_eq!(asks_while_planned, 2, "both requests came before the restart: {log:?}");
        let waited = run.since_began(log[restart_index].0);
        assert!(waited >= SHORT_GAP && waited < MAX_RESTART_GAP, "{waited:?}");
        run.stop();
    }

    #[test]
    fn a_restart_whose_gap_has_already_passed_since_the_last_one_happens_at_once() {
        let gap = Duration::from_millis(400);
        let asked_after = Duration::from_millis(500);
        let has_asked = AtomicBool::new(false);
        let began = Instant::now();
        let run = RunningLoop::start(FAST_TICK, move |_| {
            let is_time = began.elapsed() >= asked_after;
            (is_time && !has_asked.swap(true, Ordering::SeqCst)).then_some(gap)
        });
        run.wait_for_restarts(1);
        let asked = run.recorder.times_of(Happened::Asked)[0];
        let restarted = run.recorder.times_of(Happened::Restart)[0];
        assert!(run.since_began(asked) >= asked_after, "asked too early to show anything");
        // Counted from the request it would take the whole gap; from the last restart it is due.
        let waited = restarted.saturating_duration_since(asked);
        assert!(waited < gap - Duration::from_millis(100), "waited {waited:?} after the request");
        run.stop();
    }

    #[test]
    fn a_request_after_a_restart_is_measured_from_that_restart() {
        let first_gap = Duration::from_millis(100);
        let second_gap = Duration::from_millis(300);
        let run = RunningLoop::start(FAST_TICK, move |recorder| match recorder.count(Happened::Restart) {
            0 => Some(first_gap),
            1 => Some(second_gap),
            _ => None,
        });
        run.wait_for_restarts(2);
        let restarts = run.recorder.times_of(Happened::Restart);
        assert!(run.since_began(restarts[0]) >= first_gap);
        let between = restarts[1].saturating_duration_since(restarts[0]);
        assert!(between >= second_gap, "the second restart came {between:?} after the first");
        let recorder = run.stop();
        assert_eq!(recorder.count(Happened::Restart), 2);
    }

    #[test]
    fn the_loop_ends_when_its_events_end_even_with_a_far_off_restart_planned() {
        let run = RunningLoop::start(FAST_TICK, ask_once(MAX_RESTART_GAP));
        run.wait_until("the request to have been made and a tick to follow", |recorder| {
            recorder.count(Happened::Tick) >= 2
        });
        let recorder = run.stop();
        assert_eq!(recorder.count(Happened::Restart), 0, "the planned restart must not run");
    }

    #[test]
    fn a_loop_that_never_asks_for_a_restart_never_restarts() {
        let run = RunningLoop::start(FAST_TICK, |_| None);
        run.wait_until("some ticks", |recorder| recorder.count(Happened::Tick) >= 5);
        let recorder = run.stop();
        assert_eq!(recorder.count(Happened::Restart), 0);
    }
}
