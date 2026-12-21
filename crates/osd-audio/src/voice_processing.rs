//! Microphone and speaker through macOS voice processing, which removes the speaker's sound
//! from the microphone (echo cancellation). With it the person can talk while the assistant
//! is speaking, without headphones.

use crate::{AudioError, Playback, Resampler, RestartPlan, to_pcm16};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_avf_audio::{
    AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioPlayerNode, AVAudioTime,
    AVAudioVoiceProcessingOtherAudioDuckingConfiguration, AVAudioVoiceProcessingOtherAudioDuckingLevel,
};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Length of each piece of audio handed to the speaker.
const CHUNK: Duration = Duration::from_millis(20);
/// How many pieces are kept queued ahead of the speaker. More is smoother; fewer reacts
/// faster when speech is cleared.
const CHUNKS_AHEAD: usize = 4;
/// Microphone frames per callback that the system is asked for.
const TAP_FRAMES: u32 = 1024;

/// The wait between tries once the restart plan has run out.
const KEEP_TRYING_EVERY: Duration = Duration::from_secs(5);
/// How often the engine is looked at to see whether the system has stopped it.
const WATCH_EVERY: Duration = Duration::from_millis(500);

/// Running voice-processing audio. Audio stops when this is dropped.
///
/// macOS stops the engine when the microphone or speaker changes (headphones connecting, a
/// display with speakers being unplugged). A watcher thread notices and builds a new engine
/// on the new devices, feeding the same [`Playback`] and the same microphone callback, so
/// the session goes on. While no device can be opened it keeps trying, more slowly as time
/// passes, for as long as the session lasts.
pub struct VoiceIo {
    current: Arc<Mutex<Option<Engine>>>,
    is_running: Arc<AtomicBool>,
}

impl Drop for VoiceIo {
    fn drop(&mut self) {
        self.is_running.store(false, Ordering::SeqCst);
        // Taken under the lock the watcher holds while it rebuilds, so no engine is started
        // after this one is stopped.
        self.current.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

/// One started engine, the flag that ends its speaker feeder and the feeder thread itself.
/// Stops when dropped.
struct Engine {
    engine: Retained<AVAudioEngine>,
    is_alive: Arc<AtomicBool>,
    feeder: Option<std::thread::JoinHandle<()>>,
}
// SAFETY: the engine is only ever used by one thread at a time: it sits behind the mutex in
// `VoiceIo`, and `AVAudioEngine`'s start, stop and state calls may be made from any thread.
unsafe impl Send for Engine {}

impl Engine {
    fn is_running(&self) -> bool {
        // SAFETY: a plain state read on an engine this value owns.
        unsafe { self.engine.isRunning() }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        stop_feeder(&self.is_alive, &mut self.feeder);
        // SAFETY: plain calls on the engine this value owns; the feeder thread has already
        // stopped scheduling buffers, and removing a tap and stopping are valid in any state.
        unsafe {
            self.engine.inputNode().removeTapOnBus(0);
            self.engine.stop();
        }
    }
}

/// Tells the speaker feeder to stop and waits for it to finish any in-flight buffer call.
fn stop_feeder(is_alive: &AtomicBool, feeder: &mut Option<std::thread::JoinHandle<()>>) {
    is_alive.store(false, Ordering::SeqCst);
    if let Some(handle) = feeder.take() {
        let _ = handle.join();
    }
}

/// What the microphone's audio is handed to, shared by every engine built for a session.
type OnMicrophone = Arc<Mutex<dyn Fn(Vec<i16>) + Send>>;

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
    let on_microphone: OnMicrophone = Arc::new(Mutex::new(on_microphone));
    let playback = Playback::new(rate, rate);
    let engine = build(rate, &on_microphone, &playback)?;
    let current = Arc::new(Mutex::new(Some(engine)));
    let is_running = Arc::new(AtomicBool::new(true));
    spawn_watcher(rate, on_microphone, playback.clone(), Arc::clone(&current), Arc::clone(&is_running));
    Ok((VoiceIo { current, is_running }, playback))
}

/// Builds and starts an engine on the devices in use now.
fn build(rate: u32, on_microphone: &OnMicrophone, playback: &Playback) -> Result<Engine, AudioError> {
    // AVFAudio reports some failures (a format it refuses, a device that vanished) by raising
    // an Objective-C exception. Caught here, such a failure becomes an ordinary error and the
    // caller can fall back to plain audio, or try again.
    let attempt = std::panic::AssertUnwindSafe(|| start_engine(rate, Arc::clone(on_microphone), playback));
    objc2::exception::catch(attempt).unwrap_or_else(|exception| {
        let reason = exception.map_or_else(|| "unknown".to_owned(), |exception| format!("{exception:?}"));
        Err(AudioError::Device(format!("the audio system raised an exception: {reason}")))
    })
}

/// Watches the engine and replaces it when the system has stopped it, which is what happens
/// when the microphone or the speaker changes.
fn spawn_watcher(
    rate: u32,
    on_microphone: OnMicrophone,
    playback: Playback,
    current: Arc<Mutex<Option<Engine>>>,
    is_running: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let mut plan = RestartPlan::default();
        let mut wait = WATCH_EVERY;
        // True from a restart until the new engine has been seen running at a later look.
        let mut is_unproven = false;
        // After the plan's last wait the tries go on, slowly: a headset may come back at any
        // time, and a session without audio is of no use.
        let next_wait = |plan: &mut RestartPlan| {
            plan.next_delay().unwrap_or_else(|| {
                tracing::error!("audio has not restarted after a device change; still trying");
                KEEP_TRYING_EVERY
            })
        };
        while is_running.load(Ordering::SeqCst) {
            std::thread::sleep(wait);
            wait = WATCH_EVERY;
            let mut current = current.lock().unwrap_or_else(PoisonError::into_inner);
            // Checked again under the lock: `VoiceIo` may have been dropped during the sleep.
            if !is_running.load(Ordering::SeqCst) {
                return;
            }
            if current.as_ref().is_some_and(Engine::is_running) {
                is_unproven = false;
                plan = RestartPlan::default();
                continue;
            }
            // The old engine is stopped first: two engines cannot share the devices.
            current.take();
            if std::mem::take(&mut is_unproven) {
                // The engine built last time was stopped again at once. Some devices change
                // their format when voice processing opens them; rebuilding twice a second
                // would only make noise, so this counts as a failed try.
                wait = next_wait(&mut plan);
                tracing::warn!(?wait, "restarted audio stopped again; waiting before another try");
                continue;
            }
            match build(rate, &on_microphone, &playback) {
                Ok(engine) => {
                    tracing::info!("audio restarted after a device change");
                    *current = Some(engine);
                    is_unproven = true;
                }
                Err(error) => {
                    wait = next_wait(&mut plan);
                    tracing::warn!(%error, ?wait, "audio did not restart; trying again");
                }
            }
        }
    });
}

