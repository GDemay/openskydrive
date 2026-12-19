//! Finds the wake phrase ("hey sky") in words heard by a speech recogniser.
//!
//! A recogniser rarely writes a name the way it is spelled: "hey sky" comes back as "hi sky",
//! "hay skye" or "heysky", and "hey skydrive" as "hey sky dive". The match is therefore made
//! on how words sound, not on their letters, and allows words to be joined or split. It is
//! deliberately strict about the first sound of each word, so that everyday phrases such as
//! "the sky" or "a sky" do not wake the assistant.
//!
//! Pure: no audio and no recogniser here.

/// Fewest letters a wake phrase may have. Anything shorter would match all the time.
const MIN_PHRASE_LETTERS: usize = 5;
/// Most words a wake phrase may have.
const MAX_PHRASE_WORDS: usize = 4;
/// From this length on, a sound key may differ in one place and still count as the same word.
const LENIENT_KEY_LENGTH: usize = 5;
/// Fewest sounds a phrase must have in all.
const MIN_PHRASE_SOUNDS: usize = 4;
/// Fewest sounds each word of a phrase must have. A word that is one sound ("a", "oh")
/// matches far too much.
const MIN_WORD_SOUNDS: usize = 2;
/// How many words of the phrase may be heard as a different word that sounds the same
/// ("hi" for "hey"). With more, "did he ski" would be "hey sky".
const SOUND_ALIKES_ALLOWED: usize = 1;

/// Where the wake phrase was found among the words given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeMatch {
    /// Index of the first word of the phrase.
    pub start: usize,
    /// Index just past its last word, tail included.
    pub end: usize,
}

/// A wake phrase, prepared for matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakePhrase {
    /// The words of the phrase as written, doubled letters apart.
    spelled: Vec<String>,
    /// The sound of each word of the phrase.
    keys: Vec<String>,
    /// Sounds of words that may follow the phrase and belong to the name, not the request:
    /// with "hey sky" and the tail "drive", "hey skydrive, open Safari" asks to open Safari.
    tails: Vec<String>,
}

impl WakePhrase {
    /// Prepares `phrase` with the optional `tails`. `None` when the phrase is too short or
    /// too long to be a usable name.
    pub fn new(phrase: &str, tails: &[&str]) -> Option<Self> {
        let words = words(phrase);
        let letters: usize = words.iter().map(|word| word.chars().count()).sum();
        if words.is_empty() || words.len() > MAX_PHRASE_WORDS || letters < MIN_PHRASE_LETTERS {
            return None;
        }
        let keys: Vec<String> = words.iter().map(|word| sound_key(word)).collect();
        let sounds: usize = keys.iter().map(|key| key.chars().count()).sum();
        let is_distinct = keys.iter().all(|key| key.is_ascii() && key.len() >= MIN_WORD_SOUNDS);
        if !is_distinct || sounds < MIN_PHRASE_SOUNDS {
            return None;
        }
        let spelled = words.iter().map(|word| spelling(word)).collect();
        let tails = tails.iter().flat_map(|tail| self::words(tail)).map(|tail| sound_key(&tail)).collect();
        Some(Self { spelled, keys, tails })
    }

    /// The phrase the assistant answers to unless told otherwise: "hey sky", which "hey
    /// skydrive" and the commonly heard "hey sky dive" also satisfy.
    pub fn standard() -> Self {
        Self {
            spelled: vec!["hey".to_owned(), "sky".to_owned()],
            keys: vec!["ha".to_owned(), "ska".to_owned()],
            tails: vec![sound_key("drive"), sound_key("dive")],
        }
    }

    /// Finds the first place in `heard` where the phrase is said. `heard` are words as
    /// [`words`] returns them.
    pub fn find<S: AsRef<str>>(&self, heard: &[S]) -> Option<WakeMatch> {
        let heard: Vec<Heard> = heard.iter().map(|word| Heard::new(word.as_ref())).collect();
        (0..heard.len()).find_map(|start| {
            let end = self.match_at(&heard, start)?;
            Some(WakeMatch { start, end: self.after_tail(&heard, end) })
        })
    }

    /// Matches the whole phrase from `start`; returns the index after it.
    fn match_at(&self, heard: &[Heard], start: usize) -> Option<usize> {
        let mut at = start;
        let mut phrase = 0;
        let mut sound_alikes = 0;
        while phrase < self.keys.len() {
            let step = self.step(heard, at, phrase)?;
            at += step.heard;
            phrase += step.phrase;
            sound_alikes += usize::from(!step.is_as_spelled);
            if sound_alikes > SOUND_ALIKES_ALLOWED {
                return None;
            }
        }
        Some(at)
    }

