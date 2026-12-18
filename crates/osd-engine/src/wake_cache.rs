//! Keeps the last words heard while the assistant sleeps, and hands over the sentence around
//! its name when it is called.
//!
//! People do not always say the name first: "open the mail, hey sky" and "hey sky, open the
//! mail" are the same request. So the words of the last seconds are kept, and on a wake the
//! ones said before the name (back to the last pause) and after it are returned together.
//!
//! Pure: times are given by the caller, measured from any fixed start.

use crate::wake::{WakePhrase, words};
use std::collections::VecDeque;
use std::time::Duration;

/// Most words kept, whatever the time span: a guard against a recogniser that runs away.
const MAX_WORDS: usize = 600;

/// One word as the recogniser wrote it, and when it was said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimedWord {
    /// The word, with its capitals and punctuation.
    pub text: String,
    /// When it was said.
    pub at: Duration,
}

impl TimedWord {
    /// A word said at `at`.
    pub fn new(text: &str, at: Duration) -> Self {
        Self { text: text.to_owned(), at }
    }
}

/// What was said around the name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wake {
    /// The words before the name, back to the last pause. Empty when the name came first.
    pub before: String,
    /// The words after the name so far. More may follow while the person keeps talking.
    pub after: String,
    /// When the name was said.
    pub at: Duration,
}

