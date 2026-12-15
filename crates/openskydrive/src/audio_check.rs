//! The `audio-check` subcommand: plays a short test sound and measures how much of it the
//! microphone hears, with and without echo cancellation.

use anyhow::Context;
use osd_engine::SAMPLE_RATE;
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Time for the devices and the echo canceller to settle before measuring.
const SETTLE: Duration = Duration::from_millis(1500);
/// How long the room is measured without the test sound.
const QUIET: Duration = Duration::from_millis(1000);
/// How long the test sound plays.
const SOUND: Duration = Duration::from_millis(4500);
/// The start of the sound that is not measured: the echo canceller needs it to adapt.
const ADAPT: Duration = Duration::from_millis(2500);
/// How far above the room the test sound must be, without cancellation, to be measurable.
const AUDIBLE_DB: f64 = 6.0;
/// Loudness of the test sound, where 1.0 is full scale.
const SOUND_LEVEL: f64 = 0.25;

/// Sum of squares and count of the microphone samples seen while measuring.
#[derive(Default)]
struct Meter {
    sum_of_squares: f64,
    count: u64,
}

/// What one run measured, in decibels relative to full scale.
struct Measurement {
    is_echo_cancelled: bool,
    quiet_db: f64,
    sound_db: f64,
}

/// Runs the check and prints the result.
///
/// # Errors
/// Returns an error when the microphone or the speaker cannot be opened.
pub fn run() -> anyhow::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "Playing a test sound twice. Keep the room quiet for about ten seconds.")?;
    let plain = measure(false)?;
    let cancelled = measure(true)?;
    for measurement in [&plain, &cancelled] {
        writeln!(
            out,
            "Echo cancellation {}: room {:.0} dB, during the sound {:.0} dB",
            if measurement.is_echo_cancelled { "on " } else { "off" },
            measurement.quiet_db,
            measurement.sound_db
        )?;
    }
    if !cancelled.is_echo_cancelled {
        writeln!(out, "Echo cancellation is not available on this Mac's current audio devices.")?;
        return Ok(());
    }
    if plain.sound_db - plain.quiet_db < AUDIBLE_DB {
        writeln!(
            out,
            "The microphone could not hear the test sound. Turn the volume up and run this again."
        )?;
        return Ok(());
    }
    writeln!(out, "{}", verdict(plain.sound_db, cancelled.sound_db, cancelled.quiet_db))?;
    Ok(())
}

/// One sentence on what the numbers mean for talking over the assistant.
fn verdict(plain_db: f64, cancelled_db: f64, cancelled_quiet_db: f64) -> String {
    let removed = plain_db - cancelled_db;
    let above_room = cancelled_db - cancelled_quiet_db;
    if above_room <= AUDIBLE_DB {
        format!("Echo cancellation removes {removed:.0} dB: the microphone barely hears the speaker.")
    } else {
        format!(
            "Echo cancellation removes {removed:.0} dB, but the speaker is still {above_room:.0} dB above the room. \
             Lower the volume or use headphones if the assistant interrupts itself."
        )
    }
}

fn measure(should_cancel_echo: bool) -> anyhow::Result<Measurement> {
    let meter = Arc::new(Mutex::new(Meter::default()));
    let sink = Arc::clone(&meter);
    let audio = osd_audio::start(SAMPLE_RATE, should_cancel_echo, move |samples| {
        if let Ok(mut meter) = sink.lock() {
            meter.sum_of_squares +=
                samples.iter().map(|sample| (f64::from(*sample) / 32_768.0).powi(2)).sum::<f64>();
            meter.count += samples.len() as u64;
        }
    })
    .context("could not start audio; check the Microphone permission")?;
    std::thread::sleep(SETTLE);
    take(&meter);
    std::thread::sleep(QUIET);
    let quiet_db = take(&meter);
    audio.playback().push(&test_sound());
    std::thread::sleep(ADAPT);
    take(&meter);
    std::thread::sleep(SOUND - ADAPT - Duration::from_millis(300));
    let sound_db = take(&meter);
    Ok(Measurement { is_echo_cancelled: audio.is_echo_cancelled(), quiet_db, sound_db })
}

/// The level measured since the last call, in decibels; the meter starts over.
fn take(meter: &Mutex<Meter>) -> f64 {
    let Ok(mut meter) = meter.lock() else { return f64::NEG_INFINITY };
    let level = decibels(meter.sum_of_squares, meter.count);
    *meter = Meter::default();
    level
}

/// Root-mean-square level in decibels relative to full scale, with a floor of -120.
fn decibels(sum_of_squares: f64, count: u64) -> f64 {
    if count == 0 {
        return -120.0;
    }
    let mean = sum_of_squares / count as f64;
    (10.0 * mean.max(1e-12).log10()).max(-120.0)
}

