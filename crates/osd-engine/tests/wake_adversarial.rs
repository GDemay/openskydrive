//! Adversarial tests for the wake-phrase matcher: false wakes, missed wakes, robustness and
//! phrase validation. Tests named `documents_*` pin down current behaviour a developer may
//! want to change; when it changes, flip the assertion.

use osd_engine::wake::{WakeMatch, WakePhrase, words};
use std::time::{Duration, Instant};

fn find(text: &str) -> Option<WakeMatch> {
    WakePhrase::standard().find(&words(text))
}

fn assert_valid_span(found: Option<WakeMatch>, word_count: usize, context: &str) {
    if let Some(span) = found {
        assert!(span.start < span.end && span.end <= word_count, "{context}: {span:?} of {word_count}");
    }
}

#[test]
fn sound_alike_sentences_do_not_wake() {
    let sentences: [&str; 101] = [
        "he",
        "hi",
        "hay",
        "high",
        "how",
        "who",
        "hoe",
        "hue",
        "ha",
        "ski",
        "skiing",
        "sky",
        "skies",
        "sock",
        "sake",
        "scar",
        "ska",
        "scan",
        "squad",
        "score",
        "school",
        "hi skier",
        "he scans",
        "hey scout",
        "hey skype",
        "hey scar",
        "he said sky",
        "who is sky",
        "how sky",
        "hi scar",
        "he scored",
        "high school",
        "hey school",
        "hey sock",
        "hey sake",
        "hey scan",
        "hey squad",
        "hey score",
        "hey skiing",
        "hey skis",
        "hey skier",
        "hey skit",
        "hey skate",
        "hey scooby",
        "hey skull",
        "hey scoop",
        "hey sequel",
        "hey sick",
        "hey sack",
        "hey suck",
        "hey soccer",
        "hey sucky",
        "who scored",
        "he is skiing",
        "how was school",
        "hi skip",
        "he scooped",
        "hue scan",
        "hoe sock",
        "oh he skis",
        "they ski",
        "she skis",
        "we ski",
        "he skis",
        "how i ski",
        "who skis",
        "he skies",
        "hawk sky",
        "hook ski",
        "hug ski",
        "hog sky",
        "hug scar",
        "huge sky",
        "hex ski",
        "heck scan",
        "hack sky",
        "hike ski",
        "hockey ski",
        "hi-score",
        "how can i ski",
        "how to ski",
        "who can scan",
        "he can scan",
        "the high sky",
        "hi skype",
        "hey skyscraper",
        "hey skylar",
        "hey skyline",
        "hey scary",
        "hey scarf",
        "hey skin",
        "hey skim",
        "hey skid",
        "hey scale",
        "hey scam",
        "hey scuba",
        "who sky",
        "high sky",
        "hey scot",
        "hey skiddoo",
        "I ski",
    ];
    assert!(sentences.len() >= 60);
    for sentence in sentences {
        assert_eq!(find(sentence), None, "{sentence:?}");
    }
}

#[test]
fn two_sound_alike_words_together_do_not_wake() {
    // Each is heard as "ha" + "ska", but neither word is the one in the name. Only one word
    // of the phrase may be a sound-alike.
    for sentence in
        ["did he ski", "he ski", "hoe ski", "hue ski", "ha ski", "a ha ska", "ha ska", "ha ha ska music"]
    {
        assert_eq!(find(sentence), None, "{sentence:?}");
    }
}

#[test]
fn documents_false_wakes_with_one_sound_alike() {
    // One word as spelled and the other a sound-alike: these wake. They are the price of
    // accepting "hi sky" and "hey ski"; listed so the choice stays visible.
    for sentence in ["hey ska band", "a hue sky", "a hi sky", "hey sci fi", "hey ski-doo"] {
        assert!(find(sentence).is_some(), "{sentence:?}");
    }
}

#[test]
fn single_words_that_sound_like_the_whole_name_do_not_wake() {
    for word in ["husky", "husks", "huskies", "hasky", "haskel", "hesky", "hawsky", "hasks"] {
        assert_eq!(find(word), None, "{word:?}");
    }
    assert_eq!(find("a husky"), None);
    assert_eq!(find("siberian husky"), None);
}

