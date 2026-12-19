//! Microphone capture and speaker playback as mono 16-bit audio at a fixed rate.
//!
//! Devices run at their own rates and channel counts; this crate converts in both directions
//! so the rest of the app only sees one format.

mod device;
mod level;
mod resample;
mod ring;
#[cfg(target_os = "macos")]
pub mod speech;
#[cfg(target_os = "macos")]
mod voice_processing;

pub use device::{AudioIo, start};
pub use level::{loudness, loudness_pcm16};
pub use resample::Resampler;
pub use ring::AudioRing;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long after the last played sample the speaker still counts as active. Covers the
/// device's own output delay and the room's echo, so the microphone does not hear the tail.
const ECHO_TAIL: Duration = Duration::from_millis(350);
/// Most audio kept waiting for playback. Beyond this the oldest audio is dropped.
const MAX_QUEUED_SECONDS: usize = 120;

/// Why audio could not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AudioError {
    /// No microphone is available.
    #[error("No microphone was found.")]
    NoInputDevice,
    /// No speaker is available.
    #[error("No speaker was found.")]
    NoOutputDevice,
    /// The device or its format cannot be used.
    #[error("The audio device could not be used: {0}")]
    Device(String),
}

#[derive(Debug)]
struct PlaybackState {
    queue: VecDeque<f32>,
    resampler: Resampler,
    last_audible: Option<Instant>,
    is_paused: bool,
}

/// The speaker's queue. Cheap to clone; all clones share one queue.
#[derive(Debug, Clone)]
pub struct Playback {
    state: Arc<Mutex<PlaybackState>>,
    /// How loud the last device buffer was, from 0 to 1, as the bits of an `f32`. Kept
    /// outside the lock, so reading it never holds up the speaker's callback.
    level: Arc<AtomicU32>,
    device_rate: u32,
}

impl Playback {
    /// Creates a queue that accepts audio at `source_rate` for a device running at `device_rate`.
    pub fn new(source_rate: u32, device_rate: u32) -> Self {
        let device_rate = device_rate.max(1);
        let state = PlaybackState {
            queue: VecDeque::new(),
            resampler: Resampler::new(source_rate, device_rate),
            last_audible: None,
            is_paused: false,
        };
        Self { state: Arc::new(Mutex::new(state)), level: Arc::new(AtomicU32::new(0)), device_rate }
    }

    /// Queues speech for playback.
    pub fn push(&self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let converted: Vec<f32> = samples.iter().map(|sample| f32::from(*sample) / 32_768.0).collect();
        let mut state = self.lock();
        let resampled = state.resampler.process(&converted);
        let limit = (self.device_rate as usize).saturating_mul(MAX_QUEUED_SECONDS);
        let keep = &resampled[resampled.len().saturating_sub(limit)..];
        let excess = state.queue.len().saturating_add(keep.len()).saturating_sub(limit);
        state.queue.drain(..excess);
        state.queue.extend(keep);
    }

    /// Drops everything not yet played, for when the person interrupts.
    pub fn clear(&self) {
        let mut state = self.lock();
        state.queue.clear();
        state.resampler.reset();
        state.is_paused = false;
        self.level.store(0, Ordering::Relaxed);
    }

    /// Holds playback where it is, or lets it carry on. Speech that arrives while paused is
    /// kept and played afterwards.
    pub fn set_paused(&self, is_paused: bool) {
        self.lock().is_paused = is_paused;
    }

    /// True while speech is playing or has only just stopped. Paused speech is not playing.
    pub fn is_active(&self) -> bool {
        let state = self.lock();
        (!state.queue.is_empty() && !state.is_paused)
            || state.last_audible.is_some_and(|at| at.elapsed() < ECHO_TAIL)
    }

    /// How loud the speech being played is, from 0 for silence to 1 for loud speech.
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    /// Fills one device buffer of `channels` interleaved channels, with silence once the queue
    /// is empty.
    pub fn fill(&self, output: &mut [f32], channels: usize) {
        let mut state = self.lock();
        if state.is_paused {
            output.fill(0.0);
            self.level.store(0, Ordering::Relaxed);
            return;
        }
        let mut has_played = false;
        for frame in output.chunks_mut(channels.max(1)) {
            let sample = state.queue.pop_front();
            has_played |= sample.is_some();
            frame.fill(sample.unwrap_or(0.0));
        }
        if has_played {
            state.last_audible = Some(Instant::now());
        }
        // Every channel carries the same sample, so the first one is the whole sound.
        let level = level::loudness_of(output.iter().step_by(channels.max(1)).copied());
        self.level.store(level.to_bits(), Ordering::Relaxed);
    }

