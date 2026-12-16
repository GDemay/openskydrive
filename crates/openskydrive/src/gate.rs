//! Decides what a sound from the microphone means while the assistant is busy.
//!
//! Speech detection also fires on a cough, a keyboard or a door. Stopping the assistant
//! for each of those loses the rest of its answer. So a sound only pauses it; it is stopped
//! for good once the words are known to be something said to it, and carries on otherwise.

/// What the app should do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Nothing.
    Nothing,
    /// The assistant is idle and somebody may be speaking: take a fresh picture for the model.
    Look,
    /// Hold the assistant's voice and its next commands, keeping both for later.
    Pause,
    /// Wait for the words of this piece of speech, but not for ever.
    Wait(String),
    /// Ask the model for a reply to what was just said.
    Reply,
    /// Real speech: stop the assistant for good, then ask for a reply.
    Interrupt,
    /// Not speech after all: forget this piece of audio, and stay paused because more
    /// sound is still coming in.
    Discard(String),
    /// Not speech after all: forget this piece of audio and carry on where the assistant
    /// was.
    Resume(String),
}

/// Sounds people make while listening that are not requests.
const FILLERS: [&str; 22] = [
    "mm", "mmm", "mhm", "hm", "hmm", "uh", "um", "oh", "ah", "eh", "er", "erm", "huh", "ha", "aha", "wow",
    "yeah", "yep", "nice", "cool", "ooh", "whoa",
];

/// True when `transcript` holds words meant for the assistant, as opposed to nothing, a
/// filler sound, or the stray text a transcriber invents for noise.
pub fn is_clear_speech(transcript: &str) -> bool {
    let lowered = transcript.to_lowercase();
    let mut words = lowered
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .peekable();
    if words.peek().is_none() {
        return false;
    }
    // Sessions are English for now, so text in another script is noise that was "heard"
    // as a foreign word.
    words.any(|word| word.is_ascii() && !is_filler(word))
}

/// True for a sound people make while listening, however the transcriber spelled it: a
/// known filler, or a hum written with only the letters m, h and n ("mmn", "hmn").
fn is_filler(word: &str) -> bool {
    FILLERS.contains(&word) || word.chars().all(|letter| matches!(letter, 'm' | 'h' | 'n'))
}

/// The state of one conversation's microphone gate.
#[derive(Debug, Default)]
pub struct Gate {
    is_holding: bool,
    is_sound_coming_in: bool,
    /// Pieces of speech heard while holding whose words are not known yet.
    awaited: Vec<String>,
}

impl Gate {
    /// True while the assistant is paused, waiting to learn what a sound was.
    #[cfg(test)]
    pub fn is_holding(&self) -> bool {
        self.is_holding
    }

    /// Speech detection reported a sound. `is_busy` says whether the assistant is talking
    /// or acting, or about to.
    pub fn on_speech_started(&mut self, is_busy: bool) -> Step {
        self.is_sound_coming_in = true;
        if self.is_holding {
            return Step::Nothing;
        }
        if !is_busy {
            return Step::Look;
        }
        self.is_holding = true;
        Step::Pause
    }

    /// The sound ended and the service stored it as the item `item_id`.
    pub fn on_speech_stopped(&mut self, item_id: &str) -> Step {
        self.is_sound_coming_in = false;
        if !self.is_holding {
            // Nothing was interrupted, so there is no reason to make the person wait.
            return Step::Reply;
        }
        self.awaited.push(item_id.to_owned());
        Step::Wait(item_id.to_owned())
    }

    /// The words of the item `item_id` arrived.
    pub fn on_transcript(&mut self, item_id: &str, transcript: &str) -> Step {
        if !self.take_awaited(item_id) {
            return Step::Nothing;
        }
        if is_clear_speech(transcript) {
            return self.interrupt();
        }
        if self.is_sound_coming_in || !self.awaited.is_empty() {
            return Step::Discard(item_id.to_owned());
        }
        self.is_holding = false;
        Step::Resume(item_id.to_owned())
    }

    /// The words of the item `item_id` did not arrive in time. Treated as real speech: a
    /// request that was really made must never be dropped.
    pub fn on_timeout(&mut self, item_id: &str) -> Step {
        if self.take_awaited(item_id) { self.interrupt() } else { Step::Nothing }
    }

