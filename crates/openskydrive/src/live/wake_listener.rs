//! The wake word in a live session (`--wake-word`).
//!
//! While the assistant sleeps the microphone feeds only a recogniser on this Mac and a few
//! seconds of memory: nothing reaches the model, and no picture of the screen is sent. When
//! the name is heard, the words said just before it go to the model as text, then the audio
//! from the name on, then the live microphone, until it sleeps again.

use super::{Shared, Signal, Work};
use crate::session_log;
use osd_audio::speech::{self, LocalSpeech, STANDARD_LANGUAGE};
use osd_audio::{AudioRing, HeardWord, Playback, SpeechAccess, SpeechEvent};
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
}

struct HeldWake {
    audio_from: Duration,
    said_before: String,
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

impl WakeListener {
    /// Starts listening. The assistant starts asleep.
    ///
    /// # Errors
    /// Returns an error when this Mac cannot recognise speech without the network.
    pub(super) fn start(
        phrase: WakePhrase,
        shared: Arc<Shared>,
        is_ready: Arc<AtomicBool>,
        work: mpsc::Sender<Work>,
        signals: mpsc::Sender<Signal>,
        playback: Option<Playback>,
        is_talk_key_on: bool,
    ) -> anyhow::Result<Arc<Self>> {
        let (events, event_queue) = mpsc::channel();
        let speech = LocalSpeech::start(SAMPLE_RATE, STANDARD_LANGUAGE, move |recognition, event| {
            // A closed channel means the session is over.
            let _ = events.send((recognition, event));
        })?;
        shared.is_asleep.store(true, Ordering::SeqCst);
        let listener = Arc::new(Self {
            state: Arc::new(Mutex::new(State {
                gate: WakeGate::new(phrase, WakeSettings::default()),
                ring: AudioRing::new(SAMPLE_RATE, KEPT_AUDIO),
                held_wake: None,
                talk_key: TalkKey::default(),
                talk_key_audio: Duration::ZERO,
            })),
            speech: Arc::new(speech),
            shared,
            is_ready,
            work,
            signals,
            playback,
            is_talk_key_on,
        });
        session_log::record("wake", "asleep until the name is heard");
        // Hold only a weak reference: `self.speech` owns the sender for `event_queue`, so a strong
        // reference here would keep the listener and this thread alive forever.
        let thread_listener = Arc::downgrade(&listener);
        std::thread::spawn(move || {
            run_loop(thread_listener, &event_queue, TICK, RESTART_GAP, WakeListener::step, |listener| {
                listener.speech.restart();
            });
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

    fn step(&self, event: Option<(u64, SpeechEvent)>) -> bool {
        // An event of a recognition already replaced says nothing about the current
        // one; acting on its end would cancel the recognition that replaced it.
        let event = event
            .and_then(|(recognition, event)| (recognition == self.speech.recognition()).then_some(event));
        let mut should_restart = false;
        let outcome = {
            let mut state = self.lock();
            let now = state.ring.heard();
            if self.is_conversation_going_on() {
                state.gate.note_activity(now);
            }
            let action = match event {
                Some(SpeechEvent::Partial(heard)) => state.gate.heard(timed(heard), false, now),
                Some(SpeechEvent::Final(heard)) => {
                    should_restart = true;
                    state.gate.heard(timed(heard), true, now)
                }
                Some(SpeechEvent::Ended(reason)) => {
                    tracing::debug!(reason, "the recogniser ended");
                    should_restart = true;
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
        should_restart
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

/// Drives the wake thread until `events` disconnects or `listener` is dropped.
fn run_loop<T, E>(
    listener: Weak<T>,
    events: &mpsc::Receiver<E>,
    tick: Duration,
    restart_gap: Duration,
    step: impl Fn(&T, Option<E>) -> bool,
    restart: impl Fn(&T),
) {
    let mut last_restart = Instant::now();
    loop {
        let event = match events.recv_timeout(tick) {
            Ok(event) => Some(event),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        let Some(active) = listener.upgrade() else { return };
        let should_restart = step(&active, event);
        drop(active);
        if should_restart {
            let since = last_restart.elapsed();
            if since < restart_gap {
                std::thread::sleep(restart_gap - since);
            }
            let Some(active) = listener.upgrade() else { return };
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
                Duration::ZERO,
                |_, _| {
                    let _ = started_tx.send(());
                    false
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
                Duration::ZERO,
                |_, _| {
                    let _ = in_step_tx.send(());
                    let _ = release_rx.recv();
                    true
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
}
