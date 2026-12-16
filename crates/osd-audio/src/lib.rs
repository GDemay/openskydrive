//! Microphone capture and speaker playback as mono 16-bit audio at a fixed rate.
//!
//! Devices run at their own rates and channel counts; this crate converts in both directions
//! so the rest of the app only sees one format.

mod device;
mod resample;
#[cfg(target_os = "macos")]
mod voice_processing;

pub use device::{AudioIo, start};
pub use resample::Resampler;

use std::collections::VecDeque;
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
    device_rate: u32,
}

impl Playback {
    /// Creates a queue that accepts audio at `source_rate` for a device running at `device_rate`.
    pub fn new(source_rate: u32, device_rate: u32) -> Self {
        let state = PlaybackState {
            queue: VecDeque::new(),
            resampler: Resampler::new(source_rate, device_rate),
            last_audible: None,
            is_paused: false,
        };
        Self { state: Arc::new(Mutex::new(state)), device_rate }
    }

    /// Queues speech for playback.
    pub fn push(&self, samples: &[i16]) {
        let mut state = self.lock();
        let converted: Vec<f32> = samples.iter().map(|sample| f32::from(*sample) / 32_768.0).collect();
        let resampled = state.resampler.process(&converted);
        state.queue.extend(resampled);
        let limit = self.device_rate as usize * MAX_QUEUED_SECONDS;
        let excess = state.queue.len().saturating_sub(limit);
        state.queue.drain(..excess);
    }

    /// Drops everything not yet played, for when the person interrupts.
    pub fn clear(&self) {
        let mut state = self.lock();
        state.queue.clear();
        state.resampler.reset();
        state.is_paused = false;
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

    /// Fills one device buffer of `channels` interleaved channels, with silence once the queue
    /// is empty.
    pub fn fill(&self, output: &mut [f32], channels: usize) {
        let mut state = self.lock();
        if state.is_paused {
            output.fill(0.0);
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
    }

    /// Locks the state. A panic elsewhere must not silence audio, so poisoning is ignored.
    fn lock(&self) -> MutexGuard<'_, PlaybackState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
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
}
