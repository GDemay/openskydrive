//! Speech to text on this Mac, through Apple's Speech framework with on-device recognition
//! required: the audio given here never leaves the machine.
//!
//! It exists for the wake phrase. While the assistant sleeps the microphone feeds only this
//! recogniser, and nothing is sent to the model's service.

use crate::voice_processing::pcm_buffer;
use crate::{AudioError, HeardWord, SpeechAccess, SpeechEnd, SpeechEvent};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_avf_audio::AVAudioFormat;
use objc2_foundation::{NSError, NSLocale, NSString};
use objc2_speech::{
    SFSpeechAudioBufferRecognitionRequest, SFSpeechRecognitionResult, SFSpeechRecognitionTask,
    SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Whether this app may recognise speech. Reading it never shows a prompt.
pub fn access() -> SpeechAccess {
    // SAFETY: a class method without arguments that only reads system state.
    let status = unsafe { SFSpeechRecognizer::authorizationStatus() };
    if status == SFSpeechRecognizerAuthorizationStatus::Authorized {
        SpeechAccess::Granted
    } else if status == SFSpeechRecognizerAuthorizationStatus::NotDetermined {
        SpeechAccess::NotAsked
    } else {
        SpeechAccess::Denied
    }
}

/// Asks macOS to show its Speech Recognition prompt. `on_answer` is called, on a thread of
/// the system's choosing, with whether access was given. The app's `Info.plist` must hold
/// `NSSpeechRecognitionUsageDescription`, or macOS ends the process.
pub fn request_access(on_answer: impl Fn(bool) + Send + 'static) {
    let answered = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
        on_answer(status == SFSpeechRecognizerAuthorizationStatus::Authorized);
    });
    // SAFETY: the block takes the status by value, as the method expects, and is copied by
    // the system before this call returns.
    unsafe { SFSpeechRecognizer::requestAuthorization(&answered) };
}

/// The language of the standard wake phrase. A phrase is matched by how its words sound in
/// its own language, so that is the language to listen in, whatever the system's is.
pub const STANDARD_LANGUAGE: &str = "en-US";

/// The languages to try, in order: the wanted one, then the system's own if it is another.
fn languages_to_try(wanted: &str, system: Option<&str>) -> Vec<String> {
    let mut languages = vec![wanted.to_owned()];
    if let Some(system) = system.filter(|system| !same_locale(system, wanted)) {
        languages.push(system.to_owned());
    }
    languages
}

/// True when two locale identifiers name the same language, ignoring ASCII case and whether
/// parts are separated by `-` or `_` (`NSLocale` uses `_`, while BCP 47 uses `-`).
fn same_locale(left: &str, right: &str) -> bool {
    let normalize = |byte: u8| if byte == b'_' { b'-' } else { byte.to_ascii_lowercase() };
    left.len() == right.len() && left.bytes().zip(right.bytes()).all(|(a, b)| normalize(a) == normalize(b))
}

/// A recogniser that works without the network, and the language it listens for: `wanted`
/// when this Mac has what that needs, otherwise the system's language. `None` when neither
/// can be used.
fn on_device_recogniser(wanted: &str) -> Option<(Retained<SFSpeechRecognizer>, String)> {
    let system = NSLocale::currentLocale().localeIdentifier().to_string();
    languages_to_try(wanted, Some(&system)).into_iter().find_map(|language| {
        let locale = NSLocale::localeWithLocaleIdentifier(&NSString::from_str(&language));
        // SAFETY: creating a recogniser and reading its properties have no preconditions; a
        // locale the framework does not know gives no recogniser, which is handled.
        let is_usable_recogniser = unsafe {
            SFSpeechRecognizer::initWithLocale(SFSpeechRecognizer::alloc(), &locale)
                .filter(|recogniser| recogniser.isAvailable() && recogniser.supportsOnDeviceRecognition())
        };
        is_usable_recogniser.map(|recogniser| (recogniser, language))
    })
}

/// The language in which speech can be recognised on this Mac without the network: `wanted`
/// if possible, otherwise the system's, otherwise none.
pub fn on_device_language(wanted: &str) -> Option<String> {
    on_device_recogniser(wanted).map(|(_, language)| language)
}