    /// One step of the match: how many heard words stand for how many phrase words.
    fn step(&self, heard: &[Heard], at: usize, phrase: usize) -> Option<Step> {
        let word = heard.get(at).filter(|word| !word.key.is_empty())?;
        let wanted = &self.keys[phrase];
        let spelled = &self.spelled[phrase];
        // Two phrase words written as one ("heysky"). Only as spelled: by sound alone the
        // pair is an ordinary word far too often ("husky").
        if self.spelled.get(phrase + 1).is_some_and(|next| {
            let tail = match (spelled.chars().last(), next.chars().next()) {
                (Some(a), Some(b)) if a == b => &next[b.len_utf8()..],
                _ => next.as_str(),
            };
            word.spelled.strip_prefix(spelled.as_str()) == Some(tail)
        }) {
            return Some(Step { heard: 1, phrase: 2, is_as_spelled: true });
        }
        // The last word with its tail ("skydrive").
        let is_last = phrase + 1 == self.keys.len();
        if is_last && self.tails.iter().any(|tail| sounds_like(&word.key, &join(wanted, tail))) {
            let is_as_spelled = word.spelled.starts_with(spelled.as_str());
            return Some(Step { heard: 1, phrase: 1, is_as_spelled });
        }
        if sounds_like(&word.key, wanted) {
            return Some(Step { heard: 1, phrase: 1, is_as_spelled: word.spelled == *spelled });
        }
        // One phrase word heard as two ("sky drive" for "skydrive").
        let following = heard.get(at + 1).filter(|word| !word.key.is_empty())?;
        sounds_like(&join(&word.key, &following.key), wanted).then(|| Step {
            heard: 2,
            phrase: 1,
            is_as_spelled: spelling(&format!("{}{}", word.spelled, following.spelled)) == *spelled,
        })
    }

    /// Skips one tail word after the phrase, if one follows.
    fn after_tail(&self, heard: &[Heard], end: usize) -> usize {
        let is_tail = heard.get(end).is_some_and(|word| self.tails.contains(&word.key));
        end + usize::from(is_tail)
    }
}

/// A word as heard: its spelling with doubled letters folded, and its sound.
struct Heard {
    spelled: String,
    key: String,
}

impl Heard {
    fn new(word: &str) -> Self {
        Self { spelled: spelling(word), key: sound_key(word) }
    }
}

/// How much of what was heard, and of the phrase, one step of the match takes up.
struct Step {
    heard: usize,
    phrase: usize,
    /// False when a word was matched by its sound although it is written differently.
    is_as_spelled: bool,
}

/// Splits text into lower-case words without punctuation, as the matcher expects them.
/// A possessive ending is dropped ("sky's" becomes "sky") and so are other apostrophes
/// ("don't" becomes "dont"); everything else that is not a letter or a digit separates words.
pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('\u{2019}', "'")
        .split(|character: char| !(character.is_alphanumeric() || character == '\''))
        .map(|word| word.strip_suffix("'s").unwrap_or(word).replace('\'', ""))
        .filter(|word| !word.is_empty())
        .collect()
}

/// A word in lower case with doubled letters written once, so "heyy" is "hey".
fn spelling(word: &str) -> String {
    let mut spelled = String::new();
    for letter in word.to_lowercase().chars().filter(|letter| letter.is_alphanumeric()) {
        if !spelled.ends_with(letter) {
            spelled.push(letter);
        }
    }
    spelled
}

/// Two sound keys joined as if spoken as one word.
fn join(first: &str, second: &str) -> String {
    let mut joined = first.to_owned();
    // The same sound at the seam is heard once: "ska" + "a..." keeps a single vowel.
    let second = match (first.chars().last(), second.chars().next()) {
        (Some(last), Some(next)) if last == next => &second[next.len_utf8()..],
        _ => second,
    };
    joined.push_str(second);
    joined
}

/// True when two sound keys are the same word to the ear. Short keys must be equal; longer
/// ones may differ in one place, but never in their first sound.
fn sounds_like(heard: &str, wanted: &str) -> bool {
    if heard == wanted {
        return true;
    }
    let is_long = heard.chars().count().min(wanted.chars().count()) >= LENIENT_KEY_LENGTH;
    is_long && heard.chars().next() == wanted.chars().next() && differs_in_one_place(heard, wanted)
}

/// True when one sound added, dropped or exchanged turns `a` into `b`.
fn differs_in_one_place(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    if long.len() - short.len() > 1 {
        return false;
    }
    let same_start = short.iter().zip(long.iter()).take_while(|(x, y)| x == y).count();
    let rest_short = &short[same_start..];
    let rest_long = &long[same_start..];
    if short.len() == long.len() {
        rest_short.get(1..) == rest_long.get(1..)
    } else {
        rest_short == &rest_long[1..]
    }
}

