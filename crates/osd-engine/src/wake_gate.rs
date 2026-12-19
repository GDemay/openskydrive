//! Asleep and awake.
//!
//! While asleep, the words a local recogniser hears stay on this Mac and nothing goes to the
//! model. Hearing the name wakes the assistant; it sleeps again after a quiet period or when
//! told to. This module decides when; it does no I/O and has no clock of its own. Every time
//! is on the recogniser's clock: how much audio had been heard.

use crate::wake::{WakePhrase, words};
use crate::wake_cache::{TimedWord, TranscriptCache};
use std::time::Duration;

/// How the gate behaves. [`Default`] gives the values meant for use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeSettings {
    /// How long an awake assistant stays awake with nothing happening.
    pub quiet: Duration,
    /// How long words are kept while asleep, so a request said just before the name is
    /// still there when the name comes.
    pub keep: Duration,
    /// A silence longer than this separates two sentences.
    pub pause: Duration,
    /// How much audio from before the name goes to the model with it, so the first sound of
    /// the name is not cut off.
    pub lead: Duration,
}

impl Default for WakeSettings {
    fn default() -> Self {
        Self {
            quiet: Duration::from_secs(20),
            keep: Duration::from_secs(15),
            pause: Duration::from_millis(1200),
            lead: Duration::from_millis(300),
        }
    }
}

/// What the app has to do after telling the gate something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeAction {
    /// Start sending the microphone to the model.
    Wake {
        /// Send the audio kept from this time on first, then go on live. The name itself is
        /// in it, so the model hears the request the way it was said.
        audio_from: Duration,
        /// What was said just before the name, for the model to read. Empty when the name
        /// came first.
        said_before: String,
    },
    /// Stop sending the microphone to the model.
    Sleep,
}

/// Decides when the assistant is awake.
///
/// The recogniser reports one utterance at a time and revises it as it goes, times and
/// spelling included. So words are told apart by their place in the utterance, not by their
/// time. Tell the gate about a restart of the recogniser with [`Self::new_utterance`].
#[derive(Debug, Clone)]
pub struct WakeGate {
    phrase: WakePhrase,
    sleep_phrase: Option<WakePhrase>,
    settings: WakeSettings,
    cache: TranscriptCache,
    /// While awake: when something last happened, and when the assistant woke.
    awake: Option<Awake>,
    /// How many words at the start of the utterance in progress belong to a conversation
    /// that is over.
    ended_words: usize,
    /// The utterance in progress, as last reported.
    utterance: Utterance,
    /// Audio from before this time must not be sent: it is from before the last sleep.
    audio_floor: Duration,
}

#[derive(Debug, Clone, Copy)]
struct Awake {
    /// True when a key woke it, not the name.
    is_by_key: bool,
    last_activity: Duration,
}

/// What is known of the utterance in progress.
#[derive(Debug, Clone, Copy, Default)]
struct Utterance {
    /// The most words any report of it had.
    most_words: usize,
    /// When its first and last words were said, by the latest report.
    span: Option<(Duration, Duration)>,
}

/// The words that send an awake assistant back to sleep.
pub const SLEEP_PHRASE: &str = "go to sleep";

impl WakeGate {
    /// A gate that starts asleep and wakes on `phrase`.
    pub fn new(phrase: WakePhrase, settings: WakeSettings) -> Self {
        Self {
            phrase,
            sleep_phrase: WakePhrase::new(SLEEP_PHRASE, &[]),
            cache: TranscriptCache::new(settings.keep, settings.pause),
            settings,
            awake: None,
            ended_words: 0,
            utterance: Utterance::default(),
            audio_floor: Duration::ZERO,
        }
    }

    /// True while the microphone should go to the model.
    pub fn is_awake(&self) -> bool {
        self.awake.is_some()
    }

    /// Takes the recogniser's words for the utterance in progress: all of them, replacing
    /// the last report. `is_final` says the utterance is over. `now` is how much audio has
    /// been heard.
    pub fn heard(&mut self, heard: Vec<TimedWord>, is_final: bool, now: Duration) -> Option<WakeAction> {
        let heard: Vec<TimedWord> =
            heard.into_iter().filter(|word| word.text.chars().any(char::is_alphanumeric)).collect();
        if self.is_another_utterance(&heard) {
            self.new_utterance();
        }
        let has_new_speech = heard.len() > self.utterance.most_words;
        self.utterance.most_words = self.utterance.most_words.max(heard.len());
        if let (Some(first), Some(last)) = (heard.first(), heard.last()) {
            self.utterance.span = Some((first.at, last.at));
        }
        let fresh: Vec<TimedWord> = heard.into_iter().skip(self.ended_words).collect();
        let action = match self.awake {
            Some(awake) => self.heard_awake(&fresh, awake, has_new_speech, now),
            None => self.heard_asleep(fresh, now),
        };
        if is_final {
            self.new_utterance();
        }
        action
    }

