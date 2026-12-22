//! Multi-frame screen observation (`watch SECONDS`): plans evenly spaced capture times,
//! deduplicates unchanged intermediate frames locally, and formats a concise timeline note.

use crate::{Frame, is_same_screen};
use std::time::Duration;

/// Maximum frames captured in one `watch` call (up to 3 intermediate low-detail frames plus
/// the final full-resolution frame).
pub const MAX_WATCH_FRAMES: usize = 4;

/// Maximum pixel width for intermediate watch frames (half of the default 1280px picture).
pub const INTERMEDIATE_MAX_WIDTH: u32 = 640;

/// Minimum supported watch span.
pub const MIN_WATCH_DURATION: Duration = Duration::from_secs(1);
/// Maximum supported watch span.
pub const MAX_WATCH_DURATION: Duration = Duration::from_secs(10);

/// One low-detail intermediate frame captured during a `watch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchSample {
    /// Encoded JPEG bytes.
    pub jpeg: Vec<u8>,
    /// Elapsed time since the watch started, in milliseconds.
    pub elapsed_ms: u64,
}

/// Completed observation from a `watch` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchOutcome {
    /// Chronological intermediate low-detail frames that showed visible change.
    pub intermediate: Vec<WatchSample>,
    /// Final full-resolution frame at the end of the watch.
    pub final_frame: Frame,
    /// Concise timeline summary for the model.
    pub note: String,
}

/// Planned sample timestamps for a `watch` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchPlan {
    /// Sample offsets from the start of the watch; the last entry is the final full frame.
    offsets: Vec<Duration>,
}

impl WatchPlan {
    /// Builds evenly spaced capture offsets for `duration` (clamped to 1..=10 s).
    pub fn new(duration: Duration) -> Self {
        let clamped = duration.clamp(MIN_WATCH_DURATION, MAX_WATCH_DURATION);
        let total_ms = u64::try_from(clamped.as_millis()).unwrap_or(10_000);
        let frames = if total_ms <= 1_500 {
            2
        } else if total_ms <= 2_500 {
            3
        } else {
            MAX_WATCH_FRAMES
        };
        let intervals = (frames - 1) as u64;
        let offsets = (0..frames)
            .map(|index| {
                let ms = (total_ms * index as u64) / intervals;
                Duration::from_millis(ms)
            })
            .collect();
        Self { offsets }
    }

    /// Offsets of intermediate low-detail frames (every offset except the final one).
    pub fn intermediate_offsets(&self) -> &[Duration] {
        &self.offsets[..self.offsets.len().saturating_sub(1)]
    }

    /// Offset of the final full-detail frame.
    pub fn final_offset(&self) -> Duration {
        self.offsets.last().copied().unwrap_or(MIN_WATCH_DURATION)
    }

    /// All offsets in chronological order.
    pub fn all_offsets(&self) -> &[Duration] {
        &self.offsets
    }
}

/// Collects watch frames and skips duplicate intermediate snapshots locally so the model does
/// not waste tokens on an unchanging screen.
#[derive(Debug)]
pub struct WatchRecorder {
    last_thumbnail: Vec<u8>,
    intermediate: Vec<WatchSample>,
    skipped_duplicates: usize,
}

impl WatchRecorder {
    /// Starts recording against `baseline_thumbnail` (the picture the model already has, or
    /// empty when unknown).
    pub fn new(baseline_thumbnail: &[u8]) -> Self {
        Self { last_thumbnail: baseline_thumbnail.to_vec(), intermediate: Vec::new(), skipped_duplicates: 0 }
    }

    /// Records an intermediate low-detail frame if it differs from the previous seen screen.
    /// Returns `true` when kept and `false` when deduplicated.
    pub fn record_intermediate(&mut self, elapsed: Duration, frame: Frame) -> bool {
        if !self.last_thumbnail.is_empty() && is_same_screen(&self.last_thumbnail, &frame.thumbnail) {
            self.skipped_duplicates += 1;
            return false;
        }
        if !frame.thumbnail.is_empty() {
            self.last_thumbnail = frame.thumbnail;
        }
        let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.intermediate.push(WatchSample { jpeg: frame.jpeg, elapsed_ms });
        true
    }