/// Noise shaped like speech: energy in the voice band, rising and falling a few times a
/// second the way syllables do. Echo cancellers are built for this, not for pure tones.
fn test_sound() -> Vec<i16> {
    let total = (f64::from(SAMPLE_RATE) * SOUND.as_secs_f64()) as usize;
    // A fixed seed: the same sound on every run.
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    let mut low = 0.0_f64;
    let mut high = 0.0_f64;
    (0..total)
        .map(|index| {
            // xorshift noise in -1..1.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let noise = (state >> 11) as f64 / (1_u64 << 52) as f64 - 1.0;
            // Two one-pole filters keep roughly 300 Hz to 3 kHz.
            low += 0.55 * (noise - low);
            high += 0.08 * (low - high);
            let band = low - high;
            let seconds = index as f64 / f64::from(SAMPLE_RATE);
            let syllable = 0.5 - 0.5 * (std::f64::consts::TAU * 3.0 * seconds).cos();
            (band * syllable * SOUND_LEVEL * 2.0).clamp(-1.0, 1.0)
        })
        .map(|sample| (sample * 32_767.0) as i16)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_are_in_decibels() {
        assert!((decibels(1.0, 1) - 0.0).abs() < 1e-9);
        assert!((decibels(0.25, 1) + 6.0206).abs() < 1e-3);
        assert!((decibels(0.0, 10) + 120.0).abs() < 1e-9);
        assert!((decibels(5.0, 0) + 120.0).abs() < 1e-9);
    }

    #[test]
    fn the_test_sound_has_the_expected_length_and_level() {
        let sound = test_sound();
        assert_eq!(sound.len(), (f64::from(SAMPLE_RATE) * SOUND.as_secs_f64()) as usize);
        let energy: f64 = sound.iter().map(|sample| (f64::from(*sample) / 32_768.0).powi(2)).sum();
        let level = decibels(energy, sound.len() as u64);
        assert!((-30.0..-10.0).contains(&level), "level {level}");
    }

    #[test]
    fn the_verdict_depends_on_what_is_left_above_the_room() {
        assert!(verdict(-20.0, -58.0, -60.0).contains("barely hears"));
        assert!(verdict(-20.0, -40.0, -60.0).contains("Lower the volume"));
    }

    #[test]
    fn silence_and_tiny_energy_hit_the_floor() {
        assert!((decibels(1e-20, 1) + 120.0).abs() < 1e-9);
        assert!((decibels(0.0, 1) + 120.0).abs() < 1e-9);
        assert!((decibels(-1.0, 4) + 120.0).abs() < 1e-9, "negative energy cannot give NaN");
    }

    #[test]
    fn decibels_use_the_mean_not_the_sum() {
        assert!((decibels(4.0, 4) - 0.0).abs() < 1e-9);
        assert!((decibels(1.0, 100) + 20.0).abs() < 1e-9);
    }

    #[test]
    fn decibels_are_never_nan_or_below_the_floor() {
        for (energy, count) in [(0.0, 0), (f64::MAX, 1), (1e-300, u64::MAX), (1.0, u64::MAX)] {
            let level = decibels(energy, count);
            assert!(!level.is_nan() && level >= -120.0, "{energy} {count} {level}");
        }
    }

    #[test]
    fn the_verdict_boundary_is_inclusive_at_the_audible_margin() {
        assert!(verdict(-20.0, -54.0, -60.0).contains("barely hears"), "exactly 6 dB above the room");
        assert!(verdict(-20.0, -53.9, -60.0).contains("Lower the volume"));
    }

    #[test]
    fn the_verdict_reports_the_removed_and_remaining_decibels_rounded() {
        let text = verdict(-20.0, -40.0, -60.0);
        assert!(text.contains("removes 20 dB"), "{text}");
        assert!(text.contains("still 20 dB above the room"), "{text}");
    }

    #[test]
    fn the_verdict_handles_a_cancelled_level_below_the_room() {
        assert!(verdict(-20.0, -70.0, -60.0).contains("barely hears"));
    }

    #[test]
    fn the_test_sound_stays_within_the_i16_range_and_is_not_silent() {
        let sound = test_sound();
        assert!(sound.iter().all(|sample| *sample >= -32_767), "no sample below -32767");
        assert!(sound.iter().any(|sample| sample.abs() > 1000));
        assert!(sound.iter().any(|sample| *sample > 0) && sound.iter().any(|sample| *sample < 0));
    }

    #[test]
    fn the_test_sound_is_the_same_on_every_run() {
        assert_eq!(test_sound(), test_sound());
    }

    #[test]
    fn the_test_sound_rises_and_falls_like_syllables() {
        let sound = test_sound();
        let rate = SAMPLE_RATE as usize;
        // The envelope is zero at the start of each third of a second and peaks in the middle.
        let window = rate / 60;
        let energy = |start: usize| -> f64 {
            sound[start..start + window].iter().map(|sample| f64::from(*sample).powi(2)).sum()
        };
        let trough = energy(0);
        let peak = energy(rate / 6 - window / 2);
        assert!(peak > trough * 10.0, "peak {peak} trough {trough}");
    }
}