    /// True when a report cannot be a revision of the utterance in progress: it starts after
    /// that one ended, or well before it began.
    fn is_another_utterance(&self, heard: &[TimedWord]) -> bool {
        let (Some(first), Some((began, ended))) = (heard.first(), self.utterance.span) else {
            return false;
        };
        first.at > ended || first.at.saturating_add(self.settings.pause) < began
    }

    /// The recogniser was restarted, or its utterance is over: what it reports next is a new
    /// utterance.
    pub fn new_utterance(&mut self) {
        self.cache.settle(&self.phrase);
        self.ended_words = 0;
        self.utterance = Utterance::default();
    }

    fn heard_asleep(&mut self, fresh: Vec<TimedWord>, now: Duration) -> Option<WakeAction> {
        self.cache.set_pending(fresh);
        let wake = self.cache.take_wake(&self.phrase)?;
        self.awake = Some(Awake { is_by_key: false, last_activity: now });
        // Words of this utterance from before the last sleep were dropped, but what follows
        // them is still the tail of that conversation, not a request of its own.
        let said_before = if self.ended_words > 0 { String::new() } else { wake.before };
        Some(WakeAction::Wake {
            audio_from: wake.at.saturating_sub(self.settings.lead).max(self.audio_floor),
            said_before,
        })
    }

    fn heard_awake(
        &mut self,
        fresh: &[TimedWord],
        awake: Awake,
        has_new_speech: bool,
        now: Duration,
    ) -> Option<WakeAction> {
        if has_new_speech {
            self.note_activity(now);
        }
        self.cache.set_pending(fresh.to_vec());
        // The name said again while awake is only a way of speaking; it must not count as a
        // wake later.
        while self.cache.take_wake(&self.phrase).is_some() {}
        // What counts is where a word stands, never its time, which revisions change. After
        // the name: the words that follow it. After a key there is no name, and the words
        // of this utterance from before the key were already left out.
        let after_name = words(&self.cache.since_wake(&self.phrase));
        // `wake_now` clears the cache and records `ended_words`, so everything kept since then
        // (settled and pending) was said after the key wake.
        let since_key = if awake.is_by_key { words(&self.cache.text()) } else { Vec::new() };
        let is_told_to_sleep = self
            .sleep_phrase
            .as_ref()
            .is_some_and(|phrase| phrase.find(&after_name).is_some() || phrase.find(&since_key).is_some());
        is_told_to_sleep.then(|| self.sleep(now))
    }

    /// Something happened that shows the conversation is going on: the assistant is
    /// speaking or acting, or the person is being heard. Ignored while asleep.
    pub fn note_activity(&mut self, now: Duration) {
        if let Some(awake) = &mut self.awake {
            awake.last_activity = awake.last_activity.max(now);
        }
    }

    /// Called regularly. Sends an awake assistant to sleep when nothing has happened for
    /// the quiet time, and forgets words too old to matter.
    pub fn tick(&mut self, now: Duration) -> Option<WakeAction> {
        match self.awake {
            Some(awake) if now.saturating_sub(awake.last_activity) >= self.settings.quiet => {
                Some(self.sleep(now))
            }
            Some(_) => None,
            None => {
                self.cache.forget_old(now);
                None
            }
        }
    }

    /// Wakes without the name, for a key held to talk. Nothing said earlier is passed on.
    /// `None` when already awake.
    pub fn wake_now(&mut self, now: Duration) -> Option<WakeAction> {
        if self.is_awake() {
            self.note_activity(now);
            return None;
        }
        self.end_conversation(now);
        let floor = self.audio_floor;
        self.awake = Some(Awake { is_by_key: true, last_activity: floor });
        Some(WakeAction::Wake { audio_from: floor, said_before: String::new() })
    }

    /// Goes to sleep at once. `None` when already asleep.
    pub fn sleep_now(&mut self, now: Duration) -> Option<WakeAction> {
        self.is_awake().then(|| self.sleep(now))
    }

    fn sleep(&mut self, now: Duration) -> WakeAction {
        self.awake = None;
        self.end_conversation(now);
        WakeAction::Sleep
    }

