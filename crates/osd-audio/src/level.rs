//! How loud a piece of sound is, on a scale the cursor can show.

/// The quietest sound that shows at all, in decibels below full scale.
const QUIET_DB: f32 = -50.0;
/// The sound that shows as loudest, in decibels below full scale.
const LOUD_DB: f32 = -10.0;

/// How loud `samples` (from -1 to 1) are, from 0 for silence to 1 for loud speech. The
/// scale follows decibels, so a quiet voice still shows.
pub fn loudness(samples: &[f32]) -> f32 {
    loudness_of(samples.iter().copied())
}

/// As [`loudness`], for 16-bit samples.
pub fn loudness_pcm16(samples: &[i16]) -> f32 {
    loudness_of(samples.iter().map(|sample| f32::from(*sample) / 32_768.0))
}

/// As [`loudness`], without collecting the samples first: the speaker's callback runs on
/// the audio thread, which must not allocate.
pub(crate) fn loudness_of(samples: impl Iterator<Item = f32>) -> f32 {
    let (sum, count) =
        samples.filter(|sample| sample.is_finite()).fold((0.0_f64, 0_usize), |(sum, count), sample| {
            (sum + f64::from(sample) * f64::from(sample), count + 1)
        });
    if count == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let rms = (sum / count as f64).sqrt() as f32;
    if rms <= 0.0 {
        return 0.0;
    }
    ((20.0 * rms.log10() - QUIET_DB) / (LOUD_DB - QUIET_DB)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_and_nothing_are_zero() {
        assert_eq!(loudness(&[]), 0.0);
        assert_eq!(loudness(&[0.0; 480]), 0.0);
        assert_eq!(loudness_pcm16(&[0; 480]), 0.0);
        assert_eq!(loudness(&[f32::NAN, f32::INFINITY]), 0.0);
    }

    #[test]
    fn a_full_scale_sound_is_loudest_and_a_whisper_is_low() {
        assert_eq!(loudness(&[1.0, -1.0, 1.0, -1.0]), 1.0);
        assert_eq!(loudness_pcm16(&[i16::MAX, i16::MIN]), 1.0);
        // -40 dB: a quarter of the way up.
        let quiet = loudness(&[0.01, -0.01, 0.01, -0.01]);
        assert!((quiet - 0.25).abs() < 1e-4, "{quiet}");
        // Below -50 dB nothing shows.
        assert_eq!(loudness(&[0.001, -0.001]), 0.0);
    }

    #[test]
    fn louder_sound_never_shows_as_quieter() {
        let mut previous = 0.0;
        for step in 1..=1000 {
            let amplitude = step as f32 / 1000.0;
            let level = loudness(&[amplitude, -amplitude]);
            assert!((0.0..=1.0).contains(&level));
            assert!(level >= previous, "{amplitude}");
            previous = level;
        }
    }

    #[test]
    fn broken_samples_are_left_out() {
        assert_eq!(loudness(&[f32::NAN, 1.0, -1.0]), 1.0);
    }

    #[test]
    fn pcm16_and_float_agree_on_the_same_signal() {
        let float = loudness(&[0.25, -0.25, 0.25, -0.25]);
        let pcm = loudness_pcm16(&[8_192, -8_192, 8_192, -8_192]);
        assert!((float - pcm).abs() < 1e-5, "{float} {pcm}");
    }

    #[test]
    fn out_of_range_samples_stay_within_the_scale() {
        assert_eq!(loudness(&[100.0, -100.0]), 1.0);
        assert_eq!(loudness(&[f32::MAX, f32::MIN]), 1.0);
        assert_eq!(loudness(&[f32::MIN_POSITIVE]), 0.0);
    }

    #[test]
    fn loudness_of_accepts_any_iterator_and_ignores_broken_samples() {
        assert_eq!(loudness_of(std::iter::empty()), 0.0);
        assert_eq!(loudness_of([f32::NEG_INFINITY, f32::NAN].into_iter()), 0.0);
        assert_eq!(loudness_of(std::iter::repeat_n(1.0_f32, 10)), 1.0);
        assert_eq!(loudness_of([0.5_f32, f32::NAN, 0.5].into_iter()), loudness(&[0.5, 0.5]));
    }
}
