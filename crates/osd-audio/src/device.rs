//! The default microphone and speaker.

use crate::{AudioError, Playback, Resampler, downmix, to_pcm16};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use std::sync::{Arc, Mutex};

/// Running microphone and speaker streams. Audio stops when this is dropped. The streams
/// belong to the thread that created them.
pub struct AudioIo {
    playback: Playback,
    _backend: Backend,
}

/// What produces and consumes the audio.
enum Backend {
    /// Plain device streams: the microphone hears the speaker.
    Plain { _input: Stream, _output: Stream },
    /// macOS voice processing: the speaker's sound is removed from the microphone.
    #[cfg(target_os = "macos")]
    EchoCancelled { _voice: crate::voice_processing::VoiceIo },
}

impl AudioIo {
    /// The speaker's queue.
    pub fn playback(&self) -> Playback {
        self.playback.clone()
    }

    /// True when the speaker's sound is removed from the microphone, so the microphone can
    /// stay open while speech is playing.
    pub fn is_echo_cancelled(&self) -> bool {
        !matches!(self._backend, Backend::Plain { .. })
    }
}

/// Starts the default microphone and speaker.
///
/// `on_microphone` receives mono 16-bit audio at `rate` from an audio thread; it must return
/// quickly. Speech pushed to [`AudioIo::playback`] is expected at the same `rate`.
///
/// With `should_cancel_echo`, echo cancellation is used when the system offers it; when it
/// does not, plain streams are used instead and [`AudioIo::is_echo_cancelled`] says so.
///
/// # Errors
/// Returns an error when a device is missing or cannot be opened.
pub fn start(
    rate: u32,
    should_cancel_echo: bool,
    on_microphone: impl FnMut(Vec<i16>) + Send + 'static,
) -> Result<AudioIo, AudioError> {
    // Shared so the plain streams can take over the callback if echo cancellation fails.
    let on_microphone = Arc::new(Mutex::new(on_microphone));
    #[cfg(target_os = "macos")]
    if should_cancel_echo {
        let callback = Arc::clone(&on_microphone);
        let started = crate::voice_processing::start(rate, move |samples| {
            if let Ok(mut callback) = callback.lock() {
                callback(samples);
            }
        });
        match started {
            Ok((voice, playback)) => {
                return Ok(AudioIo { playback, _backend: Backend::EchoCancelled { _voice: voice } });
            }
            Err(error) => tracing::warn!(%error, "echo cancellation is unavailable; using plain audio"),
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = should_cancel_echo;
    start_plain(rate, move |samples| {
        if let Ok(mut callback) = on_microphone.lock() {
            callback(samples);
        }
    })
}

/// Starts plain device streams, without echo cancellation.
fn start_plain(
    rate: u32,
    mut on_microphone: impl FnMut(Vec<i16>) + Send + 'static,
) -> Result<AudioIo, AudioError> {
    let host = cpal::default_host();
    let input = host.default_input_device().ok_or(AudioError::NoInputDevice)?;
    let output = host.default_output_device().ok_or(AudioError::NoOutputDevice)?;
    let input_config = input.default_input_config().map_err(device_error)?;
    let output_config = output.default_output_config().map_err(device_error)?;
    if input_config.sample_format() != SampleFormat::F32 || output_config.sample_format() != SampleFormat::F32
    {
        return Err(AudioError::Device("only 32-bit float devices are supported".to_owned()));
    }

    let input_channels = usize::from(input_config.channels());
    let mut resampler = Resampler::new(input_config.sample_rate(), rate);
    let input_stream = input
        .build_input_stream(
            input_config.config(),
            move |samples: &[f32], _: &cpal::InputCallbackInfo| {
                let mono = downmix(samples, input_channels);
                on_microphone(to_pcm16(&resampler.process(&mono)));
            },
            |error| tracing::error!(%error, "microphone stream error"),
            None,
        )
        .map_err(device_error)?;

    let playback = Playback::new(rate, output_config.sample_rate());
    let output_channels = usize::from(output_config.channels());
    let speaker = playback.clone();
    let output_stream = output
        .build_output_stream(
            output_config.config(),
            move |buffer: &mut [f32], _: &cpal::OutputCallbackInfo| speaker.fill(buffer, output_channels),
            |error| tracing::error!(%error, "speaker stream error"),
            None,
        )
        .map_err(device_error)?;

    input_stream.play().map_err(device_error)?;
    output_stream.play().map_err(device_error)?;
    Ok(AudioIo { playback, _backend: Backend::Plain { _input: input_stream, _output: output_stream } })
}

fn device_error(error: impl std::fmt::Display) -> AudioError {
    AudioError::Device(error.to_string())
}