/// One recognition in progress: the request audio is appended to, and its task.
struct Session {
    request: Retained<SFSpeechAudioBufferRecognitionRequest>,
    task: Retained<SFSpeechRecognitionTask>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: ending the audio and cancelling are valid in any state of a task.
        unsafe {
            self.request.endAudio();
            self.task.cancel();
        }
    }
}

struct Inner {
    recogniser: Retained<SFSpeechRecognizer>,
    format: Retained<AVAudioFormat>,
    session: Option<Session>,
}
// SAFETY: these objects are only used under the mutex in `LocalSpeech`, one thread at a
// time. Appending audio to a request, and starting and cancelling tasks, are documented as
// callable from any thread.
unsafe impl Send for Inner {}

/// A running local recogniser. It stops when dropped.
pub struct LocalSpeech {
    inner: Arc<Mutex<Inner>>,
    rate: u32,
    /// Samples fed since the start, which gives every word a time on one clock even though
    /// each recognition counts from its own beginning.
    fed: Arc<AtomicU64>,
    /// Counts the recognitions started. A recognition that was replaced still reports its
    /// end, and that report must not look like the end of the one that replaced it.
    generation: Arc<AtomicU64>,
    on_event: Arc<dyn Fn(u64, SpeechEvent) + Send + Sync>,
}

impl LocalSpeech {
    /// Starts recognising audio that will be given to [`Self::feed`] as mono 16-bit samples
    /// at `rate`, in `language` (such as [`STANDARD_LANGUAGE`]) or, when this Mac cannot do
    /// that one, the system's. `on_event` is called on the main thread, so the app's main
    /// loop must run, with the number of the recognition the event belongs to (see
    /// [`Self::recognition`]). It is never called for a recognition that [`Self::restart`]
    /// replaced, but events already passed on may still be waiting in the caller's queue.
    ///
    /// # Errors
    /// Returns an error when access has not been given, or when this Mac cannot recognise
    /// speech in either language without the network.
    pub fn start(
        rate: u32,
        language: &str,
        on_event: impl Fn(u64, SpeechEvent) + Send + Sync + 'static,
    ) -> Result<Self, AudioError> {
        if access() != SpeechAccess::Granted {
            return Err(AudioError::Device("Speech Recognition permission is missing".to_owned()));
        }
        let (recogniser, language) = on_device_recogniser(language).ok_or_else(|| {
            AudioError::Device(
                "this Mac cannot recognise speech without the network; turn on Dictation in System Settings > Keyboard to download what it needs".to_owned(),
            )
        })?;
        tracing::info!(language, "local speech recognition");
        // SAFETY: a documented initialiser with a positive rate and one channel.
        let format = unsafe {
            AVAudioFormat::initStandardFormatWithSampleRate_channels(
                AVAudioFormat::alloc(),
                f64::from(rate),
                1,
            )
        }
        .ok_or_else(|| AudioError::Device("the speech format is not supported".to_owned()))?;
        let speech = Self {
            inner: Arc::new(Mutex::new(Inner { recogniser, format, session: None })),
            rate,
            fed: Arc::new(AtomicU64::new(0)),
            generation: Arc::new(AtomicU64::new(0)),
            on_event: Arc::new(on_event),
        };
        speech.restart();
        Ok(speech)
    }

