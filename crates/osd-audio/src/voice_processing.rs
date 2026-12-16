//! Microphone and speaker through macOS voice processing, which removes the speaker's sound
//! from the microphone (echo cancellation). With it the person can talk while the assistant
//! is speaking, without headphones.

use crate::{AudioError, Playback, Resampler, to_pcm16};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_avf_audio::{
    AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioPlayerNode, AVAudioTime,
    AVAudioVoiceProcessingOtherAudioDuckingConfiguration, AVAudioVoiceProcessingOtherAudioDuckingLevel,
};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// Length of each piece of audio handed to the speaker.
const CHUNK: Duration = Duration::from_millis(20);
/// How many pieces are kept queued ahead of the speaker. More is smoother; fewer reacts
/// faster when speech is cleared.
const CHUNKS_AHEAD: usize = 4;
/// Microphone frames per callback that the system is asked for.
const TAP_FRAMES: u32 = 1024;

/// Running voice-processing audio. Audio stops when this is dropped.
pub struct VoiceIo {
    engine: Retained<AVAudioEngine>,
    is_running: Arc<AtomicBool>,
}

impl Drop for VoiceIo {
    fn drop(&mut self) {
        self.is_running.store(false, Ordering::SeqCst);
        // SAFETY: plain calls on the engine this value owns; removing a tap and stopping are
        // valid in any state.
        unsafe {
            self.engine.inputNode().removeTapOnBus(0);
            self.engine.stop();
        }
    }
}

/// The player and its format, moved to the thread that feeds the speaker.
struct Feeder {
    player: Retained<AVAudioPlayerNode>,
    format: Retained<AVAudioFormat>,
}
// SAFETY: `AVAudioPlayerNode` scheduling and `AVAudioFormat` reads are documented as safe to
// call from any thread, and after the hand-over only the feeder thread uses these references.
unsafe impl Send for Feeder {}

/// Starts the microphone and speaker with echo cancellation.
///
/// `on_microphone` receives mono 16-bit audio at `rate` from an audio thread; it must return
/// quickly. Speech pushed to the returned [`Playback`] is expected at the same `rate`.
///
/// # Errors
/// Returns an error when macOS refuses voice processing or the engine does not start.
pub fn start(
    rate: u32,
    on_microphone: impl Fn(Vec<i16>) + Send + 'static,
) -> Result<(VoiceIo, Playback), AudioError> {
    // AVFAudio reports some failures (a format it refuses, a device that vanished) by raising
    // an Objective-C exception. Caught here, such a failure becomes an ordinary error and the
    // caller can fall back to plain audio.
    let attempt = std::panic::AssertUnwindSafe(|| start_engine(rate, on_microphone));
    objc2::exception::catch(attempt).unwrap_or_else(|exception| {
        let reason = exception.map_or_else(|| "unknown".to_owned(), |exception| format!("{exception:?}"));
        Err(AudioError::Device(format!("the audio system raised an exception: {reason}")))
    })
}