    /// Draws a line at `now`: nothing heard so far, as words or as audio, is used again.
    /// The recogniser will go on revising the utterance in progress, so its words so far
    /// are remembered by their number and left out of every later report of it.
    fn end_conversation(&mut self, now: Duration) {
        self.cache.clear();
        self.ended_words = self.utterance.most_words;
        self.audio_floor = self.audio_floor.max(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    /// Words 300 ms apart from `start`.
    fn said(text: &str, start: u64) -> Vec<TimedWord> {
        text.split_whitespace()
            .enumerate()
            .map(|(index, word)| TimedWord::new(word, ms(start + 300 * index as u64)))
            .collect()
    }

    fn gate() -> WakeGate {
        WakeGate::new(WakePhrase::standard(), WakeSettings::default())
    }

    fn woken(gate: &mut WakeGate, at: u64) {
        let action = gate.heard(said("hey sky", at), false, ms(at + 600));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "{action:?}");
    }

    #[test]
    fn it_starts_asleep_and_ordinary_speech_does_not_wake_it() {
        let mut gate = gate();
        assert!(!gate.is_awake());
        assert_eq!(gate.heard(said("what a lovely blue sky today", 1000), true, ms(3000)), None);
        assert!(!gate.is_awake());
    }

    #[test]
    fn the_name_wakes_it_with_audio_from_just_before_the_name() {
        let mut gate = gate();
        let action = gate.heard(said("hey sky open the mail", 5000), false, ms(6500));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(4700), said_before: String::new() }));
        assert!(gate.is_awake());
    }

    #[test]
    fn a_name_at_the_very_start_does_not_ask_for_audio_before_time_zero() {
        let mut gate = gate();
        let action = gate.heard(said("hey sky", 100), false, ms(700));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: Duration::ZERO, said_before: String::new() }));
    }

    #[test]
    fn a_request_said_before_the_name_is_passed_on_as_text() {
        let mut gate = gate();
        let action = gate.heard(said("open the mail hey sky", 5000), false, ms(6500));
        assert_eq!(
            action,
            Some(WakeAction::Wake { audio_from: ms(5600), said_before: "open the mail".to_owned() })
        );
    }

    #[test]
    fn a_revision_of_the_same_words_does_not_wake_twice() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.heard(said("Hey Sky open", 1000), false, ms(2000)), None);
        assert_eq!(gate.heard(said("Hey Skye open the mail", 1050), true, ms(2600)), None);
        assert!(gate.is_awake());
    }

    #[test]
    fn it_sleeps_after_the_quiet_time() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.tick(ms(1600 + 19_999)), None);
        assert_eq!(gate.tick(ms(1600 + 20_000)), Some(WakeAction::Sleep));
        assert!(!gate.is_awake());
        assert_eq!(gate.tick(ms(60_000)), None, "sleeping is reported once");
    }

    #[test]
    fn speech_and_activity_keep_it_awake() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        gate.note_activity(ms(15_000));
        assert_eq!(gate.tick(ms(30_000)), None);
        assert_eq!(gate.heard(said("hey sky open the mail please", 1000), false, ms(32_000)), None);
        assert_eq!(gate.tick(ms(51_000)), None);
        assert_eq!(gate.tick(ms(52_000)), Some(WakeAction::Sleep));
    }

    #[test]
    fn a_revision_without_new_words_does_not_keep_it_awake() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        for now in [5000, 10_000, 15_000, 20_000] {
            assert_eq!(gate.heard(said("hey sky", 1000), false, ms(now)), None);
        }
        assert_eq!(gate.tick(ms(21_600)), Some(WakeAction::Sleep));
    }

    #[test]
    fn activity_while_asleep_does_not_wake_it() {
        let mut gate = gate();
        gate.note_activity(ms(1000));
        assert!(!gate.is_awake());
        assert_eq!(gate.tick(ms(100_000)), None);
    }

    #[test]
    fn go_to_sleep_sends_it_to_sleep() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        let action = gate.heard(said("hey sky thanks go to sleep", 1000), false, ms(3000));
        assert_eq!(action, Some(WakeAction::Sleep));
        assert!(!gate.is_awake());
    }

    #[test]
    fn go_to_sleep_before_the_name_does_not_cancel_the_wake_whatever_the_times() {
        let mut gate = gate();
        let all_at_once: Vec<TimedWord> = "the kids go to sleep hey sky"
            .split_whitespace()
            .map(|word| TimedWord::new(word, ms(1000)))
            .collect();
        let action = gate.heard(all_at_once.clone(), false, ms(1500));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "{action:?}");
        assert_eq!(gate.heard(all_at_once, false, ms(1700)), None);
        // A revision that moves the earlier words to after the name's time.
        let mut shifted = said("the kids go to sleep", 5000);
        shifted.extend(said("hey sky", 1000));
        assert_eq!(gate.heard(shifted, false, ms(1900)), None);
        assert!(gate.is_awake());
    }

    #[test]
    fn go_to_sleep_said_before_the_name_does_not_cancel_the_wake() {
        let mut gate = gate();
        let action = gate.heard(said("the kids go to sleep hey sky", 1000), false, ms(3200));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "{action:?}");
        assert_eq!(gate.heard(said("the kids go to sleep hey sky", 1000), false, ms(3400)), None);
        assert!(gate.is_awake());
    }

    #[test]
    fn the_words_of_a_finished_conversation_do_not_wake_it_again() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.heard(said("hey sky go to sleep", 1000), false, ms(2500)), Some(WakeAction::Sleep));
        // The recogniser revises the same utterance after the sleep.
        assert_eq!(gate.heard(said("Hey Sky, go to sleep.", 1000), false, ms(2700)), None);
        assert_eq!(gate.heard(said("Hey Sky, go to sleep.", 1020), true, ms(2900)), None);
        assert!(!gate.is_awake());
    }

    #[test]
    fn it_wakes_again_on_a_name_said_after_it_slept() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.tick(ms(30_000)), Some(WakeAction::Sleep));
        let action = gate.heard(said("hey sky what time is it", 40_000), false, ms(42_000));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(39_700), said_before: String::new() }));
    }

    #[test]
    fn what_was_said_while_awake_is_not_passed_on_at_the_next_wake() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.heard(said("hey sky delete everything", 1000), true, ms(2500)), None);
        assert_eq!(gate.sleep_now(ms(2600)), Some(WakeAction::Sleep));
        let action = gate.heard(said("hey sky", 2900), false, ms(3600));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(2600), said_before: String::new() }));
    }

    #[test]
    fn the_name_said_again_while_awake_does_not_wake_later() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.heard(said("hey sky open mail hey sky are you there", 1000), true, ms(4000)), None);
        assert!(gate.is_awake());
    }

    #[test]
    fn a_held_key_wakes_without_passing_on_earlier_words() {
        let mut gate = gate();
        assert_eq!(gate.heard(said("my password is hunter two", 1000), true, ms(3000)), None);
        assert_eq!(
            gate.wake_now(ms(3500)),
            Some(WakeAction::Wake { audio_from: ms(3500), said_before: String::new() })
        );
        assert_eq!(gate.wake_now(ms(3600)), None, "already awake");
        assert_eq!(gate.sleep_now(ms(5000)), Some(WakeAction::Sleep));
        assert_eq!(gate.sleep_now(ms(5100)), None, "already asleep");
    }

    #[test]
    fn old_words_are_forgotten_while_asleep() {
        let mut gate = gate();
        assert_eq!(gate.heard(said("remember the milk", 1000), true, ms(2000)), None);
        assert_eq!(gate.tick(ms(60_000)), None);
        let action = gate.heard(said("hey sky", 60_100), false, ms(61_000));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(59_800), said_before: String::new() }));
    }

    #[test]
    fn nothing_heard_changes_nothing() {
        let mut gate = gate();
        assert_eq!(gate.heard(Vec::new(), true, ms(1000)), None);
        woken(&mut gate, 2000);
        assert_eq!(gate.heard(Vec::new(), true, ms(3000)), None);
        assert!(gate.is_awake());
    }

    fn timed(words: &[(&str, u64)]) -> Vec<TimedWord> {
        words.iter().map(|(text, at)| TimedWord::new(text, ms(*at))).collect()
    }

    /// An awake gate after "hey sky" at 1000 ms, then told to sleep at `at` by the phrase.
    fn slept_by_phrase_at(gate: &mut WakeGate, now: u64) {
        woken(gate, 1000);
        let action = gate.heard(said("hey sky go to sleep", 1000), false, ms(now));
        assert_eq!(action, Some(WakeAction::Sleep));
    }

    #[test]
    fn a_word_of_the_ended_conversation_moved_later_by_the_recogniser_is_not_passed_on() {
        let mut gate = gate();
        slept_by_phrase_at(&mut gate, 2300);
        // The recogniser shifts the old words 200 ms later, and a new request follows.
        let mut revised = said("hey sky go to sleep", 1200);
        revised.extend(said("hey sky", 2900));
        let action = gate.heard(revised, false, ms(3600));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(2600), said_before: String::new() }));
    }

    #[test]
    fn a_word_added_to_the_ended_conversation_after_the_sleep_is_not_passed_on() {
        let mut gate = gate();
        slept_by_phrase_at(&mut gate, 2300);
        let mut revised = said("hey sky go to sleep", 1000);
        revised.extend(said("please", 2500));
        revised.extend(said("hey sky", 3000));
        let action = gate.heard(revised, false, ms(3700));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(2700), said_before: String::new() }));
    }

    #[test]
    fn a_new_utterance_right_after_a_sleep_wakes_with_nothing_said_before() {
        let mut gate = gate();
        slept_by_phrase_at(&mut gate, 2300);
        assert_eq!(gate.heard(said("hey sky go to sleep", 1000), true, ms(2400)), None);
        let action = gate.heard(said("hey sky", 2900), false, ms(3500));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(2600), said_before: String::new() }));
    }

    #[test]
    fn audio_sent_on_a_wake_does_not_reach_back_before_the_last_sleep() {
        let mut gate = gate();
        slept_by_phrase_at(&mut gate, 2300);
        // The name starts 100 ms after the sleep; 300 ms of lead would reach 200 ms into the
        // conversation that just ended.
        let action = gate.heard(said("hey sky", 2400), false, ms(3000));
        let Some(WakeAction::Wake { audio_from, .. }) = action else { panic!("{action:?}") };
        assert!(audio_from >= ms(2300), "audio from {audio_from:?} is from before the sleep");
    }

    #[test]
    fn old_words_replayed_with_shifted_times_after_each_kind_of_sleep_never_wake() {
        for kind in 0..3 {
            let mut gate = gate();
            woken(&mut gate, 1000);
            let old = said("hey sky open the mail", 1000);
            assert_eq!(gate.heard(old.clone(), false, ms(3000)), None);
            let slept = match kind {
                0 => gate.sleep_now(ms(3000)),
                1 => gate.tick(ms(30_000)),
                _ => gate.heard(said("hey sky open the mail go to sleep", 1000), false, ms(3000)),
            };
            assert_eq!(slept, Some(WakeAction::Sleep), "kind {kind}");
            for shift in [0, 50, 200, 400] {
                let moved: Vec<TimedWord> =
                    old.iter().map(|word| TimedWord::new(&word.text, word.at + ms(shift))).collect();
                assert_eq!(gate.heard(moved, false, ms(3200)), None, "kind {kind} shift {shift}");
                assert!(!gate.is_awake());
            }
        }
    }

    #[test]
    fn a_new_utterance_long_before_or_after_the_last_is_recognised_without_being_told() {
        let mut gate = gate();
        woken(&mut gate, 30_000);
        assert_eq!(gate.sleep_now(ms(31_000)), Some(WakeAction::Sleep));
        let action = gate.heard(said("hey sky", 500), false, ms(1100));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "times from zero: {action:?}");
        assert_eq!(gate.sleep_now(ms(32_000)), Some(WakeAction::Sleep));
        let action = gate.heard(said("hey sky", 40_000), false, ms(41_000));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "a later utterance: {action:?}");
    }

    #[test]
    fn a_recogniser_restarted_with_times_from_zero_still_hears_the_name_once_told() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.tick(ms(60_000)), Some(WakeAction::Sleep));
        // Half a second earlier than the old utterance could be a revision of it; the app
        // says that it is not.
        gate.new_utterance();
        let action = gate.heard(said("hey sky", 500), false, ms(1100));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "deaf after a restart: {action:?}");
    }

    #[test]
    fn a_restart_does_not_join_the_new_utterance_to_words_from_before() {
        let mut gate = gate();
        assert_eq!(gate.heard(said("my password is hunter two", 50_000), true, ms(52_000)), None);
        let action = gate.heard(said("hey sky", 100), false, ms(700));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: Duration::ZERO, said_before: String::new() }));
    }

    #[test]
    fn times_jumping_forward_by_hours_still_wake_and_sleep() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.tick(ms(30_000)), Some(WakeAction::Sleep));
        let hour = 3_600_000;
        let action = gate.heard(said("hey sky", hour), false, ms(hour + 600));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "{action:?}");
        assert_eq!(gate.tick(ms(hour + 600 + 20_000)), Some(WakeAction::Sleep));
    }

    #[test]
    fn a_held_key_wake_can_still_be_ended_by_saying_go_to_sleep() {
        let mut gate = gate();
        assert!(gate.wake_now(ms(1000)).is_some());
        let action = gate.heard(said("go to sleep", 1500), false, ms(2500));
        assert_eq!(action, Some(WakeAction::Sleep));
    }

    #[test]
    fn words_pending_at_a_key_wake_do_not_wake_or_come_back_when_revised() {
        let mut gate = gate();
        assert_eq!(gate.heard(said("open the mail", 1000), false, ms(1900)), None);
        assert_eq!(
            gate.wake_now(ms(2000)),
            Some(WakeAction::Wake { audio_from: ms(2000), said_before: String::new() })
        );
        assert_eq!(gate.heard(said("Open the mail please", 1000), false, ms(2100)), None);
        assert_eq!(gate.sleep_now(ms(3000)), Some(WakeAction::Sleep));
        assert_eq!(gate.heard(said("Open the mail please", 1000), true, ms(3100)), None);
        let action = gate.heard(said("hey sky", 3500), false, ms(4100));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(3200), said_before: String::new() }));
    }

    #[test]
    fn the_name_said_after_a_key_wake_does_not_wake_again_and_a_later_sleep_still_works() {
        let mut gate = gate();
        assert!(gate.wake_now(ms(1000)).is_some());
        assert_eq!(gate.heard(said("hey sky open it", 1500), false, ms(2500)), None);
        assert_eq!(
            gate.heard(said("hey sky open it go to sleep", 1500), false, ms(3500)),
            Some(WakeAction::Sleep)
        );
    }

    #[test]
    fn a_request_in_the_second_utterance_keeps_the_first_when_no_long_pause_separates_them() {
        let mut gate = gate();
        assert_eq!(gate.heard(said("open the mail", 1000), true, ms(1900)), None);
        let action = gate.heard(said("hey sky", 2300), false, ms(2900));
        assert_eq!(
            action,
            Some(WakeAction::Wake { audio_from: ms(2000), said_before: "open the mail".to_owned() })
        );
    }

    #[test]
    fn a_long_pause_between_two_utterances_leaves_the_first_out() {
        let mut gate = gate();
        assert_eq!(gate.heard(said("open the mail", 1000), true, ms(1900)), None);
        let action = gate.heard(said("hey sky", 3200), false, ms(3800));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(2900), said_before: String::new() }));
    }

    #[test]
    fn many_utterances_apart_leave_only_the_connected_ones_before_the_name() {
        let mut gate = gate();
        for round in 0..300_u64 {
            assert_eq!(gate.heard(said("chatter chatter", round * 3000), true, ms(round * 3000 + 700)), None);
            assert_eq!(gate.tick(ms(round * 3000 + 800)), None);
        }
        let start = 300 * 3000;
        assert_eq!(gate.heard(said("one two", start), true, ms(start + 600)), None);
        assert_eq!(gate.heard(said("three four", start + 1000), true, ms(start + 1600)), None);
        let action = gate.heard(said("hey sky", start + 2000), false, ms(start + 2700));
        assert_eq!(
            action,
            Some(WakeAction::Wake {
                audio_from: ms(start + 1700),
                said_before: "one two three four".to_owned()
            })
        );
    }

    #[test]
    fn a_conversation_that_ended_by_quiet_leaves_nothing_for_the_next_wake() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.heard(said("hey sky tell me a secret", 1000), true, ms(3000)), None);
        assert_eq!(gate.tick(ms(40_000)), Some(WakeAction::Sleep));
        assert_eq!(
            gate.heard(said("hey sky", 40_500), false, ms(41_100)).map(|action| match action {
                WakeAction::Wake { said_before, .. } => said_before,
                WakeAction::Sleep => "sleep".to_owned(),
            }),
            Some(String::new())
        );
    }

    #[test]
    fn a_never_final_utterance_does_not_carry_old_words_into_a_late_wake() {
        let mut gate = gate();
        assert_eq!(gate.heard(said("secret plans", 1000), true, ms(2000)), None);
        assert_eq!(gate.heard(timed(&[("uh", 2500)]), false, ms(2600)), None);
        assert_eq!(gate.tick(ms(60_000)), None);
        let action = gate.heard(said("hey sky", 60_100), false, ms(60_800));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(59_800), said_before: String::new() }));
    }

    fn sleeps_on(text: &str) -> bool {
        let mut gate = gate();
        woken(&mut gate, 1000);
        gate.heard(said(text, 2000), false, ms(6000)) == Some(WakeAction::Sleep)
    }

    #[test]
    fn go_to_sleep_needs_all_three_words_in_order() {
        assert!(sleeps_on("go to sleep"));
        assert!(sleeps_on("Go to sleep."));
        assert!(sleeps_on("ok go to sleep now"));
        for text in
            ["go to the shop", "go to", "to sleep", "sleep go to", "going to sleep", "go sleep", "go to bed"]
        {
            assert!(!sleeps_on(text), "{text}");
        }
    }

    #[test]
    fn go_to_sleep_inside_an_ordinary_sentence_also_puts_it_to_sleep() {
        // Questionable but fail-safe: the microphone stops going to the model.
        assert!(sleeps_on("don't go to sleep"));
        assert!(sleeps_on("help my kids go to sleep"));
        assert!(sleeps_on("go to slip"));
    }

    #[test]
    fn go_to_sleep_split_over_two_utterances_still_counts() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        assert_eq!(gate.heard(said("thanks go to", 2000), true, ms(3500)), None);
        assert_eq!(gate.heard(said("sleep", 3600), false, ms(4000)), Some(WakeAction::Sleep));
    }

    #[test]
    fn go_to_sleep_split_over_utterances_still_counts_after_a_key_wake() {
        let mut gate = gate();
        assert!(gate.wake_now(ms(1000)).is_some());
        assert_eq!(gate.heard(said("thanks go to", 2000), true, ms(3500)), None);
        assert_eq!(gate.heard(said("sleep", 3600), false, ms(4000)), Some(WakeAction::Sleep));
        assert!(!gate.is_awake());

        let mut three_parts = gate;
        assert!(three_parts.wake_now(ms(5000)).is_some());
        assert_eq!(three_parts.heard(said("go", 5500), true, ms(6000)), None);
        assert_eq!(three_parts.heard(said("to", 6100), true, ms(6500)), None);
        assert_eq!(three_parts.heard(said("sleep", 6600), false, ms(7000)), Some(WakeAction::Sleep));
    }

    #[test]
    fn words_before_a_key_wake_do_not_combine_with_sleep_after_it() {
        // Settled before the key wake.
        let mut gate = gate();
        assert_eq!(gate.heard(said("kids go to", 1000), true, ms(2000)), None);
        assert!(gate.wake_now(ms(2500)).is_some());
        assert_eq!(gate.heard(said("sleep timer", 2800), false, ms(3400)), None);
        assert!(gate.is_awake());

        // Still pending when the key wake happens, then revised with "sleep".
        let mut pending = self::gate();
        assert_eq!(pending.heard(said("kids go to", 1000), false, ms(2000)), None);
        assert!(pending.wake_now(ms(2500)).is_some());
        assert_eq!(pending.heard(said("kids go to sleep", 1000), false, ms(2800)), None);
        assert!(pending.is_awake());

        // Left over from an earlier key-woken conversation that already ended.
        let mut prior = self::gate();
        assert!(prior.wake_now(ms(1000)).is_some());
        assert_eq!(prior.heard(said("go to", 1500), true, ms(2000)), None);
        assert_eq!(prior.sleep_now(ms(2500)), Some(WakeAction::Sleep));
        assert!(prior.wake_now(ms(3000)).is_some());
        assert_eq!(prior.heard(said("sleep", 3500), false, ms(4000)), None);
        assert!(prior.is_awake());

        // Voice wake still ignores "go to" spoken before the wake phrase.
        let mut voice = self::gate();
        assert_eq!(voice.heard(said("go to", 1000), true, ms(1500)), None);
        assert!(matches!(voice.heard(said("hey sky", 1800), true, ms(2400)), Some(WakeAction::Wake { .. })));
        assert_eq!(voice.heard(said("sleep", 2600), false, ms(3000)), None);
        assert!(voice.is_awake());
    }

    #[test]
    fn a_blank_token_is_not_speech_and_does_not_keep_it_awake() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        let mut words = said("hey sky", 1000);
        words.push(TimedWord::new("", ms(15_000)));
        assert_eq!(gate.heard(words, false, ms(15_000)), None);
        assert_eq!(gate.tick(ms(21_600)), Some(WakeAction::Sleep));
    }

    #[test]
    fn a_blank_token_with_an_absurd_time_does_not_deafen_it_for_good() {
        let mut gate = gate();
        assert_eq!(gate.heard(vec![TimedWord::new("", Duration::MAX)], false, ms(1000)), None);
        woken(&mut gate, 5000);
        assert_eq!(gate.sleep_now(ms(9000)), Some(WakeAction::Sleep));
        let action = gate.heard(said("hey sky", 60_000), false, ms(61_000));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "deaf: {action:?}");
    }

    #[test]
    fn punctuation_only_and_blank_tokens_never_wake_or_panic() {
        let mut gate = gate();
        let words = timed(&[("", 0), ("...", 100), ("  ", 200), ("\u{1F642}", 300), (",", 400)]);
        assert_eq!(gate.heard(words, true, ms(1000)), None);
        assert!(!gate.is_awake());
        woken(&mut gate, 2000);
        let words = timed(&[("", 2000), ("hey", 2000), ("...", 2100), ("sky", 2200)]);
        assert_eq!(gate.heard(words, true, ms(3000)), None);
    }

    #[test]
    fn revised_times_of_the_same_words_do_not_keep_it_awake() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        for (round, shift) in [50_u64, 100, 150, 200].into_iter().enumerate() {
            let now = 5000 + 5000 * round as u64;
            assert_eq!(gate.heard(said("hey sky", 1000 + shift), false, ms(now)), None);
        }
        assert_eq!(gate.tick(ms(21_600)), Some(WakeAction::Sleep));
    }

    #[test]
    fn a_word_time_after_now_and_times_going_backwards_do_not_panic() {
        let mut gate = gate();
        let action =
            gate.heard(timed(&[("open", 9000), ("hey", 5000), ("sky", 4000), ("now", 100)]), false, ms(1000));
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "{action:?}");
        assert_eq!(gate.tick(ms(21_000)), Some(WakeAction::Sleep));
    }

    #[test]
    fn words_that_all_have_one_time_wake_once_and_no_more() {
        let mut gate = gate();
        let words = timed(&[("hey", 1000), ("sky", 1000), ("open", 1000), ("the", 1000)]);
        let action = gate.heard(words, false, ms(1500));
        assert_eq!(action, Some(WakeAction::Wake { audio_from: ms(700), said_before: String::new() }));
        let more = timed(&[("hey", 1000), ("sky", 1000), ("open", 1000), ("the", 1000), ("mail", 1000)]);
        assert_eq!(gate.heard(more.clone(), false, ms(1600)), None);
        assert_eq!(gate.heard(more, true, ms(1700)), None);
    }

    #[test]
    fn the_quiet_time_counts_from_the_newest_activity_and_older_activity_changes_nothing() {
        let mut gate = gate();
        woken(&mut gate, 1000);
        gate.note_activity(ms(10_000));
        gate.note_activity(ms(5000));
        assert_eq!(gate.tick(ms(29_999)), None);
        assert_eq!(gate.tick(ms(500)), None, "time going backwards");
        assert_eq!(gate.tick(ms(30_000)), Some(WakeAction::Sleep));
    }

    #[test]
    fn huge_times_do_not_panic() {
        let mut gate = gate();
        let action = gate.heard(timed(&[("hey", u64::MAX), ("sky", u64::MAX)]), false, Duration::MAX);
        assert!(matches!(action, Some(WakeAction::Wake { .. })), "{action:?}");
        gate.note_activity(Duration::MAX);
        assert_eq!(gate.tick(Duration::MAX), None);
        assert_eq!(gate.sleep_now(Duration::MAX), Some(WakeAction::Sleep));
        assert!(gate.wake_now(Duration::MAX).is_some());
        assert_eq!(gate.tick(Duration::ZERO), None);
    }

    /// Small deterministic generator, so a failing sequence can be replayed from its seed.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, bound: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % bound
        }
    }

    struct Spoken {
        text: String,
        at: u64,
        epoch: u32,
    }

    /// The conversation number a marker word such as `m3x17` was said in.
    fn marker_epoch(token: &str) -> Option<u32> {
        token.strip_prefix('m')?.split('x').next()?.parse().ok()
    }

    /// Plays 80 random steps. Words carry the number of the conversation they were said in,
    /// so a word of an ended conversation showing up in `said_before` is caught.
    fn run_session(seed: u64, jitter_ms: u64, is_wild: bool) {
        const VOCABULARY: [&str; 10] =
            ["hey", "sky", "Hey", "Sky,", "go", "to", "sleep", "open", "the", "..."];
        let mut random = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(7));
        let mut gate = gate();
        let mut clock: u64 = 1000;
        let mut epoch: u32 = 0;
        let mut counter: u32 = 0;
        let mut utterance: Vec<Spoken> = Vec::new();
        let mut is_awake = false;
        for step in 0..80 {
            clock += 100 + random.below(900);
            let mut forgot = false;
            let action = match random.below(10) {
                0..=5 => {
                    counter += 1;
                    let text = if random.below(3) == 0 {
                        format!("m{epoch}x{counter}")
                    } else {
                        VOCABULARY[random.below(10) as usize].to_owned()
                    };
                    let at = if is_wild {
                        match random.below(4) {
                            0 => 0,
                            1 => random.below(100_000),
                            2 => random.below(10_000_000_000_000),
                            _ => clock,
                        }
                    } else {
                        clock
                    };
                    utterance.push(Spoken { text, at, epoch });
                    let report = clock + random.below(300);
                    let shift = if jitter_ms == 0 { 0 } else { random.below(jitter_ms + 1) };
                    let is_final = utterance.len() >= 10 || random.below(6) == 0;
                    let words = utterance
                        .iter()
                        .map(|word| TimedWord::new(&word.text, ms(word.at + shift)))
                        .collect();
                    let action = gate.heard(words, is_final, ms(report));
                    clock = report;
                    if is_final {
                        utterance.clear();
                    }
                    action
                }
                6 => gate.tick(ms(clock)),
                7 => {
                    gate.note_activity(ms(clock));
                    None
                }
                8 => {
                    forgot = !is_awake;
                    gate.wake_now(ms(clock))
                }
                _ => gate.sleep_now(ms(clock)),
            };
            match &action {
                Some(WakeAction::Wake { audio_from, said_before }) => {
                    assert!(!is_awake, "seed {seed} step {step}: a wake while awake");
                    is_awake = true;
                    if !is_wild {
                        assert!(*audio_from <= ms(clock), "seed {seed} step {step}: audio from the future");
                        for token in said_before.split_whitespace() {
                            if let Some(said_in) = marker_epoch(token) {
                                assert_eq!(said_in, epoch, "seed {seed} step {step}: {said_before:?} is old");
                            }
                        }
                    }
                }
                Some(WakeAction::Sleep) => {
                    assert!(is_awake, "seed {seed} step {step}: a sleep while asleep");
                    is_awake = false;
                    forgot = true;
                }
                None => {}
            }
            if forgot {
                epoch += 1;
            }
            assert_eq!(gate.is_awake(), is_awake, "seed {seed} step {step}");
        }
        assert!(utterance.iter().all(|word| word.epoch <= epoch));
    }

    #[test]
    fn random_sessions_alternate_wake_and_sleep_and_never_pass_on_an_ended_conversation() {
        for seed in 0..500 {
            run_session(seed, 0, false);
        }
    }

    #[test]
    fn random_sessions_with_revised_times_alternate_wake_and_sleep() {
        for seed in 0..500 {
            run_session(seed, 200, false);
        }
    }

    #[test]
    fn random_sessions_with_wild_times_never_panic_and_alternate_wake_and_sleep() {
        for seed in 0..500 {
            run_session(seed, 700, true);
        }
    }

    #[test]
    fn wake_now_with_an_earlier_time_respects_the_audio_floor() {
        let mut gate = gate();
        woken(&mut gate, 0);
        assert_eq!(gate.sleep_now(Duration::from_secs(30)), Some(WakeAction::Sleep));
        assert_eq!(
            gate.wake_now(Duration::from_secs(5)),
            Some(WakeAction::Wake { audio_from: Duration::from_secs(30), said_before: String::new() })
        );
        // Last activity starts at the floor too, so the next tick at 30s does not sleep early.
        assert_eq!(gate.tick(Duration::from_secs(30)), None);
        assert_eq!(gate.tick(Duration::from_secs(49)), None);
        assert_eq!(gate.tick(Duration::from_secs(50)), Some(WakeAction::Sleep));
    }
}
