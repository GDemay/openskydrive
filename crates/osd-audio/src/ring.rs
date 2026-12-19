//! The last few seconds of microphone audio, kept in memory.
//!
//! While the assistant sleeps nothing is sent anywhere. When its name is heard, the audio
//! from the name on is taken from here, so the model hears the request from its first sound
//! although the name was only recognised a moment later.

use std::collections::VecDeque;
use std::time::Duration;

/// Mono 16-bit samples at one rate, the newest kept and the oldest dropped.
#[derive(Debug, Clone)]
pub struct AudioRing {
    rate: u32,
    capacity: usize,
    samples: VecDeque<i16>,
    /// Samples ever pushed, which is the clock: sample `n` was heard at `n / rate` seconds.
    total: u64,
}

impl AudioRing {
    /// A ring for audio at `rate` samples a second that keeps the last `keep`.
    pub fn new(rate: u32, keep: Duration) -> Self {
        let rate = rate.max(1);
        let capacity = usize::try_from(samples_in(keep, rate)).unwrap_or(usize::MAX);
        Self { rate, capacity, samples: VecDeque::with_capacity(capacity.min(1 << 22)), total: 0 }
    }

    /// Adds audio, dropping the oldest when the ring is full.
    pub fn push(&mut self, samples: &[i16]) {
        self.total = self.total.saturating_add(samples.len() as u64);
        // More than fits: only its end can stay.
        let samples = &samples[samples.len().saturating_sub(self.capacity)..];
        let overflow = (self.samples.len() + samples.len()).saturating_sub(self.capacity);
        self.samples.drain(..overflow.min(self.samples.len()));
        self.samples.extend(samples);
    }

    /// How much audio has been pushed since the start.
    pub fn heard(&self) -> Duration {
        let rate = u128::from(self.rate);
        let secs = self.total / u64::from(self.rate);
        let remainder = u128::from(self.total % u64::from(self.rate));
        let nanos = (remainder * 1_000_000_000 + rate / 2) / rate;
        if nanos >= 1_000_000_000 {
            Duration::new(secs.saturating_add(1), 0)
        } else {
            Duration::new(secs, nanos as u32)
        }
    }

    /// The audio from `from` (on the clock of [`Self::heard`]) until now. When `from` is
    /// older than what is kept, everything kept; when it is in the future, nothing.
    pub fn since(&self, from: Duration) -> Vec<i16> {
        let first_wanted = samples_in(from, self.rate);
        let first_kept = self.total - self.samples.len() as u64;
        let skip = usize::try_from(first_wanted.saturating_sub(first_kept)).unwrap_or(usize::MAX);
        self.samples.iter().skip(skip).copied().collect()
    }
}