    /// Forgets everything, for when the assistant was stopped some other way.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn take_awaited(&mut self, item_id: &str) -> bool {
        let Some(index) = self.awaited.iter().position(|awaited| awaited == item_id) else {
            return false;
        };
        self.awaited.remove(index);
        self.is_holding
    }

    fn interrupt(&mut self) -> Step {
        let is_sound_coming_in = self.is_sound_coming_in;
        self.reset();
        // More speech may follow; it belongs to the same request, not to a new hold.
        self.is_sound_coming_in = is_sound_coming_in;
        Step::Interrupt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_and_fillers_are_not_clear_speech() {
        for transcript in [
            "",
            "   ",
            ".",
            "Mm.",
            "Hmm...",
            "uh, um",
            "Oh!",
            "음.",
            "어?",
            "Yeah.",
            "Wow, nice",
            "MMN",
            "Hmn",
        ] {
            assert!(!is_clear_speech(transcript), "{transcript:?}");
        }
    }

    #[test]
    fn requests_are_clear_speech() {
        for transcript in ["Stop.", "No", "wait", "Okay, open Safari", "Oh, close that window", "3", "Rock"] {
            assert!(is_clear_speech(transcript), "{transcript:?}");
        }
    }

    #[test]
    fn a_sound_while_idle_gets_a_reply_without_waiting() {
        let mut gate = Gate::default();
        assert_eq!(gate.on_speech_started(false), Step::Look);
        assert!(!gate.is_holding());
        assert_eq!(gate.on_speech_stopped("a"), Step::Reply);
        assert_eq!(gate.on_transcript("a", "open Safari"), Step::Nothing);
    }

    #[test]
    fn noise_while_busy_pauses_and_then_resumes() {
        let mut gate = Gate::default();
        assert_eq!(gate.on_speech_started(true), Step::Pause);
        assert!(gate.is_holding());
        assert_eq!(gate.on_speech_stopped("a"), Step::Wait("a".to_owned()));
        assert_eq!(gate.on_transcript("a", ""), Step::Resume("a".to_owned()));
        assert!(!gate.is_holding());
    }

    #[test]
    fn a_request_while_busy_interrupts() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        assert_eq!(gate.on_transcript("a", "No, stop that."), Step::Interrupt);
        assert!(!gate.is_holding());
        assert_eq!(gate.on_timeout("a"), Step::Nothing);
    }

    #[test]
    fn missing_words_count_as_a_request() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        assert_eq!(gate.on_timeout("a"), Step::Interrupt);
        assert_eq!(gate.on_transcript("a", ""), Step::Nothing);
    }

    #[test]
    fn noise_followed_by_more_sound_stays_paused() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        assert_eq!(gate.on_speech_started(true), Step::Nothing);
        assert_eq!(gate.on_transcript("a", "Mm."), Step::Discard("a".to_owned()));
        assert!(gate.is_holding());
        assert_eq!(gate.on_speech_stopped("b"), Step::Wait("b".to_owned()));
        assert_eq!(gate.on_transcript("b", "close the window"), Step::Interrupt);
    }

    #[test]
    fn two_pieces_resume_only_after_both_are_known() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        gate.on_speech_started(true);
        gate.on_speech_stopped("b");
        assert_eq!(gate.on_transcript("b", ""), Step::Discard("b".to_owned()));
        assert_eq!(gate.on_transcript("a", "uh"), Step::Resume("a".to_owned()));
    }

    #[test]
    fn a_request_in_the_first_piece_is_not_lost_to_noise_in_the_second() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        gate.on_speech_started(true);
        gate.on_speech_stopped("b");
        assert_eq!(gate.on_transcript("b", ""), Step::Discard("b".to_owned()));
        assert_eq!(gate.on_transcript("a", "stop"), Step::Interrupt);
    }

    #[test]
    fn words_for_unknown_pieces_change_nothing() {
        let mut gate = Gate::default();
        assert_eq!(gate.on_transcript("x", "hello"), Step::Nothing);
        assert_eq!(gate.on_timeout("x"), Step::Nothing);
        gate.reset();
        assert!(!gate.is_holding());
    }
}