    /// Ends the recognition in progress and begins a new one. The recogniser treats
    /// everything it hears as one utterance that grows without end, so the caller restarts
    /// it at a pause, and after [`SpeechEvent::Final`] or [`SpeechEvent::Ended`].
    pub fn restart(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = Arc::clone(&self.generation);
        // Advance the generation before ending the old recognition, matching `Drop`, so a
        // callback fired while the old task stops is ignored instead of looking live.
        let mine = generation.fetch_add(1, Ordering::SeqCst) + 1;
        // The old recognition is ended before the new one begins.
        inner.session = None;
        let began = audio_time(self.fed.load(Ordering::SeqCst), self.rate);
        let on_event = Arc::clone(&self.on_event);
        let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
            if generation.load(Ordering::SeqCst) != mine {
                return;
            }
            // SAFETY: the system passes either a valid object or null for each argument, and
            // keeps the objects alive for the duration of this call.
            let (result, error) = unsafe { (result.as_ref(), error.as_ref()) };
            if let Some(result) = result {
                let words = heard_words(result, began);
                // SAFETY: a property read on a valid result.
                let is_final = unsafe { result.isFinal() };
                on_event(
                    mine,
                    if is_final { SpeechEvent::Final(words) } else { SpeechEvent::Partial(words) },
                );
            }
            if let Some(error) = error {
                let end = speech_end(&error.domain().to_string(), error.code(), || {
                    error.localizedDescription().to_string()
                });
                on_event(mine, SpeechEvent::Ended(end));
            }
        });
        // SAFETY: a fresh request configured before use; the handler block is copied by the
        // system and has the argument types the method expects.
        let session = unsafe {
            let request = SFSpeechAudioBufferRecognitionRequest::new();
            request.setShouldReportPartialResults(true);
            // The whole point: audio heard while asleep must stay on this Mac.
            request.setRequiresOnDeviceRecognition(true);
            let task = inner.recogniser.recognitionTaskWithRequest_resultHandler(&request, &handler);
            Session { request, task }
        };
        inner.session = Some(session);
        mine
    }

    /// The number of the recognition in progress. Events carrying another number belong to
    /// one that was replaced.
    pub fn recognition(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Gives the recogniser more audio. Quick enough to call from an audio thread.
    pub fn feed(&self, samples: &[i16]) {
        let floats: Vec<f32> = samples.iter().map(|sample| f32::from(*sample) / 32_768.0).collect();
        // Counted even when the audio cannot be given to the recogniser, so word times stay
        // on the same clock as the audio kept elsewhere.
        self.fed.fetch_add(samples.len() as u64, Ordering::SeqCst);
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = &inner.session else { return };
        let Some(buffer) = pcm_buffer(&inner.format, &floats) else { return };
        // SAFETY: a valid buffer in the format the request was told to expect; the request
        // copies what it needs.
        unsafe { session.request.appendAudioPCMBuffer(&buffer) };
    }
}

