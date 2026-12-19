//! Streaming sample-rate conversion by linear interpolation.
//!
//! Linear interpolation is enough for speech at these rates and adds no delay, which matters
//! more here than the last bit of fidelity.

/// Converts a mono stream from one sample rate to another, one chunk at a time.
#[derive(Debug, Clone)]
pub struct Resampler {
    /// Input samples advanced per output sample.
    step: f64,
    /// Position of the next output sample, measured from `previous` (0 = at `previous`).
    position: f64,
    /// The last input sample of the previous chunk.
    previous: Option<f32>,
}

impl Resampler {
    /// Creates a converter. A zero rate is treated as 1 so the converter never divides by zero.
    pub fn new(from_rate: u32, to_rate: u32) -> Self {
        Self { step: f64::from(from_rate.max(1)) / f64::from(to_rate.max(1)), position: 0.0, previous: None }
    }

    /// Forgets the stream so far, for when playback is cut off.
    pub fn reset(&mut self) {
        self.position = 0.0;
        self.previous = None;
    }

    /// Converts the next chunk. Chunk boundaries do not affect the result.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        let Some(&first) = input.first() else {
            return Vec::new();
        };
        if self.step == 1.0 {
            self.position = 1.0;
            self.previous = input.last().copied();
            return input.to_vec();
        }
        // Index 0 is the sample carried over from the previous chunk; on the very first chunk
        // there is none, so the stream starts at its first sample.
        let carried = self.previous.unwrap_or(first);
        let sample_at = |index: usize| if index == 0 { carried } else { input[index - 1] };
        if self.previous.is_none() {
            self.position = 1.0;
        }
        let mut output = Vec::with_capacity(((input.len() as f64 / self.step) as usize).saturating_add(2));
        while self.position <= input.len() as f64 {
            let index = self.position.floor() as usize;
            let fraction = (self.position - index as f64) as f32;
            let left = sample_at(index);
            let right = if index < input.len() { sample_at(index + 1) } else { left };
            output.push(left + (right - left) * fraction);
            self.position += self.step;
        }
        self.position -= input.len() as f64;
        self.previous = input.last().copied();
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(length: usize) -> Vec<f32> {
        (0..length).map(|index| index as f32).collect()
    }

    #[test]
    fn same_rate_passes_through() {
        let mut resampler = Resampler::new(24_000, 24_000);
        assert_eq!(resampler.process(&[0.1, 0.2, 0.3]), vec![0.1, 0.2, 0.3]);
        assert_eq!(resampler.process(&[0.4]), vec![0.4]);
    }

    #[test]
    fn same_rate_passes_through_without_nan_from_neighbors() {
        let mut resampler = Resampler::new(24_000, 24_000);
        let output = resampler.process(&[0.5, f32::INFINITY, f32::NAN, 0.25]);
        assert_eq!((output[0], output[3]), (0.5, 0.25));
        assert!(output[1].is_infinite() && output[2].is_nan());
        assert!(resampler.process(&[]).is_empty());
        assert_eq!(resampler.process(&[0.75]), vec![0.75]);
    }

    #[test]
    fn halving_the_rate_keeps_every_other_sample() {
        let mut resampler = Resampler::new(48_000, 24_000);
        assert_eq!(resampler.process(&ramp(8)), vec![0.0, 2.0, 4.0, 6.0]);
    }

    #[test]
    fn doubling_the_rate_interpolates() {
        let mut resampler = Resampler::new(24_000, 48_000);
        let output = resampler.process(&[0.0, 1.0, 2.0]);
        assert_eq!(output, vec![0.0, 0.5, 1.0, 1.5, 2.0]);
    }

    #[test]
    fn chunking_does_not_change_the_result() {
        let input = ramp(441);
        let mut whole = Resampler::new(44_100, 24_000);
        let expected = whole.process(&input);
        let mut chunked = Resampler::new(44_100, 24_000);
        let actual: Vec<f32> = input.chunks(37).flat_map(|chunk| chunked.process(chunk)).collect();
        assert_eq!(actual.len(), expected.len());
        assert!(actual.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 1e-3));
        assert!((239..=241).contains(&expected.len()));
    }

    #[test]
    fn empty_input_and_reset() {
        let mut resampler = Resampler::new(48_000, 24_000);
        assert!(resampler.process(&[]).is_empty());
        resampler.process(&ramp(5));
        resampler.reset();
        assert_eq!(resampler.process(&[7.0, 8.0]), vec![7.0]);
    }

    #[test]
    fn output_length_tracks_the_rate_ratio_over_many_chunks() {
        let chunk_sizes = [1_usize, 7, 160, 441, 480, 1_000, 3, 4_096];
        for (from, to) in [(44_100_u32, 24_000_u32), (48_000, 24_000), (16_000, 24_000), (24_000, 48_000)] {
            let mut resampler = Resampler::new(from, to);
            let mut input_len = 0_usize;
            let mut output_len = 0_usize;
            for round in 0..400 {
                let size = chunk_sizes[round % chunk_sizes.len()];
                let chunk = ramp(size);
                input_len += size;
                output_len += resampler.process(&chunk).len();
                let ideal = input_len as f64 * f64::from(to) / f64::from(from);
                // The newest output sample needs the next input sample, so an upsampler may
                // trail the ideal count by up to one input interval (`to / from` samples) plus
                // one for a float rounding edge. It never runs ahead or drifts.
                let tolerance = 1.0 + (f64::from(to) / f64::from(from)).max(1.0);
                assert!(
                    (output_len as f64 - ideal).abs() <= tolerance && output_len as f64 <= ideal + 1.0,
                    "{from}->{to} after {input_len} samples: got {output_len}, ideal {ideal}"
                );
            }
        }
    }

    #[test]
    fn upsampled_ramp_stays_monotonic_across_chunks() {
        let mut resampler = Resampler::new(16_000, 24_000);
        let input = ramp(300);
        let output: Vec<f32> = input.chunks(11).flat_map(|chunk| resampler.process(chunk)).collect();
        assert!(output.windows(2).all(|pair| pair[1] >= pair[0]));
        assert!(output.iter().all(|sample| (0.0..=299.0).contains(sample)));
    }

    #[test]
    fn zero_rates_do_not_panic() {
        let mut resampler = Resampler::new(0, 0);
        assert_eq!(resampler.process(&[1.0, 2.0]), vec![1.0, 2.0]);
        let mut resampler = Resampler::new(24_000, 0);
        assert!(resampler.process(&ramp(4)).len() <= 1);
    }
}
