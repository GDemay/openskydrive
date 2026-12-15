//! The default microphone and speaker.

use crate::{AudioError, Playback, Resampler, downmix, to_pcm16};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};

/// Running microphone and speaker streams. Audio stops when this is dropped. The streams
/// belong to the thread that created them.
pub struct AudioIo {
    playback: Playback,
    _input: Stream,
    _output: Stream,
}

impl AudioIo {
    /// The speaker's queue.
    pub fn playback(&self) -> Playback {
        self.playback.clone()
    }
}

/// Starts the default microphone and speaker.
///
/// `on_microphone` receives mono 16-bit audio at `rate` from the audio thread; it must return
/// quickly. Speech pushed to [`AudioIo::playback`] is expected at the same `rate`.
///
/// # Errors
/// Returns an error when a device is missing or cannot be opened.
pub fn start(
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
    Ok(AudioIo { playback, _input: input_stream, _output: output_stream })
}

fn device_error(error: impl std::fmt::Display) -> AudioError {
    AudioError::Device(error.to_string())
}