    /// Locks the state. A panic elsewhere must not silence audio, so poisoning is ignored.
    fn lock(&self) -> MutexGuard<'_, PlaybackState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How long to wait before each further try at restarting audio after a device change.
///
/// A device that has just connected is often not ready at once (Bluetooth headphones take a
/// second or two), so the waits grow. After the last one the plan has nothing more to say
/// and the caller goes on at its own, slower pace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestartPlan {
    failures: usize,
}

impl RestartPlan {
    /// The waits between tries, in milliseconds: about 20 seconds in all.
    const DELAYS_MS: [u64; 8] = [300, 600, 1200, 2400, 4000, 4000, 4000, 4000];

    /// Records a failed try and says how long to wait before the next, or `None` when there
    /// have been too many.
    pub fn next_delay(&mut self) -> Option<Duration> {
        let delay = Self::DELAYS_MS.get(self.failures).copied().map(Duration::from_millis);
        self.failures = self.failures.saturating_add(1);
        delay
    }
}

/// One word a speech recogniser heard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeardWord {
    /// The word as the recogniser wrote it.
    pub text: String,
    /// When it was said, counted from when the recogniser was started.
    pub at: Duration,
}

/// What a speech recogniser reports while it listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechEvent {
    /// Everything heard in the current utterance so far. It replaces the last report and may
    /// still change.
    Partial(Vec<HeardWord>),
    /// The current utterance in its final form. The recognition is over; start a new one.
    Final(Vec<HeardWord>),
    /// The recognition ended without a result. Start a new one, unless it says that
    /// recognition is switched off.
    Ended(SpeechEnd),
}

/// Why a recognition ended without a result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpeechEnd {
    /// Siri and Dictation are turned off in System Settings, so nothing can be recognised
    /// until the person turns Dictation on. Starting again only fails again.
    DictationOff,
    /// Anything else, with the system's reason.
    Other(String),
}

/// Whether this app may recognise speech.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechAccess {
    /// macOS has not asked yet.
    NotAsked,
    /// The person or a policy refused.
    Denied,
    /// Allowed.
    Granted,
}

/// Mixes interleaved frames down to mono by averaging the channels.
pub fn downmix(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32).collect()
}

