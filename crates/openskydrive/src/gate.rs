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
    /// A request: stop the assistant for good.
    Interrupt {
        /// Ask for a reply now. False while the person is still speaking; the reply is
        /// asked for when they stop.
        should_reply: bool,
    },
    /// Noise: forget this piece of audio, and stay paused because more sound is coming in.
    Discard(String),
    /// Not a request after all: carry on where the assistant was.
    Resume {
        /// The piece of audio to forget, when it was only noise.
        discard: Option<String>,
        /// Ask for a reply once the assistant has finished, because the person said a
        /// word of agreement that it may be waiting for.
        should_reply: bool,
    },
}

/// What a piece of speech turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// Words meant for the assistant.
    Request,
    /// A word of agreement. It does not stop the assistant, but it may be the answer to a
    /// question, so the model gets to hear it.
    Acknowledgement,
    /// Nothing, a hum, or the stray text a transcriber invents for noise.
    Noise,
}

/// Sounds people make while listening that carry no meaning.
const FILLERS: [&str; 17] = [
    "mm", "mmm", "hm", "hmm", "uh", "um", "oh", "ah", "eh", "er", "erm", "huh", "ha", "aha", "wow", "ooh",
    "whoa",
];

/// Short words of agreement.
const ACKNOWLEDGEMENTS: [&str; 6] = ["yeah", "yep", "yup", "mhm", "cool", "nice"];

/// Sorts a transcript into request, acknowledgement or noise.
pub fn classify(transcript: &str) -> Heard {
    let lowered = transcript.to_lowercase();
    let words: Vec<&str> = lowered
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    // Sessions are English for now, so text in another script is noise that was "heard"
    // as a foreign word.
    let is_request = |word: &&str| word.is_ascii() && !ACKNOWLEDGEMENTS.contains(word) && !is_filler(word);
    if words.iter().any(is_request) {
        return Heard::Request;
    }
    if words.iter().any(|word| ACKNOWLEDGEMENTS.contains(word)) {
        return Heard::Acknowledgement;
    }
    Heard::Noise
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
    /// An acknowledgement was heard during this pause and kept in the conversation.
    has_kept_words: bool,
    /// Pieces of speech heard while holding whose words are not known yet.
    awaited: Vec<String>,
}

