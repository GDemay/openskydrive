//! Words that control a running task, recognised on the person's transcript without
//! waiting for the model: "stop", "pause", "continue" and their close variants.
//!
//! Only a whole utterance counts. "Stop" is a command; "stop the music and open Spotify" is
//! a request for the model. Polite and filler words around the command are allowed.

/// A command for the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskWord {
    /// End the task.
    Stop,
    /// Hold the task until the person says to go on.
    Pause,
    /// Go on with a paused task.
    Continue,
}

/// Words that may surround a command without changing it.
const EXTRA_WORDS: [&str; 17] = [
    "please",
    "now",
    "the",
    "task",
    "it",
    "that",
    "this",
    "ok",
    "okay",
    "hey",
    "sky",
    "skydrive",
    "openskydrive",
    "just",
    "right",
    "thanks",
    "so",
];

/// The commands, written with their extra words removed.
const PHRASES: [(&str, TaskWord); 26] = [
    ("stop", TaskWord::Stop),
    ("stop stop", TaskWord::Stop),
    ("cancel", TaskWord::Stop),
    ("abort", TaskWord::Stop),
    ("never mind", TaskWord::Stop),
    ("nevermind", TaskWord::Stop),
    ("enough", TaskWord::Stop),
    ("forget", TaskWord::Stop),
    ("stop doing", TaskWord::Stop),
    ("pause", TaskWord::Pause),
    ("hold on", TaskWord::Pause),
    ("hang on", TaskWord::Pause),
    ("wait", TaskWord::Pause),
    ("wait a second", TaskWord::Pause),
    ("wait a moment", TaskWord::Pause),
    ("wait a minute", TaskWord::Pause),
    ("one moment", TaskWord::Pause),
    ("one second", TaskWord::Pause),
    ("continue", TaskWord::Continue),
    ("carry on", TaskWord::Continue),
    ("go on", TaskWord::Continue),
    ("resume", TaskWord::Continue),
    ("keep going", TaskWord::Continue),
    ("go ahead", TaskWord::Continue),
    ("unpause", TaskWord::Continue),
    ("you can continue", TaskWord::Continue),
];

/// The longest utterance looked at, in words: anything longer is a request for the model.
const MAX_WORDS: usize = 6;

/// The task command a transcript is, if it is one.
pub fn task_word(transcript: &str) -> Option<TaskWord> {
    let lowered = transcript.to_lowercase();
    let words: Vec<&str> = lowered
        .split(|character: char| !(character.is_alphanumeric() || character == '\''))
        .map(|word| word.trim_matches('\''))
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() || words.len() > MAX_WORDS {
        return None;
    }
    let kept: Vec<&str> = words.into_iter().filter(|word| !EXTRA_WORDS.contains(word)).collect();
    let phrase = kept.join(" ");
    PHRASES.iter().find(|(known, _)| *known == phrase).map(|(_, word)| *word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_are_recognised_with_punctuation_and_polite_words() {
        for (said, word) in [
            ("Stop.", TaskWord::Stop),
            ("stop it", TaskWord::Stop),
            ("Stop, stop!", TaskWord::Stop),
            ("OK, cancel that.", TaskWord::Stop),
            ("Never mind.", TaskWord::Stop),
            ("Hey Sky, stop the task please.", TaskWord::Stop),
            ("Pause.", TaskWord::Pause),
            ("Hold on.", TaskWord::Pause),
            ("Wait a second.", TaskWord::Pause),
            ("Continue.", TaskWord::Continue),
            ("Carry on, please.", TaskWord::Continue),
            ("OK, go ahead.", TaskWord::Continue),
            ("Resume the task.", TaskWord::Continue),
        ] {
            assert_eq!(task_word(said), Some(word), "{said}");
        }
    }

    #[test]
    fn requests_that_merely_contain_a_command_are_left_to_the_model() {
        for said in [
            "Stop the music and open Spotify.",
            "Wait for the page to load.",
            "Continue to the next page.",
            "Don't stop.",
            "How is it going?",
            "Can you pause the video?",
            "Go on to the second result.",
            "",
            "Hmm.",
            "stop stop stop stop stop stop stop",
        ] {
            assert_eq!(task_word(said), None, "{said}");
        }
    }

    #[test]
    fn apostrophes_and_case_do_not_matter() {
        assert_eq!(task_word("NEVER MIND"), Some(TaskWord::Stop));
        assert_eq!(task_word("'stop'"), Some(TaskWord::Stop));
    }
}