#[test]
fn plausible_recogniser_outputs_wake() {
    for heard in [
        "hey, sky.",
        "Hey Skye",
        "hey sky,",
        "hey sky's",
        "hey sky\u{2019}s turn",
        "hey skydrive's",
        "hey skydrives",
        "hey sky-drive",
        "hey sky-dive",
        "hey skyy drive",
        "hey sky drives",
        "hey skyyy",
        "heyyy skyyy",
        "HEY SKY",
        "hey!sky",
        "hey_sky",
        "hey sky 5",
        "5 hey sky",
        "hey sky \u{1F600}",
        "\u{1F600} hey sky \u{1F600}",
        "\u{4F60}\u{597D} hey sky",
        "hey sky \u{4F60}\u{597D}",
        "hey\u{2019}sky",
        "hey\u{200b}sky",
        "uh hey sky",
        "okay hey sky",
        "hey skydiver",
        "hey s ky",
        "hey skai",
        "hei sky",
        "hey skyedrive",
        "hey scydrive",
        "hey skidrive",
        "hey ski drive",
        "hay skydive",
        "hi sky drive",
    ] {
        assert!(find(heard).is_some(), "{heard:?}");
    }
}

#[test]
fn documents_plausible_outputs_that_do_not_wake() {
    for heard in [
        "ay sky",   // vowel-only first word has no "h"
        "hey sk y", // split in the wrong place
        "hey s k y",
        "heys ky",
        "hey skies", // plural, deliberately refused by the developer's tests
        "heyskye",   // written as one word and misspelled: one word is matched only as spelled
        "hey skydivers",
        "hello sky",
        "he\u{301}y sky", // decomposed accent splits the word: "he", "y"
        "\u{FF28}\u{FF25}\u{FF39} \u{FF33}\u{FF2B}\u{FF39}", // full-width letters
    ] {
        assert_eq!(find(heard), None, "{heard:?}");
    }
}

#[test]
fn find_never_panics_and_spans_are_valid_on_odd_input() {
    let phrase = WakePhrase::standard();
    let empty: [&str; 0] = [];
    assert_eq!(phrase.find(&empty), None);
    assert_eq!(phrase.find(&["hey"]), None);
    assert_eq!(phrase.find(&["sky"]), None);
    assert_eq!(phrase.find(&["husk"]), None);
    for text in [
        "\u{130}stanbul hey sky",
        "heyß sky",
        "straße sky",
        "he\u{301}y sky",
        "hey ski\u{301}",
        "\u{1F600}\u{1F600}",
        "12345 67890",
        "ǆ ǅ Ǆ",
        "ﬁ ﬂ ﬃ",
    ] {
        let heard = words(text);
        assert_valid_span(phrase.find(&heard), heard.len(), text);
    }
    let raw: [&str; 6] = ["", "'", "hey,", "", "SKY!", "\u{0}"];
    assert_valid_span(phrase.find(&raw), raw.len(), "raw tokens");
}

#[test]
fn spans_stay_valid_for_pseudo_random_word_streams() {
    let vocabulary: [&str; 16] = [
        "hey", "sky", "sk", "y", "drive", "dive", "hi", "ski", "heysky", "skydrive", "\u{df}", "e\u{301}",
        "", "a", "dr", "ive",
    ];
    let phrases = [
        WakePhrase::standard(),
        WakePhrase::new("hey skydrive", &[]).expect("valid"),
        WakePhrase::new("ok hey sky now", &["drive"]).expect("valid"),
    ];
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    for _ in 0..3000 {
        let mut heard: Vec<&str> = Vec::new();
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        for _ in 0..(state >> 60) as usize {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            heard.push(vocabulary[(state >> 59) as usize % vocabulary.len()]);
        }
        for phrase in &phrases {
            assert_valid_span(phrase.find(&heard), heard.len(), &format!("{heard:?}"));
        }
    }
}

#[test]
fn ten_thousand_words_are_searched_quickly() {
    let phrase = WakePhrase::standard();
    let filler: Vec<String> = (0..10_000).map(|index| format!("word{index}")).collect();
    let mut heys: Vec<String> = vec!["hey".to_owned(); 10_000];
    let started = Instant::now();
    assert_eq!(phrase.find(&filler), None);
    assert_eq!(phrase.find(&heys), None);
    heys.push("sky".to_owned());
    assert_eq!(phrase.find(&heys), Some(WakeMatch { start: 9_999, end: 10_001 }));
    assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
}