impl Wake {
    /// Both parts as one request, in the order they were said.
    pub fn request(&self) -> String {
        [self.before.as_str(), self.after.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The words of the last seconds.
///
/// A recogniser revises what it has heard as more audio arrives. Words it may still change
/// are *pending* and are replaced as a whole on every revision; once it calls an utterance
/// final they are *settled*.
///
/// Which names have been answered is remembered by counting, not by time: a revision may
/// move every word's time, or give them all the same time, and must not wake again.
#[derive(Debug, Clone)]
pub struct TranscriptCache {
    keep: Duration,
    pause: Duration,
    settled: VecDeque<TimedWord>,
    pending: Vec<TimedWord>,
    /// Settled words before this index belong to requests already answered.
    answered_words: usize,
    /// How many names after those words have been answered. They may still be pending, so
    /// they are found again on each look instead of being pinned to a place.
    answered_names: usize,
    /// True once any name has been answered since the last clear.
    has_woken: bool,
}

/// Where a name lies among the written words: first word, last word.
type NameSpan = (usize, usize);

impl TranscriptCache {
    /// A cache that keeps words for `keep` and takes a silence longer than `pause` as the
    /// boundary between two sentences.
    pub fn new(keep: Duration, pause: Duration) -> Self {
        Self {
            keep,
            pause,
            settled: VecDeque::new(),
            pending: Vec::new(),
            answered_words: 0,
            answered_names: 0,
            has_woken: false,
        }
    }

    /// Replaces the words the recogniser may still revise. Tokens without any text are
    /// dropped.
    pub fn set_pending(&mut self, words: Vec<TimedWord>) {
        self.pending = words;
        self.pending.retain(|word| !word.text.trim().is_empty());
        // The newest words are the ones that matter: an utterance that never ends loses its
        // beginning, not its end.
        let excess = self.pending.len().saturating_sub(MAX_WORDS);
        self.pending.drain(..excess);
    }

    /// Marks the pending words as final.
    pub fn settle(&mut self, phrase: &WakePhrase) {
        self.settled.extend(self.pending.drain(..));
        // Settled words no longer change, so the answered names can be pinned to a place.
        if let Some((_, last)) = self.names(phrase).into_iter().take(self.answered_names).next_back() {
            self.answered_words = last + 1;
        }
        self.answered_names = 0;
        self.drop_front(self.settled.len().saturating_sub(MAX_WORDS));
    }

    /// Forgets settled words said more than the keeping time before `now`.
    pub fn forget_old(&mut self, now: Duration) {
        let oldest = now.saturating_sub(self.keep);
        let old = self.settled.iter().take_while(|word| word.at < oldest).count();
        // Only words of answered requests, or everything settled when nothing is pending:
        // an unanswered sentence the person is still saying is never cut in two.
        let old = if self.pending.is_empty() { old } else { old.min(self.answered_words) };
        self.drop_front(old);
    }

    fn drop_front(&mut self, count: usize) {
        self.settled.drain(..count.min(self.settled.len()));
        self.answered_words = self.answered_words.saturating_sub(count);
    }

    /// Forgets everything, for example when the assistant goes back to sleep after a
    /// conversation: words from it must not be sent again.
    pub fn clear(&mut self) {
        self.settled.clear();
        self.pending.clear();
        self.answered_words = 0;
        self.answered_names = 0;
        self.has_woken = false;
    }

    /// True when nothing is kept.
    pub fn is_empty(&self) -> bool {
        self.settled.is_empty() && self.pending.is_empty()
    }

    fn heard(&self) -> Vec<&TimedWord> {
        self.settled.iter().chain(&self.pending).collect()
    }

    /// Every name among the words not pinned as answered, in the order said.
    fn names(&self, phrase: &WakePhrase) -> Vec<NameSpan> {
        let heard = self.heard();
        // One written word can hold several spoken ones ("sky-drive") or none ("..."), so the
        // matcher's words are mapped back to the written ones.
        let mut spoken = Vec::new();
        let mut written = Vec::new();
        for (index, word) in heard.iter().enumerate().skip(self.answered_words) {
            for part in words(&word.text) {
                spoken.push(part);
                written.push(index);
            }
        }
        let mut names = Vec::new();
        let mut from = 0;
        while let Some(found) = phrase.find(&spoken[from..]) {
            let (start, end) = (from + found.start, from + found.end);
            names.push((written[start], written[end - 1]));
            from = end;
        }
        names
    }

    /// Looks for a name not yet answered. When there is one, returns what was said around it
    /// (the words before it only for the first wake since the last [`Self::clear`]) and
    /// remembers it as answered, so the same words wake only once however often the
    /// recogniser revises them.
    pub fn take_wake(&mut self, phrase: &WakePhrase) -> Option<Wake> {
        let names = self.names(phrase);
        // A revision can take an answered name away again; the count follows what is there.
        self.answered_names = self.answered_names.min(names.len());
        let (first, last) = *names.get(self.answered_names)?;
        let heard = self.heard();
        // After an earlier wake, the words before this name were already given out as that
        // wake's request (see `since_wake`); handing them over again would repeat it.
        let sentence_start = if self.has_woken {
            first
        } else {
            (1..=first)
                .rev()
                // Time going backwards means the recogniser started again: also a boundary.
                .find(|&index| heard[index].at.abs_diff(heard[index - 1].at) > self.pause)
                .unwrap_or(0)
        };
        let wake = Wake {
            before: join(&heard[sentence_start..first]),
            after: join(&heard[last + 1..]),
            at: heard[first].at,
        };
        self.answered_names += 1;
        self.has_woken = true;
        Some(wake)
    }

    /// The words said after the last answered name, as they stand now. Called again as the
    /// person goes on talking, it gives the request so far. Empty before the first wake.
    pub fn since_wake(&self, phrase: &WakePhrase) -> String {
        if !self.has_woken {
            return String::new();
        }
        let from = match self.names(phrase).into_iter().take(self.answered_names).next_back() {
            Some((_, last)) => last + 1,
            None => self.answered_words,
        };
        let heard = self.heard();
        join(heard.get(from..).unwrap_or_default())
    }

    /// Every word currently kept, settled and pending, in the order said.
    pub(crate) fn text(&self) -> String {
        join(&self.heard())
    }
}

fn join(words: &[&TimedWord]) -> String {
    words.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    /// Words 300 ms apart from `start`; a `|` stands for a pause of two seconds.
    fn said(text: &str, start: u64) -> Vec<TimedWord> {
        let mut at = start;
        let mut words = Vec::new();
        for word in text.split_whitespace() {
            if word == "|" {
                at += 2000;
                continue;
            }
            words.push(TimedWord::new(word, ms(at)));
            at += 300;
        }
        words
    }

    fn cache() -> TranscriptCache {
        TranscriptCache::new(Duration::from_secs(30), ms(1200))
    }

    fn standard() -> WakePhrase {
        WakePhrase::standard()
    }

    #[test]
    fn the_request_after_the_name_is_returned() {
        let mut cache = cache();
        cache.set_pending(said("Hey Sky, open the mail", 0));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.before, "");
        assert_eq!(wake.after, "open the mail");
        assert_eq!(wake.at, ms(0));
        assert_eq!(wake.request(), "open the mail");
    }

    #[test]
    fn words_said_before_the_name_are_part_of_the_request() {
        let mut cache = cache();
        cache.set_pending(said("Open the mail, hey sky", 0));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.before, "Open the mail,");
        assert_eq!(wake.after, "");
        assert_eq!(wake.request(), "Open the mail,");
    }

    #[test]
    fn words_on_both_sides_are_joined_in_the_order_said() {
        let mut cache = cache();
        cache.set_pending(said("this window hey skydrive make it bigger", 0));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.request(), "this window make it bigger");
    }