impl Drop for LocalSpeech {
    fn drop(&mut self) {
        // The last recognition is cancelled when `inner` goes; its end is nobody's business.
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

/// The words of a result, each with the time it was said on the recogniser's own clock.
fn heard_words(result: &SFSpeechRecognitionResult, began: Duration) -> Vec<HeardWord> {
    // SAFETY: property reads on a valid result and on the objects it returns.
    unsafe {
        result
            .bestTranscription()
            .segments()
            .to_vec()
            .iter()
            .map(|segment| HeardWord {
                text: segment.substring().to_string(),
                at: word_time(began, segment.timestamp()),
            })
            .collect()
    }
}

/// The error domain of the on-device speech service.
const LOCAL_SPEECH_DOMAIN: &str = "kLSRErrorDomain";
/// The code it gives when Siri and Dictation are turned off in System Settings (seen on
/// macOS 27 as "Siri and Dictation are disabled").
const DICTATION_OFF_CODE: isize = 201;

/// Why a recognition ended, from the error the system gave. `description` is only read
/// when the cause is not one this app knows.
fn speech_end(domain: &str, code: isize, description: impl FnOnce() -> String) -> SpeechEnd {
    if domain == LOCAL_SPEECH_DOMAIN && code == DICTATION_OFF_CODE {
        SpeechEnd::DictationOff
    } else {
        SpeechEnd::Other(format!("{} ({domain} {code})", description()))
    }
}

/// How much audio `samples` samples at `rate` are.
fn audio_time(samples: u64, rate: u32) -> Duration {
    let rate = u64::from(rate.max(1));
    let (secs, rem) = (samples / rate, u128::from(samples % rate));
    let nanos = (rem * 1_000_000_000 + u128::from(rate) / 2) / u128::from(rate);
    if nanos >= 1_000_000_000 {
        Duration::new(secs.saturating_add(1), 0)
    } else {
        Duration::new(secs, nanos as u32)
    }
}

/// When a word was said on the recogniser's clock: `began` is when its recognition started,
/// `offset_seconds` what the system reports from there. A value that is not a time (negative,
/// not a number) counts as the start.
fn word_time(began: Duration, offset_seconds: f64) -> Duration {
    began.saturating_add(Duration::try_from_secs_f64(offset_seconds).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_time_follows_the_samples_fed() {
        assert_eq!(audio_time(0, 24_000), Duration::ZERO);
        assert_eq!(audio_time(24_000, 24_000), Duration::from_secs(1));
        assert_eq!(audio_time(36_000, 24_000), Duration::from_millis(1500));
        assert_eq!(audio_time(10, 0), Duration::from_secs(10), "a zero rate must not divide by zero");
    }

    #[test]
    fn audio_time_does_not_overflow_at_low_rates_and_maximum_count() {
        assert_eq!(audio_time(u64::MAX, 0), Duration::from_secs(u64::MAX));
        assert_eq!(audio_time(u64::MAX, 1), Duration::from_secs(u64::MAX));
        assert_eq!(audio_time(2, 3), Duration::new(0, 666_666_667));
        assert_eq!(audio_time(1_999_999_999, 2_000_000_000), Duration::from_secs(1));
    }

    #[test]
    fn dictation_switched_off_is_recognised_by_its_domain_and_code() {
        assert_eq!(speech_end("kLSRErrorDomain", 201, || unreachable!()), SpeechEnd::DictationOff);
    }

    #[test]
    fn any_other_end_keeps_the_systems_reason_with_its_domain_and_code() {
        let text = || "No speech detected".to_owned();
        assert_eq!(
            speech_end("kAFAssistantErrorDomain", 1110, text),
            SpeechEnd::Other("No speech detected (kAFAssistantErrorDomain 1110)".to_owned())
        );
        // The same code in another domain, or another code in the same one, is not Dictation.
        assert!(matches!(speech_end("kAFAssistantErrorDomain", 201, text), SpeechEnd::Other(_)));
        assert!(matches!(speech_end("kLSRErrorDomain", 200, text), SpeechEnd::Other(_)));
    }

    #[test]
    fn a_domain_or_code_that_only_looks_like_dictation_off_is_not_it() {
        let text = || "refused".to_owned();
        for (domain, code) in [
            ("klsrerrordomain", 201),
            ("kLSRErrorDomain ", 201),
            ("", 201),
            ("kLSRErrorDomain", 2_010),
            ("kLSRErrorDomain", -201),
            ("kLSRErrorDomain", 0),
            ("kLSRErrorDomain", isize::MAX),
        ] {
            assert_eq!(
                speech_end(domain, code, text),
                SpeechEnd::Other(format!("refused ({domain} {code})")),
                "{domain:?} {code}"
            );
        }
    }

    #[test]
    fn an_end_with_no_reason_text_still_names_its_domain_and_code() {
        assert_eq!(
            speech_end("kAFAssistantErrorDomain", -1, String::new),
            SpeechEnd::Other(" (kAFAssistantErrorDomain -1)".to_owned())
        );
    }

    #[test]
    fn the_reason_text_is_asked_for_only_when_the_cause_is_not_dictation_being_off() {
        let mut times_asked = 0_u32;
        let _ = speech_end("kLSRErrorDomain", 201, || {
            times_asked += 1;
            String::new()
        });
        assert_eq!(times_asked, 0, "the system's text is not read for a known cause");
        let _ = speech_end("kLSRErrorDomain", 1, || {
            times_asked += 1;
            String::new()
        });
        assert_eq!(times_asked, 1);
    }

    #[test]
    fn a_word_is_timed_from_the_start_of_its_recognition() {
        let began = Duration::from_secs(60);
        assert_eq!(word_time(began, 1.25), Duration::from_millis(61_250));
        assert_eq!(word_time(began, 0.0), began);
    }

    #[test]
    fn an_offset_that_is_not_a_time_counts_as_the_start() {
        let began = Duration::from_secs(5);
        for offset in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e300] {
            assert_eq!(word_time(began, offset), began, "{offset}");
        }
    }

    #[test]
    fn the_wanted_language_is_tried_before_the_systems() {
        assert_eq!(languages_to_try("en-US", Some("fr-FR")), ["en-US", "fr-FR"]);
        assert_eq!(languages_to_try("en-US", None), ["en-US"]);
    }

    #[test]
    fn a_system_language_equal_to_the_wanted_one_is_tried_once() {
        assert_eq!(languages_to_try("en-US", Some("en-US")), ["en-US"]);
        assert_eq!(languages_to_try("en-US", Some("EN-us")), ["en-US"]);
        assert_eq!(languages_to_try("en-US", Some("en_US")), ["en-US"]);
        assert_eq!(languages_to_try("en-US", Some("EN_us")), ["en-US"]);
        assert_eq!(languages_to_try("en-US", Some("fr_FR")), ["en-US", "fr_FR"]);
    }

    #[test]
    fn reading_the_permission_never_asks_for_it() {
        // Only checks that the call returns; the answer depends on the machine.
        let _ = access();
    }
}