fn start_engine(
    rate: u32,
    on_microphone: impl Fn(Vec<i16>) + Send + 'static,
) -> Result<(VoiceIo, Playback), AudioError> {
    // SAFETY: every call below is a documented AVFAudio call on objects this function has
    // just created and owns. Voice processing is switched on before anything is connected or
    // started, which is the order the framework requires.
    unsafe {
        let engine = AVAudioEngine::new();
        let input = engine.inputNode();
        input
            .setVoiceProcessingEnabled_error(true)
            .map_err(|error| system_error("switching voice processing on", &error))?;
        // Other apps' sound is lowered as little as the system allows.
        input.setVoiceProcessingOtherAudioDuckingConfiguration(
            AVAudioVoiceProcessingOtherAudioDuckingConfiguration {
                enableAdvancedDucking: Bool::NO,
                duckingLevel: AVAudioVoiceProcessingOtherAudioDuckingLevel::Min,
            },
        );

        let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
            AVAudioFormat::alloc(),
            f64::from(rate),
            1,
        )
        .ok_or_else(|| AudioError::Device("the speech format is not supported".to_owned()))?;
        let player = AVAudioPlayerNode::new();
        engine.attachNode(&player);
        let mixer = engine.mainMixerNode();
        let output = engine.outputNode();
        let speaker_format = output.inputFormatForBus(0);
        tracing::debug!(
            microphone_rate = input.outputFormatForBus(0).sampleRate(),
            microphone_channels = input.outputFormatForBus(0).channelCount(),
            speaker_rate = speaker_format.sampleRate(),
            speaker_channels = speaker_format.channelCount(),
            "voice processing formats"
        );
        engine.connect_to_format(&player, &mixer, Some(&format));
        // Connected by hand in the speaker's own format: with voice processing on, the
        // connection the engine would make by itself can pick a format the speaker refuses.
        // The speaker path is connected by hand at the microphone's rate. Voice processing
        // runs both directions at one rate, and the engine refuses to start (error -10875)
        // when its own default connection uses the speaker's different rate.
        let matched = AVAudioFormat::initStandardFormatWithSampleRate_channels(
            AVAudioFormat::alloc(),
            input.outputFormatForBus(0).sampleRate(),
            speaker_format.channelCount().max(1),
        )
        .ok_or_else(|| AudioError::Device("the speaker format is not supported".to_owned()))?;
        engine.connect_to_format(&mixer, &output, Some(&matched));

        let microphone_rate = input.outputFormatForBus(0).sampleRate();
        if microphone_rate < 8000.0 {
            return Err(AudioError::NoInputDevice);
        }
        // The tap runs on one audio thread at a time; the mutex only makes that explicit.
        let resampler = std::sync::Mutex::new(Resampler::new(microphone_rate as u32, rate));
        let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
            let samples = first_channel(buffer.as_ref());
            if let Ok(mut resampler) = resampler.lock() {
                on_microphone(to_pcm16(&resampler.process(&samples)));
            }
        });
        input.installTapOnBus_bufferSize_format_block(0, TAP_FRAMES, None, RcBlock::as_ptr(&tap));

        engine.prepare();
        engine.startAndReturnError().map_err(|error| system_error("starting the audio engine", &error))?;
        player.play();

        let playback = Playback::new(rate, rate);
        let is_running = Arc::new(AtomicBool::new(true));
        spawn_feeder(Feeder { player, format }, playback.clone(), rate, Arc::clone(&is_running));
        Ok((VoiceIo { engine, is_running }, playback))
    }
}

/// Copies the first channel of a microphone buffer. Voice processing can deliver several
/// channels; the first is the processed voice.
fn first_channel(buffer: &AVAudioPCMBuffer) -> Vec<f32> {
    // SAFETY: for a float buffer `floatChannelData` points to one pointer per channel, each
    // to `frameLength` valid samples that stay alive for the duration of the tap callback.
    // A null pointer (a non-float buffer) is handled.
    unsafe {
        let channels = buffer.floatChannelData();
        if channels.is_null() {
            return Vec::new();
        }
        let frames = buffer.frameLength() as usize;
        std::slice::from_raw_parts((*channels).as_ptr(), frames).to_vec()
    }
}

/// Keeps a few short pieces of audio queued on the player, taken from `playback`. Silence is
/// queued when there is no speech, so the speaker and the echo canceller never stop.
fn spawn_feeder(feeder: Feeder, playback: Playback, rate: u32, is_running: Arc<AtomicBool>) {
    let frames = (f64::from(rate) * CHUNK.as_secs_f64()) as usize;
    let queued = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        // Moved as a whole, so the closure owns the `Send` wrapper and not its fields.
        let feeder = feeder;
        let mut samples = vec![0.0_f32; frames];
        while is_running.load(Ordering::SeqCst) {
            if queued.load(Ordering::SeqCst) >= CHUNKS_AHEAD {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            playback.fill(&mut samples, 1);
            let Some(buffer) = pcm_buffer(&feeder.format, &samples) else {
                tracing::error!("could not create a speaker buffer");
                return;
            };
            queued.fetch_add(1, Ordering::SeqCst);
            let done = Arc::clone(&queued);
            let finished = RcBlock::new(move || {
                done.fetch_sub(1, Ordering::SeqCst);
            });
            // SAFETY: the buffer and the handler are valid; the player retains the buffer and
            // copies the block, and calls the block once when the buffer has been played.
            unsafe {
                feeder.player.scheduleBuffer_completionHandler(&buffer, RcBlock::as_ptr(&finished));
            }
        }
    });
}

/// A mono float buffer holding `samples`.
fn pcm_buffer(format: &AVAudioFormat, samples: &[f32]) -> Option<Retained<AVAudioPCMBuffer>> {
    let frames = u32::try_from(samples.len()).ok()?;
    // SAFETY: the buffer is created with room for `frames` samples in one float channel, so
    // the copy stays inside it; `floatChannelData` is checked for null first.
    unsafe {
        let buffer =
            AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(AVAudioPCMBuffer::alloc(), format, frames)?;
        let channels = buffer.floatChannelData();
        if channels.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(samples.as_ptr(), (*channels).as_ptr(), samples.len());
        buffer.setFrameLength(frames);
        Some(buffer)
    }
}

fn system_error(step: &str, error: &objc2_foundation::NSError) -> AudioError {
    AudioError::Device(format!("{step} failed: {} (code {})", error.localizedDescription(), error.code()))
}