    #[test]
    fn an_earlier_sentence_is_left_out() {
        let mut cache = cache();
        cache.set_pending(said("I will call you back later | close this tab hey sky", 0));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.before, "close this tab");
    }

    #[test]
    fn the_long_name_split_in_two_is_not_left_in_the_request() {
        let mut cache = cache();
        cache.set_pending(said("hey sky drive, scroll down", 0));
        assert_eq!(cache.take_wake(&standard()).expect("said").after, "scroll down");
        let mut cache = self::cache();
        cache.set_pending(said("hey sky-drive scroll down", 0));
        assert_eq!(cache.take_wake(&standard()).expect("said").after, "scroll down");
    }

    #[test]
    fn the_rest_of_the_long_name_arriving_late_is_not_part_of_the_request() {
        let mut cache = cache();
        cache.set_pending(said("hey sky", 0));
        assert!(cache.take_wake(&standard()).is_some());
        cache.set_pending(said("hey sky drive open Safari", 0));
        assert_eq!(cache.take_wake(&standard()), None);
        assert_eq!(cache.since_wake(&standard()), "open Safari");
    }

    #[test]
    fn an_utterance_that_never_ends_keeps_its_newest_words() {
        let mut cache = cache();
        let mut long = said(&"word ".repeat(700), 0);
        long.extend(said("hey sky open mail", 300_000));
        cache.set_pending(long);
        let wake = cache.take_wake(&standard()).expect("the name is among the newest words");
        assert_eq!(wake.after, "open mail");
    }

    #[test]
    fn nothing_is_returned_without_the_name() {
        let mut cache = cache();
        cache.set_pending(said("the sky is very blue today", 0));
        assert_eq!(cache.take_wake(&standard()), None);
        assert_eq!(cache.since_wake(&standard()), "");
    }

    #[test]
    fn the_same_words_wake_only_once_however_often_they_are_revised() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open", 0));
        assert!(cache.take_wake(&standard()).is_some());
        cache.set_pending(said("hey sky open the", 0));
        assert_eq!(cache.take_wake(&standard()), None);
        cache.set_pending(said("Hey Sky, open the mail.", 0));
        assert_eq!(cache.take_wake(&standard()), None);
        assert_eq!(cache.since_wake(&standard()), "open the mail.");
        cache.settle(&standard());
        assert_eq!(cache.take_wake(&standard()), None);
        assert_eq!(cache.since_wake(&standard()), "open the mail.");
    }

    #[test]
    fn a_second_call_later_is_a_new_wake_with_its_own_words() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open the mail", 0));
        assert!(cache.take_wake(&standard()).is_some());
        cache.settle(&standard());
        cache.set_pending(said("and then hey sky close it", 10_000));
        let wake = cache.take_wake(&standard()).expect("called again");
        assert_eq!(wake.before, "", "words since the first wake were already given out");
        assert_eq!(wake.after, "close it");
        assert_eq!(wake.at, ms(10_600));
    }

    #[test]
    fn words_of_an_answered_request_do_not_leak_into_the_next() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open the mail hey sky close it", 0));
        let first = cache.take_wake(&standard()).expect("first");
        assert_eq!(first.after, "open the mail hey sky close it", "everything so far");
        let second = cache.take_wake(&standard()).expect("second");
        assert_eq!(second.before, "", "or the mail would be opened twice");
        assert_eq!(second.after, "close it");
    }

    #[test]
    fn settled_words_and_pending_words_are_searched_together() {
        let mut cache = cache();
        cache.set_pending(said("close this tab hey", 0));
        cache.settle(&standard());
        cache.set_pending(said("sky please", 1200));
        let wake = cache.take_wake(&standard()).expect("the name spans both");
        assert_eq!(wake.before, "close this tab");
        assert_eq!(wake.after, "please");
    }

    #[test]
    fn old_words_are_forgotten_and_a_name_among_them_no_longer_wakes() {
        let mut cache = cache();
        cache.set_pending(said("hey sky", 0));
        cache.settle(&standard());
        cache.forget_old(Duration::from_secs(29));
        assert!(!cache.is_empty());
        cache.forget_old(Duration::from_secs(31));
        assert!(cache.is_empty());
        assert_eq!(cache.take_wake(&standard()), None);
    }

    #[test]
    fn clearing_forgets_words_and_the_answered_mark() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open it", 0));
        assert!(cache.take_wake(&standard()).is_some());
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.since_wake(&standard()), "");
        cache.set_pending(said("hey sky again", 0));
        assert!(cache.take_wake(&standard()).is_some(), "times may start over after a clear");
    }

    #[test]
    fn the_number_of_words_kept_is_bounded() {
        let mut cache = TranscriptCache::new(Duration::from_secs(3600), ms(1200));
        for round in 0..10_u64 {
            cache.set_pending(said(&"word ".repeat(200), round * 100_000));
            cache.settle(&standard());
        }
        assert_eq!(cache.settled.len(), MAX_WORDS);
    }

    fn timed(words: &[(&str, u64)]) -> Vec<TimedWord> {
        words.iter().map(|(text, at)| TimedWord::new(text, ms(*at))).collect()
    }

    fn shifted(words: &[TimedWord], by: u64) -> Vec<TimedWord> {
        words.iter().map(|word| TimedWord::new(&word.text, word.at + ms(by))).collect()
    }

    #[test]
    fn a_revision_that_shifts_every_time_a_little_does_not_wake_twice() {
        let mut cache = cache();
        let first = said("hey sky open", 0);
        cache.set_pending(first.clone());
        assert!(cache.take_wake(&standard()).is_some());
        cache.set_pending(shifted(&first, 150));
        assert_eq!(cache.take_wake(&standard()), None);
    }

    #[test]
    fn a_shifted_revision_keeps_the_name_out_of_the_request_so_far() {
        let mut cache = cache();
        let first = said("hey sky open", 0);
        cache.set_pending(first.clone());
        assert!(cache.take_wake(&standard()).is_some());
        cache.set_pending(shifted(&first, 150));
        assert_eq!(cache.since_wake(&standard()), "open");
    }

    #[test]
    fn a_revision_that_moves_every_time_a_lot_does_not_wake_twice() {
        let mut cache = cache();
        let first = said("hey sky open", 0);
        cache.set_pending(first.clone());
        assert!(cache.take_wake(&standard()).is_some());
        cache.set_pending(shifted(&first, 400));
        assert_eq!(cache.take_wake(&standard()), None);
        cache.set_pending(shifted(&first, 5000));
        assert_eq!(cache.take_wake(&standard()), None);
        assert_eq!(cache.since_wake(&standard()), "open");
    }

    #[test]
    fn a_name_respelled_in_a_revision_with_the_same_times_wakes_once() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open", 0));
        assert!(cache.take_wake(&standard()).is_some());
        cache.set_pending(said("Hey Skye, open", 0));
        assert_eq!(cache.take_wake(&standard()), None);
        assert_eq!(cache.since_wake(&standard()), "open");
    }

    #[test]
    fn a_name_split_across_two_revisions_wakes_when_complete() {
        let mut cache = cache();
        cache.set_pending(said("hey", 0));
        assert_eq!(cache.take_wake(&standard()), None);
        assert_eq!(cache.since_wake(&standard()), "");
        cache.set_pending(said("hey sky", 0));
        let wake = cache.take_wake(&standard()).expect("the name is complete");
        assert_eq!((wake.before.as_str(), wake.after.as_str()), ("", ""));
        assert_eq!(cache.take_wake(&standard()), None);
    }

    #[test]
    fn an_empty_revision_after_a_wake_keeps_the_mark_and_later_words_still_wake() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open", 0));
        assert!(cache.take_wake(&standard()).is_some());
        cache.set_pending(Vec::new());
        cache.settle(&standard());
        assert_eq!(cache.since_wake(&standard()), "");
        assert_eq!(cache.take_wake(&standard()), None);
        cache.set_pending(said("hey sky close", 5000));
        assert_eq!(cache.take_wake(&standard()).expect("called again").after, "close");
    }

    #[test]
    fn words_that_all_carry_one_time_still_give_the_request_as_it_grows() {
        let mut cache = cache();
        cache.set_pending(timed(&[("hey", 0), ("sky", 0), ("open", 0), ("the", 0)]));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.after, "open the");
        cache.set_pending(timed(&[("hey", 0), ("sky", 0), ("open", 0), ("the", 0), ("mail", 0)]));
        assert_eq!(cache.since_wake(&standard()), "open the mail");
        cache.settle(&standard());
        assert_eq!(cache.since_wake(&standard()), "open the mail");
        assert_eq!(cache.take_wake(&standard()), None);
    }

    #[test]
    fn an_unanswered_sentence_still_being_said_is_not_cut_by_forgetting() {
        let mut cache = TranscriptCache::new(Duration::from_secs(2), ms(1200));
        cache.set_pending(said("close this tab", 0));
        cache.settle(&standard());
        cache.set_pending(said("hey sky", 900));
        cache.forget_old(Duration::from_secs(5));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.before, "close this tab");
    }

    #[test]
    fn a_second_name_with_the_same_time_as_the_first_still_wakes() {
        let mut cache = cache();
        cache.set_pending(timed(&[
            ("hey", 0),
            ("sky", 0),
            ("open", 0),
            ("hey", 0),
            ("sky", 0),
            ("close", 0),
        ]));
        let first = cache.take_wake(&standard()).expect("first");
        assert_eq!(first.after, "open hey sky close");
        let second = cache.take_wake(&standard()).expect("second");
        assert_eq!(second.before, "");
        assert_eq!(second.after, "close");
        assert_eq!(cache.take_wake(&standard()), None);
    }

    #[test]
    fn times_slipping_back_a_little_do_not_panic_or_count_as_a_pause() {
        let mut cache = cache();
        cache.set_pending(timed(&[
            ("open", 3000),
            ("the", 2900),
            ("hey", 2500),
            ("sky", 2400),
            ("now", 2000),
        ]));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.before, "open the");
        assert_eq!(wake.after, "now");
        assert_eq!(wake.at, ms(2500));
        let _ = cache.since_wake(&standard());
    }

    #[test]
    fn a_jump_far_back_in_time_is_a_boundary_like_a_pause() {
        // A recogniser that started again counts from its new beginning.
        let mut cache = cache();
        cache.set_pending(timed(&[("my", 50_000), ("password", 50_300), ("hey", 100), ("sky", 400)]));
        let wake = cache.take_wake(&standard()).expect("the name was said");
        assert_eq!(wake.before, "");
    }

    #[test]
    fn a_pause_exactly_as_long_as_the_limit_does_not_split_the_sentence() {
        let mut cache = cache();
        cache.set_pending(timed(&[("close", 0), ("tab", 300), ("hey", 1500), ("sky", 1800)]));
        assert_eq!(cache.take_wake(&standard()).expect("said").before, "close tab");
        let mut cache = self::cache();
        cache.set_pending(timed(&[("close", 0), ("tab", 300), ("hey", 1501), ("sky", 1800)]));
        assert_eq!(cache.take_wake(&standard()).expect("said").before, "");
    }

    #[test]
    fn the_name_as_the_first_or_the_last_word_leaves_the_other_side_empty() {
        let mut cache = cache();
        cache.set_pending(said("hey sky", 0));
        let wake = cache.take_wake(&standard()).expect("said");
        assert_eq!((wake.before.as_str(), wake.after.as_str()), ("", ""));
        let mut cache = self::cache();
        cache.set_pending(said("turn it up hey sky", 0));
        let wake = cache.take_wake(&standard()).expect("said");
        assert_eq!((wake.before.as_str(), wake.after.as_str()), ("turn it up", ""));
    }

    #[test]
    fn tokens_without_letters_around_the_name_are_kept_as_written() {
        let mut cache = cache();
        cache.set_pending(said("\u{1F642} hey ... sky ... open", 0));
        let wake = cache.take_wake(&standard()).expect("said");
        assert_eq!(wake.before, "\u{1F642}");
        assert_eq!(wake.after, "... open");
    }

    #[test]
    fn empty_tokens_are_dropped_and_leave_no_gaps_in_the_request() {
        let mut cache = cache();
        cache.set_pending(timed(&[("", 0), ("hey", 300), ("sky", 600), ("  ", 900), ("open", 1200)]));
        let wake = cache.take_wake(&standard()).expect("said");
        assert_eq!(wake.before, "");
        assert_eq!(wake.after, "open");
        assert_eq!(wake.request(), "open");
    }

    #[test]
    fn forgetting_the_old_half_of_an_answered_request_keeps_the_rest() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open the mail", 0));
        assert!(cache.take_wake(&standard()).is_some());
        cache.settle(&standard());
        cache.forget_old(ms(30_700));
        assert_eq!(cache.since_wake(&standard()), "the mail");
        assert_eq!(cache.take_wake(&standard()), None);
    }

    #[test]
    fn a_name_half_forgotten_does_not_wake() {
        let mut cache = cache();
        cache.set_pending(said("hey sky open", 0));
        cache.settle(&standard());
        cache.forget_old(ms(30_100));
        assert_eq!(cache.take_wake(&standard()), None);
    }

    #[test]
    fn the_request_has_no_extra_spaces_when_one_side_is_empty() {
        let both = Wake { before: "a".into(), after: "b".into(), at: ms(0) };
        assert_eq!(both.request(), "a b");
        let after = Wake { before: String::new(), after: "b".into(), at: ms(0) };
        assert_eq!(after.request(), "b");
        let before = Wake { before: "a".into(), after: String::new(), at: ms(0) };
        assert_eq!(before.request(), "a");
        let none = Wake { before: String::new(), after: String::new(), at: ms(0) };
        assert_eq!(none.request(), "");
    }

    #[test]
    fn random_sequences_of_operations_never_panic() {
        const VOCABULARY: [&str; 12] = [
            "hey",
            "sky",
            "Hey",
            "Skye,",
            "...",
            "",
            "\u{1F642}",
            "open",
            "drive",
            "sky-drive",
            "the",
            "sky's",
        ];
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move |bound: u64| -> u64 {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % bound
        };
        let phrase = standard();
        for _sequence in 0..3000 {
            let mut cache = TranscriptCache::new(ms(next(5000)), ms(next(2000)));
            for _step in 0..12 {
                match next(7) {
                    0 | 1 => {
                        let count = next(8);
                        let words: Vec<TimedWord> = (0..count)
                            .map(|_| TimedWord::new(VOCABULARY[next(12) as usize], ms(next(6000))))
                            .collect();
                        cache.set_pending(words);
                    }
                    2 => cache.settle(&standard()),
                    3 => cache.forget_old(ms(next(10_000))),
                    4 => {
                        if next(10) == 0 {
                            cache.clear();
                        }
                    }
                    5 => {
                        let _ = cache.take_wake(&phrase).map(|wake| wake.request());
                    }
                    _ => {
                        let _ = cache.since_wake(&standard());
                    }
                }
                assert!(cache.settled.len() <= MAX_WORDS);
            }
        }
    }
}