#[test]
fn very_long_words_are_searched_quickly() {
    let phrase = WakePhrase::standard();
    let started = Instant::now();
    assert_eq!(phrase.find(&["a".repeat(1_000_000)]), None);
    assert_eq!(phrase.find(&["x".repeat(1_000_000), "sky".to_owned()]), None);
    let found = phrase.find(&["hey".repeat(100_000), "sky".to_owned()]);
    assert_valid_span(found, 2, "long hey");
    assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
}

#[test]
fn an_empty_token_does_not_glue_its_neighbours_together() {
    let phrase = WakePhrase::standard();
    assert_eq!(phrase.find(&["hey", "", "sky"]), None);
    assert_eq!(phrase.find(&["Hey,", "Sky!"]), Some(WakeMatch { start: 0, end: 2 }));
}

#[test]
fn repeated_and_trailing_tails_are_taken_once() {
    assert_eq!(find("hey sky drive drive"), Some(WakeMatch { start: 0, end: 3 }));
    assert_eq!(find("hey skydrive drive"), Some(WakeMatch { start: 0, end: 3 }));
    assert_eq!(find("hey sky dive dive"), Some(WakeMatch { start: 0, end: 3 }));
    assert_eq!(find("hey skydrive"), Some(WakeMatch { start: 0, end: 2 }));
}

#[test]
fn phrase_construction_edge_cases() {
    assert!(WakePhrase::new("one two three four", &[]).is_some(), "four words are allowed");
    assert_eq!(WakePhrase::new("one two three four five", &[]), None, "five words are not");
    assert_eq!(WakePhrase::new("ab cd e fg h", &[]), None);
    assert_eq!(WakePhrase::new("!!!!!", &[]), None);
    assert_eq!(WakePhrase::new("... ,,, ---", &[]), None);
    assert_eq!(WakePhrase::new("   ", &[]), None);
    assert_eq!(
        WakePhrase::new("\u{130}\u{130}\u{130}\u{130}\u{130}", &[]),
        None,
        "dotted I splits into marks"
    );
    assert!(WakePhrase::new("12345", &[]).is_some());
    assert_eq!(WakePhrase::new("1 2 3", &[]), None);
    assert_eq!(WakePhrase::new("12 34", &["56"]), None, "four digits are too few");
}

#[test]
fn digit_phrases_match_digit_words() {
    let phrase = WakePhrase::new("12345", &[]).expect("valid");
    assert_eq!(phrase.find(&words("say 12345 now")), Some(WakeMatch { start: 1, end: 2 }));
    assert_eq!(phrase.find(&words("1 2 3 4 5")), None);
    assert_eq!(phrase.find(&words("12 345")), Some(WakeMatch { start: 0, end: 2 }));
    assert_eq!(phrase.find(&words("54321")), None);
}

#[test]
fn tails_equal_to_the_phrase_or_with_several_words_or_empty() {
    let same = WakePhrase::new("hey sky", &["hey sky"]).expect("valid");
    assert_eq!(same.find(&words("hey sky hey sky go")), Some(WakeMatch { start: 0, end: 3 }));
    assert_eq!(same.find(&words("hey sky")), Some(WakeMatch { start: 0, end: 2 }));

    // Only one tail word is skipped, whichever of the flattened words it is.
    let several = WakePhrase::new("hey sky", &["sky drive now"]).expect("valid");
    assert_eq!(several.find(&words("hey sky drive open")), Some(WakeMatch { start: 0, end: 3 }));
    assert_eq!(several.find(&words("hey sky now open")), Some(WakeMatch { start: 0, end: 3 }));
    assert_eq!(several.find(&words("hey sky drive now")), Some(WakeMatch { start: 0, end: 3 }));

    for tails in [&[""][..], &["!!"][..], &[][..]] {
        let none = WakePhrase::new("hey sky", tails).expect("valid");
        assert_eq!(none.find(&words("hey sky drive")), Some(WakeMatch { start: 0, end: 2 }), "{tails:?}");
        assert_eq!(
            none.find(&words("hey skydrive")),
            None,
            "{tails:?}: without tails one word is not the name"
        );
    }
}

#[test]
fn phrases_whose_sound_collapses_to_one_letter_are_refused() {
    assert_eq!(WakePhrase::new("aaaaa", &[]), None);
    assert_eq!(WakePhrase::new("hhhhh", &[]), None);
    assert_eq!(WakePhrase::new("\u{df}\u{df}\u{df}\u{df}\u{df}", &[]), None);
}