/// Converts samples in -1..1 to 16-bit, clamping anything louder.
pub fn to_pcm16(samples: &[f32]) -> Vec<i16> {
    samples.iter().map(|sample| (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paused_queue_plays_silence_and_keeps_its_speech() {
        let playback = Playback::new(24_000, 24_000);
        playback.push(&[16_384; 8]);
        assert!(playback.is_active());
        playback.set_paused(true);
        assert!(!playback.is_active(), "paused speech must not mute the microphone");
        let mut output = [1.0_f32; 4];
        playback.fill(&mut output, 1);
        assert_eq!(output, [0.0; 4]);
        playback.set_paused(false);
        playback.fill(&mut output, 1);
        assert!(output.iter().all(|sample| *sample > 0.4));
        playback.set_paused(true);
        playback.clear();
        playback.push(&[16_384; 4]);
        playback.fill(&mut output, 1);
        assert!(output.iter().all(|sample| *sample > 0.4), "clearing also ends the pause");
    }

    #[test]
    fn a_new_queue_and_an_empty_queue_show_no_level() {
        let playback = Playback::new(24_000, 24_000);
        assert_eq!(playback.level(), 0.0);
        let mut output = [1.0_f32; 16];
        playback.fill(&mut output, 1);
        assert_eq!(playback.level(), 0.0);
    }

    #[test]
    fn loud_speech_shows_a_high_level_once_filled_and_not_before() {
        let playback = Playback::new(24_000, 24_000);
        playback.push(&[16_384; 64]);
        assert_eq!(playback.level(), 0.0, "nothing has been played yet");
        let mut output = [0.0_f32; 64];
        playback.fill(&mut output, 1);
        assert!(playback.level() > 0.9, "{}", playback.level());
        playback.fill(&mut output, 1);
        assert_eq!(playback.level(), 0.0, "the queue ran dry, so the buffer was silence");
    }

    #[test]
    fn a_quiet_voice_shows_a_low_but_nonzero_level() {
        let playback = Playback::new(24_000, 24_000);
        // About -40 dBFS, a quarter of the way up the scale.
        playback.push(&[328; 64]);
        let mut output = [0.0_f32; 64];
        playback.fill(&mut output, 1);
        let level = playback.level();
        assert!(level > 0.1 && level < 0.4, "{level}");
    }

    #[test]
    fn a_paused_queue_shows_no_level_and_resuming_shows_it_again() {
        let playback = Playback::new(24_000, 24_000);
        playback.push(&[16_384; 128]);
        let mut output = [0.0_f32; 64];
        playback.fill(&mut output, 1);
        assert!(playback.level() > 0.9);
        playback.set_paused(true);
        playback.fill(&mut output, 1);
        assert_eq!(playback.level(), 0.0);
        playback.set_paused(false);
        playback.fill(&mut output, 1);
        assert!(playback.level() > 0.9);
    }

    #[test]
    fn clearing_resets_the_level_at_once() {
        let playback = Playback::new(24_000, 24_000);
        playback.push(&[16_384; 64]);
        let mut output = [0.0_f32; 32];
        playback.fill(&mut output, 1);
        assert!(playback.level() > 0.9);
        playback.clear();
        assert_eq!(playback.level(), 0.0);
    }

    #[test]
    fn the_level_is_the_same_for_mono_stereo_and_many_channels() {
        let samples: Vec<i16> = (0..256).map(|index| if index % 2 == 0 { 3_000 } else { -3_000 }).collect();
        let level_for = |channels: usize| -> f32 {
            let playback = Playback::new(24_000, 24_000);
            playback.push(&samples);
            let mut output = vec![0.0_f32; 128 * channels];
            playback.fill(&mut output, channels);
            playback.level()
        };
        let mono = level_for(1);
        assert!(mono > 0.0);
        assert!((level_for(2) - mono).abs() < 1e-6);
        assert!((level_for(6) - mono).abs() < 1e-6);
    }

    #[test]
    fn a_zero_channel_count_is_treated_as_mono_for_the_level() {
        let playback = Playback::new(24_000, 24_000);
        playback.push(&[16_384; 16]);
        let mut output = [0.0_f32; 16];
        playback.fill(&mut output, 0);
        assert!(playback.level() > 0.9);
    }

    #[test]
    fn a_clone_sees_the_level_of_the_shared_queue() {
        let playback = Playback::new(24_000, 24_000);
        let listener = playback.clone();
        playback.push(&[16_384; 16]);
        let mut output = [0.0_f32; 16];
        playback.fill(&mut output, 1);
        assert_eq!(listener.level(), playback.level());
        assert!(listener.level() > 0.9);
    }

    #[test]
    fn restarts_wait_longer_each_time_and_then_stop() {
        let mut plan = RestartPlan::default();
        let delays: Vec<u64> =
            std::iter::from_fn(|| plan.next_delay()).map(|delay| delay.as_millis() as u64).collect();
        assert_eq!(delays, [300, 600, 1200, 2400, 4000, 4000, 4000, 4000]);
        assert!(delays.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(plan.next_delay(), None);
        assert_eq!(plan.next_delay(), None, "giving up is final");
    }

    #[test]
    fn a_fresh_plan_starts_again_from_the_shortest_wait() {
        let mut plan = RestartPlan::default();
        plan.next_delay();
        plan.next_delay();
        plan = RestartPlan::default();
        assert_eq!(plan.next_delay(), Some(Duration::from_millis(300)));
    }

    #[test]
    fn the_whole_restart_wait_is_between_fifteen_and_thirty_seconds() {
        let mut plan = RestartPlan::default();
        let total: Duration = std::iter::from_fn(|| plan.next_delay()).sum();
        assert!(total >= Duration::from_secs(15) && total <= Duration::from_secs(30), "total {total:?}");
    }

    #[test]
    fn a_plan_asked_thousands_of_times_keeps_answering_none() {
        let mut plan = RestartPlan::default();
        let answered = (0..10_000).filter(|_| plan.next_delay().is_some()).count();
        assert_eq!(answered, 8);
        assert_eq!(plan.next_delay(), None);
    }

    #[test]
    fn a_cloned_plan_continues_independently_and_compares_by_failures() {
        let mut plan = RestartPlan::default();
        plan.next_delay();
        let mut copy = plan.clone();
        assert_eq!(copy, plan);
        assert_eq!(copy.next_delay(), Some(Duration::from_millis(600)));
        assert_ne!(copy, plan, "the copy has failed once more");
        assert_eq!(plan.next_delay(), Some(Duration::from_millis(600)));
        assert_eq!(copy, plan);
        assert_ne!(plan, RestartPlan::default());
    }

    #[test]
    fn speech_pushed_while_nothing_is_filling_is_played_later_in_order() {
        let playback = Playback::new(24_000, 24_000);
        playback.push(&[8_192, 16_384]);
        playback.push(&[24_576]);
        assert!(playback.is_active(), "queued speech counts as active during a gap");
        let mut first = [0.0_f32; 2];
        let mut second = [0.0_f32; 3];
        playback.fill(&mut first, 1);
        playback.fill(&mut second, 1);
        assert_eq!(first, [0.25, 0.5]);
        assert_eq!(second, [0.75, 0.0, 0.0]);
    }

    #[test]
    fn two_clones_filling_in_turn_drain_one_queue_without_repeats() {
        let old_feeder = Playback::new(24_000, 24_000);
        let new_feeder = old_feeder.clone();
        old_feeder.push(&[8_192, 16_384, 24_576, -8_192]);
        let mut from_old = [0.0_f32; 2];
        let mut from_new = [0.0_f32; 3];
        old_feeder.fill(&mut from_old, 1);
        new_feeder.fill(&mut from_new, 1);
        assert_eq!(from_old, [0.25, 0.5]);
        assert_eq!(from_new, [0.75, -0.25, 0.0]);
        assert_eq!(old_feeder.lock().queue.len(), 0);
    }

    #[test]
    fn clearing_during_a_gap_empties_the_queue_for_the_next_feeder() {
        let playback = Playback::new(24_000, 24_000);
        let next_feeder = playback.clone();
        playback.push(&[16_384; 100]);
        playback.clear();
        assert_eq!(playback.lock().queue.len(), 0);
        let mut output = [1.0_f32; 4];
        next_feeder.fill(&mut output, 1);
        assert_eq!(output, [0.0; 4]);
    }

    #[test]
    fn the_queue_stays_capped_and_keeps_the_newest_audio_when_nothing_drains() {
        let rate = 24_000_u32;
        let limit = rate as usize * MAX_QUEUED_SECONDS;
        let playback = Playback::new(rate, rate);
        let old_chunk = vec![8_192_i16; rate as usize];
        for _ in 0..(MAX_QUEUED_SECONDS + 30) {
            playback.push(&old_chunk);
        }
        assert_eq!(playback.lock().queue.len(), limit);
        playback.push(&[-16_384; 10]);
        assert_eq!(playback.lock().queue.len(), limit);
        let mut output = vec![0.0_f32; limit];
        playback.fill(&mut output, 1);
        assert_eq!(output[limit - 10..], [-0.5; 10], "the newest audio survives");
        assert_eq!(output[0], 0.25);
    }

    #[test]
    fn downmix_averages_channels() {
        assert_eq!(downmix(&[1.0, 0.0, 0.5, 0.5], 2), vec![0.5, 0.5]);
        assert_eq!(downmix(&[0.25, 0.75], 1), vec![0.25, 0.75]);
        assert_eq!(downmix(&[1.0, 1.0, 1.0], 2), vec![1.0]);
    }

    #[test]
    fn pcm16_conversion_clamps() {
        assert_eq!(to_pcm16(&[0.0, 1.0, -1.0, 2.0, -3.0]), vec![0, 32_767, -32_767, 32_767, -32_767]);
    }

    #[test]
    fn playback_fills_every_channel_then_silence() {
        let playback = Playback::new(24_000, 24_000);
        assert!(!playback.is_active());
        playback.push(&[16_384, -16_384]);
        assert!(playback.is_active());
        let mut output = [9.0_f32; 8];
        playback.fill(&mut output, 2);
        assert_eq!(output, [0.5, 0.5, -0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);
        // Still active right after playing, so the microphone ignores the echo.
        assert!(playback.is_active());
    }

    #[test]
    fn clear_drops_queued_speech() {
        let playback = Playback::new(24_000, 48_000);
        playback.push(&[1000; 240]);
        playback.clear();
        let mut output = [1.0_f32; 4];
        playback.fill(&mut output, 1);
        assert_eq!(output, [0.0; 4]);
        assert!(!playback.is_active());
    }

    #[test]
    fn playback_resamples_to_the_device_rate() {
        let playback = Playback::new(24_000, 48_000);
        playback.push(&[0; 2400]);
        let queued = playback.lock().queue.len();
        assert!((4790..=4800).contains(&queued), "queued {queued}");
    }

    #[test]
    fn a_zero_device_rate_does_not_drop_queued_audio() {
        let playback = Playback::new(0, 0);
        playback.push(&[16_384, -16_384]);
        let mut output = [0.0_f32; 2];
        playback.fill(&mut output, 1);
        assert_eq!(output, [0.5, -0.5]);
    }

    #[test]
    fn push_skips_empty_and_bounds_queue_at_limit() {
        let playback = Playback::new(1, 1);
        playback.push(&(0..200_i16).collect::<Vec<_>>());
        playback.push(&[]);
        assert_eq!(playback.lock().queue.len(), MAX_QUEUED_SECONDS);
        assert_eq!(playback.lock().queue.front().copied(), Some(80.0 / 32_768.0));
    }
}