    /// Completes the watch with the final full-resolution frame and builds the model note.
    pub fn finish(self, elapsed: Duration, final_frame: Frame) -> WatchOutcome {
        let total_secs = elapsed.as_secs_f64();
        let kept = self.intermediate.len();
        let skipped = self.skipped_duplicates;
        let note = if kept == 0 {
            format!(
                "Watched the screen for {total_secs:.1} s: no visible intermediate change ({skipped} unchanged snapshot{} skipped); showing the current full screen at {total_secs:.1} s.",
                if skipped == 1 { "" } else { "s" }
            )
        } else {
            let times: Vec<String> = self
                .intermediate
                .iter()
                .map(|sample| format!("{:.1} s", sample.elapsed_ms as f64 / 1000.0))
                .collect();
            let skipped_part =
                if skipped > 0 { format!("; {skipped} unchanged skipped") } else { String::new() };
            format!(
                "Watched the screen for {total_secs:.1} s: captured {kept} earlier low-detail frame{} (at {}{skipped_part}) plus the current full screen at {total_secs:.1} s.",
                if kept == 1 { "" } else { "s" },
                times.join(", ")
            )
        };
        WatchOutcome { intermediate: self.intermediate, final_frame, note }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_frame(shade: u8, tag: u8) -> Frame {
        Frame { jpeg: vec![tag], width: 640, height: 400, thumbnail: vec![shade; 64] }
    }

    #[test]
    fn plan_schedules_up_to_four_evenly_spaced_frames() {
        let one = WatchPlan::new(Duration::from_secs(1));
        assert_eq!(one.all_offsets(), &[Duration::from_millis(0), Duration::from_millis(1000)]);

        let two = WatchPlan::new(Duration::from_secs(2));
        assert_eq!(
            two.all_offsets(),
            &[Duration::from_millis(0), Duration::from_millis(1000), Duration::from_millis(2000)]
        );

        let three = WatchPlan::new(Duration::from_secs(3));
        assert_eq!(
            three.all_offsets(),
            &[
                Duration::from_millis(0),
                Duration::from_millis(1000),
                Duration::from_millis(2000),
                Duration::from_millis(3000),
            ]
        );
        assert_eq!(three.intermediate_offsets().len(), 3);
        assert_eq!(three.final_offset(), Duration::from_secs(3));

        let ten = WatchPlan::new(Duration::from_secs(10));
        assert_eq!(ten.all_offsets().len(), MAX_WATCH_FRAMES);
        assert_eq!(ten.final_offset(), Duration::from_secs(10));
    }

    #[test]
    fn plan_clamps_out_of_range_durations() {
        assert_eq!(WatchPlan::new(Duration::from_millis(100)).final_offset(), MIN_WATCH_DURATION);
        assert_eq!(WatchPlan::new(Duration::from_secs(30)).final_offset(), MAX_WATCH_DURATION);
    }

    #[test]
    fn recorder_deduplicates_identical_intermediate_frames_and_summarizes() {
        let baseline = vec![100_u8; 64];
        let mut recorder = WatchRecorder::new(&baseline);
        // Same as baseline: skipped.
        assert!(!recorder.record_intermediate(Duration::from_millis(0), fake_frame(100, 1)));
        // Changed: kept.
        assert!(recorder.record_intermediate(Duration::from_millis(1000), fake_frame(200, 2)));
        // Same as previous kept frame: skipped.
        assert!(!recorder.record_intermediate(Duration::from_millis(2000), fake_frame(200, 3)));

        let outcome = recorder.finish(Duration::from_secs(3), fake_frame(220, 4));
        assert_eq!(outcome.intermediate.len(), 1);
        assert_eq!(outcome.intermediate[0].jpeg, vec![2]);
        assert_eq!(outcome.intermediate[0].elapsed_ms, 1000);
        assert_eq!(outcome.final_frame.jpeg, vec![4]);
        assert!(outcome.note.contains("captured 1 earlier low-detail frame"));
        assert!(outcome.note.contains("1.0 s"));
        assert!(outcome.note.contains("2 unchanged skipped"));
    }

    #[test]
    fn recorder_notes_when_screen_never_changed_during_watch() {
        let baseline = vec![50_u8; 64];
        let mut recorder = WatchRecorder::new(&baseline);
        assert!(!recorder.record_intermediate(Duration::from_millis(0), fake_frame(50, 1)));
        assert!(!recorder.record_intermediate(Duration::from_millis(1000), fake_frame(50, 2)));
        let outcome = recorder.finish(Duration::from_secs(2), fake_frame(50, 3));
        assert!(outcome.intermediate.is_empty());
        assert!(outcome.note.contains("no visible intermediate change"));
        assert!(outcome.note.contains("2 unchanged snapshots skipped"));
    }
}