/// A rough key for how a word sounds: consonants as they are heard, every run of vowels as
/// one `a`. "sky", "skye", "ski" and "sci" all give `ska`; "hey", "hi" and "hay" give `ha`.
fn sound_key(word: &str) -> String {
    let letters: Vec<char> = word.to_lowercase().chars().filter(|letter| letter.is_alphanumeric()).collect();
    let mut key = String::new();
    let mut index = 0;
    while index < letters.len() {
        let letter = letters[index];
        let next = letters.get(index + 1).copied();
        let sound = match (letter, next) {
            ('p', Some('h')) => {
                index += 1;
                Some('f')
            }
            ('c', Some('k')) => {
                index += 1;
                Some('k')
            }
            ('c' | 'q', _) => Some('k'),
            ('z', _) => Some('s'),
            // Silent after the first letter: "what", "thy", "oh".
            ('h', _) if index > 0 => None,
            // A vowel, except where a word begins with it as a consonant ("yes").
            ('y', _) if index > 0 => Some('a'),
            ('a' | 'e' | 'i' | 'o' | 'u', _) => Some('a'),
            _ => Some(letter),
        };
        if let Some(sound) = sound {
            // Doubled sounds and runs of vowels are heard once.
            if !key.ends_with(sound) {
                key.push(sound);
            }
        }
        index += 1;
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str) -> Option<WakeMatch> {
        WakePhrase::standard().find(&words(text))
    }

    #[test]
    fn the_standard_phrase_is_hey_sky_with_its_tails() {
        assert_eq!(WakePhrase::new("Hey Sky", &["drive", "dive"]), Some(WakePhrase::standard()));
    }

    #[test]
    fn the_phrase_is_found_as_spelled() {
        assert_eq!(find("hey sky"), Some(WakeMatch { start: 0, end: 2 }));
        assert_eq!(find("Hey, Sky! open Safari"), Some(WakeMatch { start: 0, end: 2 }));
        assert_eq!(find("so I was thinking hey sky what is this"), Some(WakeMatch { start: 4, end: 6 }));
    }

    #[test]
    fn the_ways_a_recogniser_mishears_it_still_wake() {
        for heard in [
            "hi sky",
            "hay sky",
            "hey skye",
            "hey ski",
            "he sky",
            "hey sci",
            "hey sky's",
            "heysky",
            "hey-sky",
            "HEY SKY.",
            "hey, skyy",
            "hey scy",
            "heyy sky",
        ] {
            assert!(find(heard).is_some(), "{heard}");
        }
    }

    #[test]
    fn the_long_name_wakes_and_is_taken_whole() {
        assert_eq!(find("hey skydrive open safari"), Some(WakeMatch { start: 0, end: 2 }));
        assert_eq!(find("hey sky drive open safari"), Some(WakeMatch { start: 0, end: 3 }));
        assert_eq!(find("hey sky dive open safari"), Some(WakeMatch { start: 0, end: 3 }));
        assert_eq!(find("hey skydive open safari"), Some(WakeMatch { start: 0, end: 2 }));
        assert_eq!(find("hi skydrive"), Some(WakeMatch { start: 0, end: 2 }));
    }

    #[test]
    fn a_word_after_the_name_that_is_not_a_tail_belongs_to_the_request() {
        assert_eq!(find("hey sky driver update"), Some(WakeMatch { start: 0, end: 2 }));
        assert_eq!(find("hey sky open drive"), Some(WakeMatch { start: 0, end: 2 }));
    }

    #[test]
    fn everyday_phrases_do_not_wake() {
        for heard in [
            "",
            "hey",
            "sky",
            "the sky",
            "a sky",
            "the sky is blue today",
            "what a sky",
            "blue sky",
            "hey guy",
            "hey siri",
            "hey sam",
            "hey google",
            "hey skies",
            "hey skip that",
            "hey scott",
            "say sky",
            "they sky",
            "okay sky",
            "sky hey",
            "hey the sky",
            "skydrive",
            "sky drive",
            "open one drive",
            "high score",
            "hate sky",
        ] {
            assert_eq!(find(heard), None, "{heard:?}");
        }
    }

    #[test]
    fn two_sound_alikes_in_a_row_are_other_words_not_the_name() {
        for heard in ["did he ski", "hi ski", "ha ska", "hoe ski", "hay skye", "he sci"] {
            assert_eq!(find(heard), None, "{heard}");
        }
    }

    #[test]
    fn a_single_word_that_only_sounds_like_the_whole_name_does_not_wake() {
        for heard in ["husky", "a husky", "siberian huskies", "hasky", "haskel", "husks"] {
            assert_eq!(find(heard), None, "{heard}");
        }
    }

    #[test]
    fn empty_words_never_match_or_glue_their_neighbours() {
        assert_eq!(WakePhrase::standard().find(&["hey", "", "sky"]), None);
        assert_eq!(WakePhrase::standard().find(&["", "hey", "sky"]), Some(WakeMatch { start: 1, end: 3 }));
    }

    #[test]
    fn the_first_of_two_wakes_is_reported() {
        assert_eq!(find("hey sky stop hey sky go"), Some(WakeMatch { start: 0, end: 2 }));
    }

    #[test]
    fn another_name_can_be_chosen() {
        let phrase = WakePhrase::new("Wingman", &[]).expect("long enough");
        assert_eq!(phrase.find(&words("ok wingman, close this")), Some(WakeMatch { start: 1, end: 2 }));
        assert_eq!(phrase.find(&words("wing man close this")), Some(WakeMatch { start: 0, end: 2 }));
        assert_eq!(phrase.find(&words("wingmen close this")), Some(WakeMatch { start: 0, end: 1 }));
        assert_eq!(phrase.find(&words("the wing of a man")), None);
        assert_eq!(phrase.find(&words("winger")), None);

        let phrase = WakePhrase::new("hey skydrive", &[]).expect("long enough");
        assert_eq!(phrase.find(&words("hey sky drive open it")), Some(WakeMatch { start: 0, end: 3 }));
        assert_eq!(phrase.find(&words("hey skydive open it")), Some(WakeMatch { start: 0, end: 2 }));
        assert_eq!(phrase.find(&words("hey sky open it")), None, "the short form is not this phrase");
    }

    #[test]
    fn a_name_written_as_one_word_is_found_even_where_its_words_share_a_letter() {
        let phrase = WakePhrase::new("hey you", &[]).expect("long enough");
        assert_eq!(phrase.find(&words("heyyou stop")), Some(WakeMatch { start: 0, end: 1 }));
        let phrase = WakePhrase::new("bookkeeper", &[]).expect("long enough");
        assert_eq!(phrase.find(&words("book keeper stop")), Some(WakeMatch { start: 0, end: 2 }));
    }

    #[test]
    fn compound_wake_matches_with_and_without_shared_seam_letter() {
        let phrase = WakePhrase::new("hey you", &[]).expect("long enough");
        assert_eq!(phrase.find(&words("heyyou")), Some(WakeMatch { start: 0, end: 1 }));
        assert_eq!(find("heysky"), Some(WakeMatch { start: 0, end: 1 }));
    }

    #[test]
    fn names_too_short_or_too_long_are_refused() {
        assert_eq!(WakePhrase::new("", &[]), None);
        assert_eq!(WakePhrase::new("sky", &[]), None);
        assert_eq!(WakePhrase::new("... !", &[]), None);
        assert_eq!(WakePhrase::new("one two three four five", &[]), None);
        assert!(WakePhrase::new("hey you", &[]).is_some(), "six letters are enough");
        assert!(WakePhrase::new("a bc", &[]).is_none(), "three letters are not");
        assert!(WakePhrase::new("aaaaa", &[]).is_none(), "one sound, however long");
        assert!(WakePhrase::new("oh sky", &[]).is_none(), "a word of one sound matches too much");
        assert!(WakePhrase::new("\u{df}\u{df}\u{df}\u{df}\u{df}", &[]).is_none());
    }

    #[test]
    fn words_are_split_on_everything_but_letters_and_digits() {
        assert_eq!(words("Hey, Sky — what's  up?\n"), ["hey", "sky", "what", "up"]);
        assert_eq!(words("don\u{2019}t stop sky\u{2019}s 'quoted'"), ["dont", "stop", "sky", "quoted"]);
        assert_eq!(words("  "), Vec::<String>::new());
        assert_eq!(words("Caf\u{e9} 24"), ["caf\u{e9}", "24"]);
    }

    #[test]
    fn sound_keys_fold_spellings_of_one_sound() {
        for word in ["sky", "skye", "ski", "sci", "scy", "skyy"] {
            assert_eq!(sound_key(word), "ska", "{word}");
        }
        for word in ["hey", "hi", "hay", "he", "heyy"] {
            assert_eq!(sound_key(word), "ha", "{word}");
        }
        assert_eq!(sound_key("phone"), "fana");
        assert_eq!(sound_key("quick"), "kak");
        assert_eq!(sound_key("yes"), "yas");
        assert_eq!(sound_key("the"), "ta");
        assert_eq!(sound_key(""), "");
    }
}
