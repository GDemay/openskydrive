//! Screen capture: downscaled JPEG pictures of the primary display.
//!
//! The pure parts (picture sizing, skipping unchanged pictures) live here; the macOS capture
//! itself is in [`macos`].

#[cfg(target_os = "macos")]
pub mod macos;

use std::hash::{DefaultHasher, Hash, Hasher};

/// One picture of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// JPEG bytes.
    pub jpeg: Vec<u8>,
    /// Picture width in pixels.
    pub width: u32,
    /// Picture height in pixels.
    pub height: u32,
}

/// Why a capture failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CaptureError {
    /// Screen Recording permission is missing.
    #[error("Screen Recording permission is missing. Run `openskydrive doctor --request`.")]
    PermissionDenied,
    /// macOS reported no display to capture.
    #[error("There is no display to capture.")]
    NoDisplay,
    /// macOS did not answer in time.
    #[error("macOS did not return a picture in time.")]
    TimedOut,
    /// macOS returned an error.
    #[error("Screen capture failed: {0}")]
    System(String),
    /// The picture could not be encoded.
    #[error("The picture could not be encoded as JPEG.")]
    Encoding,
}

/// Smallest picture width accepted.
pub const MIN_PICTURE_WIDTH: u32 = 320;

/// The picture size for a display of `display_width` x `display_height` points: at most
/// `max_width` wide, never larger than the display, same aspect ratio, even dimensions.
pub fn picture_size(display_width: f64, display_height: f64, max_width: u32) -> (u32, u32) {
    if !(display_width.is_finite() && display_height.is_finite())
        || display_width < 1.0
        || display_height < 1.0
    {
        return (MIN_PICTURE_WIDTH, MIN_PICTURE_WIDTH);
    }
    let width = f64::from(max_width.max(MIN_PICTURE_WIDTH)).min(display_width);
    let height = width * display_height / display_width;
    (round_to_even(width), round_to_even(height))
}

fn round_to_even(value: f64) -> u32 {
    let rounded = value.round().max(2.0) as u32;
    rounded - rounded % 2
}

/// Remembers the last picture sent so unchanged pictures can be skipped.
#[derive(Debug, Default)]
pub struct ChangeDetector {
    last: Option<u64>,
}

impl ChangeDetector {
    /// True if `frame` differs from the previous frame given to this method.
    pub fn is_new(&mut self, frame: &Frame) -> bool {
        let mut hasher = DefaultHasher::new();
        frame.jpeg.hash(&mut hasher);
        let digest = hasher.finish();
        let is_new = self.last != Some(digest);
        self.last = Some(digest);
        is_new
    }

    /// Forgets the last picture, so the next one counts as new.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(bytes: &[u8]) -> Frame {
        Frame { jpeg: bytes.to_vec(), width: 2, height: 2 }
    }

    #[test]
    fn picture_keeps_aspect_and_is_capped() {
        assert_eq!(picture_size(1512.0, 982.0, 1280), (1280, 830));
        assert_eq!(picture_size(2560.0, 1440.0, 1280), (1280, 720));
    }

    #[test]
    fn picture_is_never_larger_than_the_display() {
        assert_eq!(picture_size(1024.0, 768.0, 4000), (1024, 768));
    }

    #[test]
    fn tiny_or_invalid_inputs_fall_back() {
        assert_eq!(picture_size(1512.0, 982.0, 10).0, MIN_PICTURE_WIDTH);
        assert_eq!(picture_size(f64::NAN, 982.0, 1280), (MIN_PICTURE_WIDTH, MIN_PICTURE_WIDTH));
        assert_eq!(picture_size(0.0, 0.0, 1280), (MIN_PICTURE_WIDTH, MIN_PICTURE_WIDTH));
    }

    #[test]
    fn unchanged_pictures_are_skipped() {
        let mut detector = ChangeDetector::default();
        assert!(detector.is_new(&frame(b"one")));
        assert!(!detector.is_new(&frame(b"one")));
        assert!(detector.is_new(&frame(b"two")));
        detector.reset();
        assert!(detector.is_new(&frame(b"two")));
    }
}
