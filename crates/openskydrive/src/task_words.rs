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
const EXTRA_WORDS: &[&str] = &[
    // English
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
    // French / Spanish / German / Italian / Portuguese / Dutch polite fillers
    "s'il",
    "te",
    "vous",
    "plaît",
    "plait",
    "maintenant",
    "merci",
    "por",
    "favor",
    "ahora",
    "bitte",
    "jetzt",
    "per",
    "favore",
    "adesso",
    "alsjeblieft",
    "nu",
];

/// The commands, written with their extra words removed.
const PHRASES: &[(&str, TaskWord)] = &[
    // English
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
    // French
    ("arrête", TaskWord::Stop),
    ("arrete", TaskWord::Stop),
    ("arrêtez", TaskWord::Stop),
    ("arretez", TaskWord::Stop),
    ("stoppe", TaskWord::Stop),
    ("annule", TaskWord::Stop),
    ("annuler", TaskWord::Stop),
    ("laisse tomber", TaskWord::Stop),
    ("attends", TaskWord::Pause),
    ("attendez", TaskWord::Pause),
    ("attends un instant", TaskWord::Pause),
    ("attendez un instant", TaskWord::Pause),
    ("attends une seconde", TaskWord::Pause),
    ("un instant", TaskWord::Pause),
    ("une seconde", TaskWord::Pause),
    ("continuez", TaskWord::Continue),
    ("reprends", TaskWord::Continue),
    ("reprendre", TaskWord::Continue),
    ("vas y", TaskWord::Continue),
    // Spanish
    ("para", TaskWord::Stop),
    ("detén", TaskWord::Stop),
    ("deten", TaskWord::Stop),
    ("cancela", TaskWord::Stop),
    ("cancelar", TaskWord::Stop),
    ("déjalo", TaskWord::Stop),
    ("dejalo", TaskWord::Stop),
    ("pausa", TaskWord::Pause),
    ("espera", TaskWord::Pause),
    ("espera un momento", TaskWord::Pause),
    ("un momento", TaskWord::Pause),
    ("continúa", TaskWord::Continue),
    ("continua", TaskWord::Continue),
    ("sigue", TaskWord::Continue),
    ("reanuda", TaskWord::Continue),
    // German
    ("stopp", TaskWord::Stop),
    ("halt", TaskWord::Stop),
    ("hör auf", TaskWord::Stop),
    ("abbrechen", TaskWord::Stop),
    ("brich ab", TaskWord::Stop),
    ("pausieren", TaskWord::Pause),
    ("warte", TaskWord::Pause),
    ("warte einen moment", TaskWord::Pause),
    ("einen moment", TaskWord::Pause),
    ("weiter", TaskWord::Continue),
    ("weitermachen", TaskWord::Continue),
    ("fortsetzen", TaskWord::Continue),
    // Italian
    ("ferma", TaskWord::Stop),
    ("fermati", TaskWord::Stop),
    ("basta", TaskWord::Stop),
    ("annulla", TaskWord::Stop),
    ("aspetta", TaskWord::Pause),
    ("aspetta un attimo", TaskWord::Pause),
    ("un attimo", TaskWord::Pause),
    ("riprendi", TaskWord::Continue),
    ("vai avanti", TaskWord::Continue),
    // Portuguese
    ("pare", TaskWord::Stop),
    ("chega", TaskWord::Stop),
    ("um momento", TaskWord::Pause),
    ("retoma", TaskWord::Continue),
    // Dutch
    ("annuleer", TaskWord::Stop),
    ("genoeg", TaskWord::Stop),
    ("pauze", TaskWord::Pause),
    ("pauzeer", TaskWord::Pause),
    ("wacht", TaskWord::Pause),
    ("even wachten", TaskWord::Pause),
    ("ga door", TaskWord::Continue),
    ("hervat", TaskWord::Continue),
    // Japanese
    ("止めて", TaskWord::Stop),
    ("やめて", TaskWord::Stop),
    ("ストップ", TaskWord::Stop),
    ("キャンセル", TaskWord::Stop),
    ("中止", TaskWord::Stop),
    ("待って", TaskWord::Pause),
    ("ちょっと待って", TaskWord::Pause),
    ("一時停止", TaskWord::Pause),
    ("続けて", TaskWord::Continue),
    ("再開", TaskWord::Continue),
    // Korean
    ("멈춰", TaskWord::Stop),
    ("중지", TaskWord::Stop),
    ("취소", TaskWord::Stop),
    ("그만", TaskWord::Stop),
    ("잠깐", TaskWord::Pause),
    ("잠시만", TaskWord::Pause),
    ("일시정지", TaskWord::Pause),
    ("계속", TaskWord::Continue),
    ("계속해", TaskWord::Continue),
    ("재개", TaskWord::Continue),
    // Chinese
    ("停", TaskWord::Stop),
    ("停下", TaskWord::Stop),
    ("停止", TaskWord::Stop),
    ("取消", TaskWord::Stop),
    ("算了", TaskWord::Stop),
    ("暂停", TaskWord::Pause),
    ("等一下", TaskWord::Pause),
    ("等等", TaskWord::Pause),
    ("继续", TaskWord::Continue),
    ("恢复", TaskWord::Continue),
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

    #[test]
    fn multilingual_task_commands_are_recognised() {
        for (said, expected) in [
            ("Arrête, s'il te plaît.", TaskWord::Stop),
            ("Attends un instant.", TaskWord::Pause),
            ("Continuez maintenant.", TaskWord::Continue),
            ("Para, por favor.", TaskWord::Stop),
            ("Espera.", TaskWord::Pause),
            ("Continúa.", TaskWord::Continue),
            ("Abbrechen bitte!", TaskWord::Stop),
            ("Warte.", TaskWord::Pause),
            ("Weiter.", TaskWord::Continue),
            ("Ferma!", TaskWord::Stop),
            ("Aspetta.", TaskWord::Pause),
            ("Riprendi.", TaskWord::Continue),
            ("Pauzeer alsjeblieft.", TaskWord::Pause),
            ("Ga door.", TaskWord::Continue),
            ("止めて。", TaskWord::Stop),
            ("一時停止", TaskWord::Pause),
            ("続けて", TaskWord::Continue),
            ("멈춰!", TaskWord::Stop),
            ("잠시만", TaskWord::Pause),
            ("계속해", TaskWord::Continue),
            ("停止！", TaskWord::Stop),
            ("等一下", TaskWord::Pause),
            ("继续", TaskWord::Continue),
        ] {
            assert_eq!(task_word(said), Some(expected), "{said}");
        }
        // Longer multilingual requests still go to the model.
        assert_eq!(task_word("Arrête la musique et ouvre Safari"), None);
        assert_eq!(task_word("音楽を止めてSafariを開いて"), None);
    }
}