fn start_engine(rate: u32, on_microphone: OnMicrophone, playback: &Playback) -> Result<Engine, AudioError> {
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
        let microphone_rate = input.outputFormatForBus(0).sampleRate();
        let speaker_format = output.inputFormatForBus(0);
        tracing::debug!(
            microphone_rate,
            microphone_channels = input.outputFormatForBus(0).channelCount(),
            speaker_rate = speaker_format.sampleRate(),
            speaker_channels = speaker_format.channelCount(),
            "voice processing formats"
        );
        if !microphone_rate.is_finite() || microphone_rate < 8000.0 {
            return Err(AudioError::NoInputDevice);
        }
        engine.connect_to_format(&player, &mixer, Some(&format));
        // Connected by hand in the speaker's own format: with voice processing on, the
        // connection the engine would make by itself can pick a format the speaker refuses.
        // The speaker path is connected by hand at the microphone's rate. Voice processing
        // runs both directions at one rate, and the engine refuses to start (error -10875)
        // when its own default connection uses the speaker's different rate.
        let matched = AVAudioFormat::initStandardFormatWithSampleRate_channels(
            AVAudioFormat::alloc(),
            microphone_rate,
            speaker_format.channelCount().max(1),
        )
        .ok_or_else(|| AudioError::Device("the speaker format is not supported".to_owned()))?;
        engine.connect_to_format(&mixer, &output, Some(&matched));
        // The tap runs on one audio thread at a time; the mutex only makes that explicit.
        let resampler = std::sync::Mutex::new(Resampler::new(microphone_rate as u32, rate));
        let tap = RcBlock::new(move |buffer: NonNull<AVAudioPCMBuffer>, _: NonNull<AVAudioTime>| {
            let samples = first_channel(buffer.as_ref());
            if let (Ok(mut resampler), Ok(on_microphone)) = (resampler.lock(), on_microphone.lock()) {
                on_microphone(to_pcm16(&resampler.process(&samples)));
            }
        });
        input.installTapOnBus_bufferSize_format_block(0, TAP_FRAMES, None, RcBlock::as_ptr(&tap));

        engine.prepare();
        engine.startAndReturnError().map_err(|error| system_error("starting the audio engine", &error))?;
        player.play();

        let is_alive = Arc::new(AtomicBool::new(true));
        let feeder = spawn_feeder(Feeder { player, format }, playback.clone(), rate, Arc::clone(&is_alive));
        Ok(Engine { engine, is_alive, feeder: Some(feeder) })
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
fn spawn_feeder(
    feeder: Feeder,
    playback: Playback,
    rate: u32,
    is_running: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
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
    })
}

/// A mono float buffer holding `samples`.
pub(crate) fn pcm_buffer(format: &AVAudioFormat, samples: &[f32]) -> Option<Retained<AVAudioPCMBuffer>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_feeder_waits_for_in_flight_iteration_before_teardown() {
        let is_alive = Arc::new(AtomicBool::new(true));
        let teardown_started = Arc::new(AtomicBool::new(false));
        let finished_before_teardown = Arc::new(AtomicBool::new(false));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();

        let mut feeder = Some(std::thread::spawn({
            let is_alive = Arc::clone(&is_alive);
            let teardown_started = Arc::clone(&teardown_started);
            let finished_before_teardown = Arc::clone(&finished_before_teardown);
            move || {
                while is_alive.load(Ordering::SeqCst) {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                    finished_before_teardown
                        .store(!teardown_started.load(Ordering::SeqCst), Ordering::SeqCst);
                }
            }
        }));

        entered_rx.recv().expect("feeder entered loop");
        let releaser = std::thread::spawn({
            let is_alive = Arc::clone(&is_alive);
            move || {
                while is_alive.load(Ordering::SeqCst) {
                    std::thread::yield_now();
                }
                std::thread::sleep(Duration::from_millis(15));
                let _ = release_tx.send(());
            }
        });

        stop_feeder(&is_alive, &mut feeder);
        teardown_started.store(true, Ordering::SeqCst);
        releaser.join().expect("releaser joined");

        assert!(!is_alive.load(Ordering::SeqCst));
        assert!(feeder.is_none());
        assert!(finished_before_teardown.load(Ordering::SeqCst));
    }
}