/// How many samples at `rate` fill `time`.
fn samples_in(time: Duration, rate: u32) -> u64 {
    let rate = u128::from(rate);
    let whole = u128::from(time.as_secs()).saturating_mul(rate);
    let subsec = (u128::from(time.subsec_nanos()) * rate + 500_000_000) / 1_000_000_000;
    u64::try_from(whole.saturating_add(subsec)).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ring at 10 samples a second, so one sample is 100 ms.
    fn ring(keep_ms: u64) -> AudioRing {
        AudioRing::new(10, Duration::from_millis(keep_ms))
    }

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    #[test]
    fn it_gives_back_the_audio_from_a_time_on() {
        let mut ring = ring(1000);
        ring.push(&[1, 2, 3, 4, 5]);
        assert_eq!(ring.heard(), ms(500));
        assert_eq!(ring.since(ms(200)), [3, 4, 5]);
        assert_eq!(ring.since(Duration::ZERO), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn the_oldest_audio_is_dropped_when_full() {
        let mut ring = ring(500);
        ring.push(&[1, 2, 3, 4]);
        ring.push(&[5, 6, 7]);
        assert_eq!(ring.heard(), ms(700));
        assert_eq!(ring.since(Duration::ZERO), [3, 4, 5, 6, 7]);
        assert_eq!(ring.since(ms(500)), [6, 7]);
    }

    #[test]
    fn a_time_older_than_what_is_kept_gives_everything_kept() {
        let mut ring = ring(300);
        ring.push(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(ring.since(ms(100)), [4, 5, 6]);
    }

    #[test]
    fn a_time_now_or_later_gives_nothing() {
        let mut ring = ring(1000);
        ring.push(&[1, 2, 3]);
        assert!(ring.since(ms(300)).is_empty());
        assert!(ring.since(ms(5000)).is_empty());
        assert!(ring.since(Duration::MAX).is_empty());
    }

    #[test]
    fn one_push_larger_than_the_ring_keeps_its_end() {
        let mut ring = ring(300);
        ring.push(&[9]);
        ring.push(&[1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(ring.since(Duration::ZERO), [5, 6, 7]);
        assert_eq!(ring.heard(), ms(800));
    }

    #[test]
    fn an_empty_ring_and_an_empty_push_are_harmless() {
        let mut ring = ring(300);
        assert!(ring.since(Duration::ZERO).is_empty());
        ring.push(&[]);
        assert_eq!(ring.heard(), Duration::ZERO);
    }

    #[test]
    fn a_ring_that_keeps_nothing_still_counts_time() {
        let mut ring = ring(0);
        ring.push(&[1, 2, 3]);
        assert!(ring.since(Duration::ZERO).is_empty());
        assert_eq!(ring.heard(), ms(300));
    }

    #[test]
    fn a_zero_rate_does_not_divide_by_zero() {
        let mut ring = AudioRing::new(0, Duration::from_secs(2));
        ring.push(&[1, 2, 3]);
        assert_eq!(ring.heard(), Duration::from_secs(3));
        assert_eq!(ring.since(Duration::from_secs(2)), [3]);
    }

    #[test]
    fn a_push_that_exactly_fills_the_ring_keeps_everything_and_one_more_drops_the_oldest() {
        let mut ring = ring(300);
        ring.push(&[1, 2, 3]);
        assert_eq!(ring.since(Duration::ZERO), [1, 2, 3]);
        ring.push(&[4]);
        assert_eq!(ring.since(Duration::ZERO), [2, 3, 4]);
        assert_eq!(ring.since(ms(100)), [2, 3, 4]);
        assert_eq!(ring.since(ms(200)), [3, 4]);
        ring.push(&[5, 6, 7]);
        assert_eq!(ring.since(Duration::ZERO), [5, 6, 7]);
        assert_eq!(ring.heard(), ms(700));
    }

    #[test]
    fn a_ring_of_one_sample_keeps_only_the_newest() {
        let mut ring = ring(100);
        for sample in 1..=5_i16 {
            ring.push(&[sample]);
            assert_eq!(ring.since(Duration::ZERO), [sample]);
        }
        assert_eq!(ring.since(ms(400)), [5]);
        assert!(ring.since(ms(500)).is_empty());
    }

    #[test]
    fn many_small_pushes_wrap_around_without_losing_order() {
        let mut ring = ring(700);
        for sample in 0..1000_i16 {
            ring.push(&[sample]);
        }
        let expected: Vec<i16> = (993..1000).collect();
        assert_eq!(ring.since(Duration::ZERO), expected);
        assert_eq!(ring.since(ms(99_800)), [998, 999]);
        assert_eq!(ring.heard(), ms(100_000));
    }

    #[test]
    fn asking_for_the_time_heard_gives_nothing_and_one_sample_earlier_gives_one() {
        for rate in [8000_u32, 16_000, 44_100, 48_000] {
            let mut ring = AudioRing::new(rate, Duration::from_secs(1));
            ring.push(&vec![7; 1_000_003]);
            ring.push(&[1, 2]);
            assert!(ring.since(ring.heard()).is_empty(), "rate {rate}");
            let one_sample = Duration::from_secs_f64(1.0 / f64::from(rate));
            assert_eq!(ring.since(ring.heard() - one_sample), [2], "rate {rate}");
        }
    }

    #[test]
    fn a_time_between_two_samples_starts_at_the_nearest_one() {
        let mut ring = ring(1000);
        ring.push(&[1, 2, 3, 4, 5]);
        assert_eq!(ring.since(ms(149)), [2, 3, 4, 5]);
        assert_eq!(ring.since(ms(151)), [3, 4, 5]);
    }

    #[test]
    fn a_keep_time_too_long_to_count_still_works() {
        let mut ring = AudioRing::new(16_000, Duration::MAX);
        ring.push(&[1, 2, 3]);
        ring.push(&[4]);
        assert_eq!(ring.since(Duration::ZERO), [1, 2, 3, 4]);
        assert!(ring.since(Duration::MAX).is_empty());
    }

    #[test]
    fn a_keep_time_shorter_than_half_a_sample_keeps_nothing() {
        let mut ring = AudioRing::new(10, Duration::from_millis(40));
        ring.push(&[1, 2, 3]);
        assert!(ring.since(Duration::ZERO).is_empty());
        assert_eq!(ring.heard(), ms(300));
    }

    #[test]
    fn a_total_near_the_largest_count_does_not_overflow() {
        let mut ring = AudioRing::new(16_000, Duration::from_millis(500));
        ring.total = u64::MAX - 2;
        ring.push(&[1, 2, 3, 4, 5]);
        assert_eq!(ring.total, u64::MAX);
        let _ = ring.heard();
        assert_eq!(ring.since(Duration::ZERO), [1, 2, 3, 4, 5]);
        ring.push(&[6]);
        let _ = ring.since(ring.heard());
        assert!(ring.since(Duration::MAX).is_empty());
    }

    #[test]
    fn a_large_but_possible_total_gives_the_right_time_and_samples() {
        let mut ring = AudioRing::new(16_000, Duration::from_millis(500));
        // About 3 years of audio.
        ring.total = 1_500_000_000_000_000;
        ring.push(&[1, 2, 3]);
        let heard = ring.heard();
        assert_eq!(ring.since(heard), Vec::<i16>::new());
        assert_eq!(ring.since(heard - Duration::from_secs_f64(1.0 / 16_000.0)), [3]);
    }

    #[test]
    fn heard_does_not_overflow_at_low_rates_and_maximum_count() {
        for rate in [0_u32, 1] {
            let mut ring = AudioRing::new(rate, Duration::from_secs(1));
            ring.total = u64::MAX;
            assert_eq!(ring.heard(), Duration::from_secs(u64::MAX), "rate {rate}");
        }
        let mut ring = AudioRing::new(3, Duration::from_secs(1));
        ring.total = 2;
        assert_eq!(ring.heard(), Duration::new(0, 666_666_667));
    }

    #[test]
    fn since_heard_stays_exact_beyond_f64_integer_precision() {
        let mut ring = AudioRing::new(16_000, Duration::from_millis(500));
        ring.total = 1_u64 << 53;
        ring.push(&[42]);
        assert!(ring.since(ring.heard()).is_empty());
        assert_eq!(ring.since(ring.heard() - Duration::from_micros(63)), [42]);
    }
}