impl Gate {
    /// True while the person is still making a sound: what they say is not over yet.
    pub fn is_sound_coming_in(&self) -> bool {
        self.is_sound_coming_in
    }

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
            // Nothing is paused, so there is no reason to make the person wait.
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
        let discard = match classify(transcript) {
            Heard::Request => return self.interrupt(),
            Heard::Acknowledgement => {
                self.has_kept_words = true;
                None
            }
            Heard::Noise => Some(item_id.to_owned()),
        };
        if self.is_sound_coming_in || !self.awaited.is_empty() {
            return discard.map_or(Step::Nothing, Step::Discard);
        }
        self.is_holding = false;
        Step::Resume { discard, should_reply: std::mem::take(&mut self.has_kept_words) }
    }

    /// The words of the item `item_id` did not arrive in time. Treated as a request: one
    /// that was really made must never be dropped.
    pub fn on_timeout(&mut self, item_id: &str) -> Step {
        if self.take_awaited(item_id) { self.interrupt() } else { Step::Nothing }
    }

    /// Ends any pause, for when the assistant was stopped some other way. Whether sound is
    /// coming in right now is a fact about the microphone and is kept.
    pub fn reset(&mut self) {
        *self = Self { is_sound_coming_in: self.is_sound_coming_in, ..Self::default() };
    }

    /// Forgets everything, the sound coming in included: listening has paused, so what was
    /// being said will not be heard to its end.
    pub fn clear(&mut self) {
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
        self.reset();
        // While the person is still speaking, the rest belongs to the same request: the
        // reply is asked for when the sound stops.
        Step::Interrupt { should_reply: !self.is_sound_coming_in }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERRUPT_AND_REPLY: Step = Step::Interrupt { should_reply: true };

    fn resume_after_noise(item_id: &str) -> Step {
        Step::Resume { discard: Some(item_id.to_owned()), should_reply: false }
    }

    #[test]
    fn noise_and_fillers_are_noise() {
        for transcript in
            ["", "   ", ".", "Mm.", "Hmm...", "uh, um", "Oh!", "음.", "어?", "Wow", "MMN", "Hmn"]
        {
            assert_eq!(classify(transcript), Heard::Noise, "{transcript:?}");
        }
    }

    #[test]
    fn words_of_agreement_are_acknowledgements() {
        for transcript in ["Yeah.", "yep", "Mhm.", "Oh, nice", "cool, cool"] {
            assert_eq!(classify(transcript), Heard::Acknowledgement, "{transcript:?}");
        }
    }

    #[test]
    fn everything_else_is_a_request() {
        for transcript in ["Stop.", "No", "wait", "Okay, open Safari", "Yes", "Yeah, do it", "3", "Rock"] {
            assert_eq!(classify(transcript), Heard::Request, "{transcript:?}");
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
        assert_eq!(gate.on_transcript("a", ""), resume_after_noise("a"));
        assert!(!gate.is_holding());
    }

    #[test]
    fn a_request_while_busy_interrupts() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        assert_eq!(gate.on_transcript("a", "No, stop that."), INTERRUPT_AND_REPLY);
        assert!(!gate.is_holding());
        assert_eq!(gate.on_timeout("a"), Step::Nothing);
    }

    #[test]
    fn an_acknowledgement_resumes_and_is_answered_afterwards() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        assert_eq!(gate.on_transcript("a", "Yeah."), Step::Resume { discard: None, should_reply: true });
        // The next pause starts clean.
        gate.on_speech_started(true);
        gate.on_speech_stopped("b");
        assert_eq!(gate.on_transcript("b", ""), resume_after_noise("b"));
    }

    #[test]
    fn missing_words_count_as_a_request() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        assert_eq!(gate.on_timeout("a"), INTERRUPT_AND_REPLY);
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
        assert_eq!(gate.on_transcript("b", "close the window"), INTERRUPT_AND_REPLY);
    }

    #[test]
    fn a_request_whose_speaker_is_still_talking_is_answered_when_they_stop() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        gate.on_speech_started(true);
        assert_eq!(gate.on_transcript("a", "Stop."), Step::Interrupt { should_reply: false });
        assert!(!gate.is_holding());
        // The app stops the assistant, which resets the gate; the microphone state survives.
        gate.reset();
        assert_eq!(gate.on_speech_stopped("b"), Step::Reply);
        assert_eq!(gate.on_transcript("b", "Open Safari instead"), Step::Nothing);
    }

    #[test]
    fn two_pieces_resume_only_after_both_are_known() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        gate.on_speech_started(true);
        gate.on_speech_stopped("b");
        assert_eq!(gate.on_transcript("b", ""), Step::Discard("b".to_owned()));
        assert_eq!(gate.on_transcript("a", "uh"), resume_after_noise("a"));
    }

    #[test]
    fn an_acknowledgement_in_one_piece_is_answered_after_noise_in_the_other() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        gate.on_speech_started(true);
        gate.on_speech_stopped("b");
        assert_eq!(gate.on_transcript("a", "yep"), Step::Nothing);
        assert_eq!(
            gate.on_transcript("b", ""),
            Step::Resume { discard: Some("b".to_owned()), should_reply: true }
        );
    }

    #[test]
    fn a_request_in_the_first_piece_is_not_lost_to_noise_in_the_second() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.on_speech_stopped("a");
        gate.on_speech_started(true);
        gate.on_speech_stopped("b");
        assert_eq!(gate.on_transcript("b", ""), Step::Discard("b".to_owned()));
        assert_eq!(gate.on_transcript("a", "stop"), INTERRUPT_AND_REPLY);
    }

    #[test]
    fn words_for_unknown_pieces_change_nothing() {
        let mut gate = Gate::default();
        assert_eq!(gate.on_transcript("x", "hello"), Step::Nothing);
        assert_eq!(gate.on_timeout("x"), Step::Nothing);
        gate.reset();
        assert!(!gate.is_holding());
    }

    #[test]
    fn reset_keeps_the_sound_coming_in_but_clear_forgets_it() {
        let mut gate = Gate::default();
        gate.on_speech_started(true);
        gate.reset();
        assert!(gate.is_sound_coming_in());
        assert!(!gate.is_holding());
        gate.on_speech_started(true);
        gate.clear();
        assert!(!gate.is_sound_coming_in());
        assert!(!gate.is_holding());
    }
}
