//! Capture of the primary display through ScreenCaptureKit.

use crate::display::{DisplayInfo, assign_indices};
use crate::{CaptureError, Frame, PixelLayout, Pixels, Region, TextLevel, picture_size, thumbnail};
use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImageCompressionFactor};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGDisplayBounds, CGGetActiveDisplayList, CGImage, CGMainDisplayID};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber};
use objc2_screen_capture_kit::{
    SCContentFilter, SCRunningApplication, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// How long to wait for macOS to answer a capture request.
const TIMEOUT: Duration = Duration::from_secs(5);
/// JPEG quality, 0 to 1. High enough to keep small interface text legible.
const JPEG_QUALITY: f64 = 0.7;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

/// True when this process may record the screen.
pub fn has_capture_permission() -> bool {
    // SAFETY: takes no arguments, has no preconditions and only reads system state.
    unsafe { CGPreflightScreenCaptureAccess() }
}

/// Lists all active displays in deterministic order: main display first (`index = 1`), then
/// remaining displays sorted left-to-right.
pub fn list_displays() -> Vec<DisplayInfo> {
    const MAX_DISPLAYS: u32 = 16;
    let mut ids = [0_u32; MAX_DISPLAYS as usize];
    let mut count = 0_u32;
    // SAFETY: `ids` has capacity for `MAX_DISPLAYS` `u32` values and `count` is a valid out-pointer.
    let status = unsafe { CGGetActiveDisplayList(MAX_DISPLAYS, ids.as_mut_ptr(), &mut count) };
    if status != objc2_core_graphics::CGError::Success || count == 0 {
        return Vec::new();
    }
    let main_id = CGMainDisplayID();
    let displays: Vec<DisplayInfo> = ids
        .into_iter()
        .take(count as usize)
        .map(|id| {
            let bounds = CGDisplayBounds(id);
            DisplayInfo {
                id,
                index: 0,
                is_main: id == main_id,
                x: bounds.origin.x,
                y: bounds.origin.y,
                width: bounds.size.width,
                height: bounds.size.height,
            }
        })
        .collect();
    assign_indices(displays)
}

/// Decides, from an app's bundle identifier, whether its windows are left out of pictures.
pub type HiddenApp = fn(&str) -> bool;

/// Lets a content filter cross to the thread that waits for a completion handler.
struct Handoff(Retained<SCContentFilter>);
// SAFETY: the filter is immutable, is created on the system's callback queue and is then owned
// by exactly one thread; nothing retains a second reference.
unsafe impl Send for Handoff {}

/// Takes pictures of a display. Windows that opt out of screen sharing, such as the
/// OpenSkyDrive overlay, do not appear in them, and neither do the windows of hidden apps.
pub struct ScreenCapturer {
    display_id: u32,
    configuration: Retained<SCStreamConfiguration>,
    is_hidden: HiddenApp,
    width: u32,
    height: u32,
    /// Screen points per picture pixel.
    points_per_pixel: f64,
}

impl ScreenCapturer {
    /// Prepares capture of the primary display, scaled to at most `max_width` pixels wide.
    /// Windows of apps for which `is_hidden` returns true are never captured.
    ///
    /// # Errors
    /// Returns an error when permission is missing or macOS reports no display.
    pub fn new(max_width: u32, is_hidden: HiddenApp) -> Result<Self, CaptureError> {
        Self::for_display(None, max_width, is_hidden)
    }

    /// Prepares capture of `display_id` (or the primary display when `None`), scaled to at most
    /// `max_width` pixels wide.
    ///
    /// # Errors
    /// Returns an error when permission is missing or macOS reports no matching display.
    pub fn for_display(
        display_id: Option<u32>,
        max_width: u32,
        is_hidden: HiddenApp,
    ) -> Result<Self, CaptureError> {
        if !has_capture_permission() {
            return Err(CaptureError::PermissionDenied);
        }
        let target_id = display_id.unwrap_or_else(|| CGMainDisplayID());
        let (_, resolved_id, display_width, display_height) = display_filter(Some(target_id), is_hidden)?;
        let (width, height) = picture_size(display_width, display_height, max_width);
        // SAFETY: plain property setters on a configuration object this function owns.
        let configuration = unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setWidth(width as usize);
            configuration.setHeight(height as usize);
            configuration.setShowsCursor(true);
            configuration
        };
        Ok(Self {
            display_id: resolved_id,
            configuration,
            is_hidden,
            width,
            height,
            points_per_pixel: display_width / f64::from(width),
        })
    }

    /// The `CGDirectDisplayID` this capturer watches.
    pub fn display_id(&self) -> u32 {
        self.display_id
    }

    /// Picture size in pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Takes one picture. Blocks until macOS returns it.
    ///
    /// The list of running apps is read again for every picture, so an app that should be
    /// hidden is left out even if it was opened after this capturer was created.
    ///
    /// # Errors
    /// Returns an error when macOS fails, does not answer in time, or encoding fails.
    pub fn capture(&self) -> Result<Frame, CaptureError> {
        self.capture_with(&self.configuration)
    }

    /// Takes one picture scaled to at most `max_width` pixels wide (for low-detail `watch`
    /// snapshots).
    ///
    /// # Errors
    /// As [`ScreenCapturer::capture`].
    pub fn capture_scaled(&self, max_width: u32) -> Result<Frame, CaptureError> {
        let display_width = f64::from(self.width) * self.points_per_pixel;
        let display_height = f64::from(self.height) * self.points_per_pixel;
        let (width, height) = picture_size(display_width, display_height, max_width);
        // SAFETY: plain property setters on a configuration object this function owns.
        let configuration = unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setWidth(width as usize);
            configuration.setHeight(height as usize);
            configuration.setShowsCursor(true);
            configuration
        };
        let (jpeg, thumbnail) = self.capture_image(&configuration, encode_jpeg)?;
        Ok(Frame { jpeg, width, height, thumbnail })
    }

    /// Takes an enlarged picture of `region` (in picture pixels). The result has the same
    /// pixel size as a full picture, so the region appears larger and sharper.
    ///
    /// `shows_cursor` draws the pointer in it: wanted for a zoom, unwanted when watching the
    /// region for changes, where the pointer moving or changing shape is not the content.
    ///
    /// # Errors
    /// As [`ScreenCapturer::capture`].
    pub fn capture_region(&self, region: Region, shows_cursor: bool) -> Result<Frame, CaptureError> {
        let scale = self.points_per_pixel;
        let source = CGRect {
            origin: CGPoint { x: region.left * scale, y: region.top * scale },
            size: CGSize {
                width: (region.right - region.left) * scale,
                height: (region.bottom - region.top) * scale,
            },
        };
        // SAFETY: plain property setters on a configuration object this function owns.
        let configuration = unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setSourceRect(source);
            configuration.setWidth(self.width as usize);
            configuration.setHeight(self.height as usize);
            configuration.setShowsCursor(shows_cursor);
            configuration
        };
        self.capture_with(&configuration)
    }

    /// Takes a picture of the screen area at `x`, `y` (`width` x `height` points from the
    /// top-left of the primary display), `out_width` pixels wide and as tall as the area's
    /// shape gives, without the pointer: a paused video frame to read and pin.
    ///
    /// # Errors
    /// As [`ScreenCapturer::capture`]; an empty or non-finite area is refused as a system error.
    pub fn capture_area(
        &self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        out_width: u32,
    ) -> Result<Frame, CaptureError> {
        let is_usable =
            [x, y, width, height].iter().all(|value| value.is_finite()) && width >= 1.0 && height >= 1.0;
        if !is_usable || out_width == 0 {
            return Err(CaptureError::System("the area to capture is empty".to_owned()));
        }
        let out_height = ((f64::from(out_width) * height / width).round() as u32).max(1);
        let source = CGRect { origin: CGPoint { x, y }, size: CGSize { width, height } };
        // SAFETY: plain property setters on a configuration object this function owns.
        let configuration = unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setSourceRect(source);
            configuration.setWidth(out_width as usize);
            configuration.setHeight(out_height as usize);
            configuration.setShowsCursor(false);
            configuration
        };
        let (jpeg, thumbnail) = self.capture_image(&configuration, encode_jpeg)?;
        Ok(Frame { jpeg, width: out_width, height: out_height, thumbnail })
    }

    /// Takes a full picture as raw pixels, for code that looks at it itself (such as
    /// finding a chess board), with the same apps left out as in [`Self::capture`].
    ///
    /// # Errors
    /// As [`ScreenCapturer::capture`].
    ///
    /// The pointer is left out: code that compares pictures must not see it move.
    pub fn capture_pixels(&self) -> Result<Pixels, CaptureError> {
        // SAFETY: plain property setters on a configuration object this function owns.
        let configuration = unsafe {
            let configuration = SCStreamConfiguration::new();
            configuration.setWidth(self.width as usize);
            configuration.setHeight(self.height as usize);
            configuration.setShowsCursor(false);
            configuration
        };
        self.capture_image(&configuration, raw_pixels)
    }

    fn capture_with(&self, configuration: &SCStreamConfiguration) -> Result<Frame, CaptureError> {
        let (jpeg, thumbnail) = self.capture_image(configuration, encode_jpeg)?;
        Ok(Frame { jpeg, width: self.width, height: self.height, thumbnail })
    }

    /// Takes one picture and turns it into `T` with `convert`, while the image is alive.
    fn capture_image<T: Send + 'static>(
        &self,
        configuration: &SCStreamConfiguration,
        convert: fn(&CGImage) -> Result<T, CaptureError>,
    ) -> Result<T, CaptureError> {
        let (filter, _, _, _) = display_filter(Some(self.display_id), self.is_hidden)?;
        let (sender, receiver) = mpsc::channel();
        let handler = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
            // SAFETY: ScreenCaptureKit passes either a valid image or null, and either a valid
            // error or null, both alive for the duration of this call.
            let result = match unsafe { (image.as_ref(), error.as_ref()) } {
                (Some(image), _) => convert(image),
                (None, Some(error)) => Err(CaptureError::System(error.localizedDescription().to_string())),
                (None, None) => Err(CaptureError::System("no picture was returned".to_owned())),
            };
            // The receiver is gone only if the caller already timed out.
            let _ = sender.send(result);
        });
        // SAFETY: the filter and configuration are valid objects owned here; the handler is a
        // heap block that ScreenCaptureKit copies and calls once.
        unsafe {
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                &filter,
                configuration,
                Some(&handler),
            );
        }
        receiver.recv_timeout(TIMEOUT).map_err(|_| CaptureError::TimedOut)?
    }
}

/// Finds `display_id` (or the primary display when `None`) and returns a filter for it,
/// without the hidden apps, together with its resolved display id and size in points.
fn display_filter(
    display_id: Option<u32>,
    is_hidden: HiddenApp,
) -> Result<(Retained<SCContentFilter>, u32, f64, f64), CaptureError> {
    let (sender, receiver) = mpsc::channel();
    let handler = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: as in `capture`: valid or null, alive for this call.
        let result = match unsafe { (content.as_ref(), error.as_ref()) } {
            (Some(content), _) => filter_for_display(content, display_id, is_hidden),
            (None, Some(error)) => Err(CaptureError::System(error.localizedDescription().to_string())),
            (None, None) => Err(CaptureError::NoDisplay),
        };
        let _ = sender.send(result.map(|(filter, id, width, height)| (Handoff(filter), id, width, height)));
    });
    // SAFETY: the handler is a heap block that ScreenCaptureKit copies and calls once.
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    let (filter, id, width, height) =
        receiver.recv_timeout(TIMEOUT).map_err(|_| CaptureError::TimedOut)??;
    Ok((filter.0, id, width, height))
}

fn filter_for_display(
    content: &SCShareableContent,
    requested_id: Option<u32>,
    is_hidden: HiddenApp,
) -> Result<(Retained<SCContentFilter>, u32, f64, f64), CaptureError> {
    let primary_id = CGMainDisplayID();
    let own_pid = std::process::id();
    // SAFETY: property reads and an initialiser on valid ScreenCaptureKit objects.
    unsafe {
        let displays = content.displays();
        let display = match requested_id {
            Some(wanted) => displays.iter().find(|display| display.displayID() == wanted),
            None => None,
        }
        .or_else(|| {
            if requested_id.is_some_and(|wanted| wanted != primary_id) {
                None
            } else {
                displays
                    .iter()
                    .find(|display| display.displayID() == primary_id)
                    .or_else(|| displays.firstObject())
            }
        })
        .ok_or(CaptureError::NoDisplay)?;
        let resolved_id = display.displayID();
        let hidden: Vec<Retained<SCRunningApplication>> = content
            .applications()
            .iter()
            // This process is always left out, whatever its bundle identifier: the model must
            // never see its own drawings, also when the app runs outside its bundle.
            .filter(|application| {
                u32::try_from(application.processID()).is_ok_and(|pid| pid == own_pid)
                    || is_hidden(&application.bundleIdentifier().to_string())
            })
            .collect();
        let filter = SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
            SCContentFilter::alloc(),
            &display,
            &NSArray::from_retained_slice(&hidden),
            &NSArray::new(),
        );
        Ok((filter, resolved_id, display.width() as f64, display.height() as f64))
    }
}

/// Encodes the picture as JPEG and builds its brightness map.
fn encode_jpeg(image: &CGImage) -> Result<(Vec<u8>, Vec<u8>), CaptureError> {
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    let cells = brightness_map(&bitmap);
    // SAFETY: the key is a valid AppKit constant and the value is the NSNumber it expects.
    let data = unsafe {
        let properties = NSDictionary::from_slices(
            &[NSImageCompressionFactor],
            &[AsRef::<AnyObject>::as_ref(&*NSNumber::new_f64(JPEG_QUALITY))],
        );
        bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &properties)
    };
    data.map(|data| (data.to_vec(), cells)).ok_or(CaptureError::Encoding)
}

/// The picture's coarse brightness map, or an empty one when the pixels cannot be read.
fn brightness_map(bitmap: &NSBitmapImageRep) -> Vec<u8> {
    let to_size = |value: isize| usize::try_from(value).unwrap_or(0);
    let layout = PixelLayout {
        width: to_size(bitmap.pixelsWide()),
        height: to_size(bitmap.pixelsHigh()),
        bytes_per_row: to_size(bitmap.bytesPerRow()),
        bytes_per_pixel: to_size(bitmap.bitsPerPixel()) / 8,
    };
    let data = bitmap.bitmapData();
    if data.is_null() || layout.height == 0 {
        return Vec::new();
    }
    let Some(len) = buffer_len(layout.bytes_per_row, layout.height) else {
        return Vec::new();
    };
    // SAFETY: `bitmapData` points to `bytesPerRow * pixelsHigh` bytes owned by the bitmap,
    // which outlives this borrow; `len` fits in `isize`, and `thumbnail` checks every other
    // dimension against it.
    let pixels = unsafe { std::slice::from_raw_parts(data, len) };
    thumbnail(pixels, layout)
}

/// The picture's pixels, copied out of the bitmap.
fn raw_pixels(image: &CGImage) -> Result<Pixels, CaptureError> {
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), image);
    let to_size = |value: isize| usize::try_from(value).unwrap_or(0);
    let layout = PixelLayout {
        width: to_size(bitmap.pixelsWide()),
        height: to_size(bitmap.pixelsHigh()),
        bytes_per_row: to_size(bitmap.bytesPerRow()),
        bytes_per_pixel: to_size(bitmap.bitsPerPixel()) / 8,
    };
    // Eight bits a sample is what the colours are read as.
    if bitmap.bitsPerSample() != 8 || layout.bytes_per_pixel < 3 || layout.height == 0 {
        return Err(CaptureError::Encoding);
    }
    let data = bitmap.bitmapData();
    let len = buffer_len(layout.bytes_per_row, layout.height).ok_or(CaptureError::Encoding)?;
    if data.is_null() {
        return Err(CaptureError::Encoding);
    }
    // SAFETY: as in `brightness_map`: `bitmapData` points to `bytesPerRow * pixelsHigh` bytes
    // owned by the bitmap, which outlives this borrow, and `len` fits in `isize`.
    let samples = unsafe { std::slice::from_raw_parts(data, len) };
    Ok(Pixels { layout, data: samples.to_vec() })
}

/// The text Vision reads in an encoded picture (`image`, a JPEG or PNG), one entry per line,
/// top to bottom, with each line's best candidate. Runs on the calling thread and blocks
/// until Vision is done; nothing leaves the Mac.
///
/// # Errors
/// Returns an error when Vision cannot read the picture.
pub fn recognize_text(image: &[u8]) -> Result<Vec<String>, CaptureError> {
    recognize_text_at(image, TextLevel::Accurate)
}

/// True once the accurate text reader has finished a read in this process, so its model is
/// loaded and a read costs about a tenth of a second.
static IS_ACCURATE_TEXT_READY: AtomicBool = AtomicBool::new(false);

/// True once [`TextLevel::Accurate`] reads are quick in this process; see
/// [`crate::quick_text_level`].
pub fn is_accurate_text_ready() -> bool {
    IS_ACCURATE_TEXT_READY.load(Ordering::SeqCst)
}

/// Loads the accurate text reader's model by reading a small made-up picture. The first
/// time in an app this compiles the model, which takes tens of seconds, so call it on a
/// thread of its own early in a session. Returns how long it took.
///
/// # Errors
/// Returns an error when Vision cannot read the picture.
pub fn warm_up_accurate_text() -> Result<std::time::Duration, CaptureError> {
    let started = std::time::Instant::now();
    recognize_text_at(&crate::warm_up_bmp(320, 96), TextLevel::Accurate)?;
    Ok(started.elapsed())
}

/// [`recognize_text`] at the given level. Runs on the calling thread and blocks until
/// Vision is done.
///
/// # Errors
/// Returns an error when Vision cannot read the picture.
pub fn recognize_text_at(image: &[u8], level: TextLevel) -> Result<Vec<String>, CaptureError> {
    Ok(recognize_text_lines_at(image, level)?.into_iter().map(|line| line.text).collect())
}

/// The lines Vision reads in `image`, with where each one is, in reading order. Runs on the
/// calling thread and blocks until Vision is done.
///
/// # Errors
/// Returns an error when Vision cannot read the picture.
pub fn recognize_text_lines_at(image: &[u8], level: TextLevel) -> Result<Vec<crate::TextLine>, CaptureError> {
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
    };
    let data = objc2_foundation::NSData::with_bytes(image);
    let handler = VNImageRequestHandler::initWithData_options(
        VNImageRequestHandler::alloc(),
        &data,
        &NSDictionary::new(),
    );
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(match level {
        TextLevel::Accurate => VNRequestTextRecognitionLevel::Accurate,
        TextLevel::Fast => VNRequestTextRecognitionLevel::Fast,
    });
    // Code, formulas and names on a slide are not words a dictionary would fix.
    request.setUsesLanguageCorrection(false);
    let as_request: &VNRequest = &request;
    let requests = NSArray::from_slice(&[as_request]);
    handler
        .performRequests_error(&requests)
        .map_err(|error| CaptureError::System(error.localizedDescription().to_string()))?;
    if level == TextLevel::Accurate {
        IS_ACCURATE_TEXT_READY.store(true, Ordering::SeqCst);
    }
    let Some(observations) = request.results() else { return Ok(Vec::new()) };
    let lines: Vec<crate::TextLine> = observations
        .iter()
        .filter_map(|observation| {
            let best = observation.topCandidates(1).firstObject()?;
            // SAFETY: reading the box of an observation Vision returned, on this thread.
            let bounds = unsafe { observation.boundingBox() };
            // Vision's boxes start at the bottom left, so a line's top is its highest y.
            Some(crate::TextLine {
                top: bounds.origin.y + bounds.size.height,
                left: bounds.origin.x,
                width: bounds.size.width,
                height: bounds.size.height,
                text: best.string().to_string(),
            })
        })
        .collect();
    Ok(crate::reading_order_lines(lines))
}

/// Total byte length of a bitmap buffer, or `None` when it exceeds `isize::MAX`.
fn buffer_len(bytes_per_row: usize, height: usize) -> Option<usize> {
    bytes_per_row.checked_mul(height).filter(|&len| len <= isize::MAX as usize)
}

#[cfg(test)]
mod tests {
    use super::buffer_len;

    #[test]
    fn buffer_len_rejects_overflow_and_sizes_past_isize_max() {
        let max_slice = isize::MAX as usize;
        assert_eq!(buffer_len(256, 40), Some(10_240));
        assert_eq!(buffer_len(max_slice, 1), Some(max_slice));
        assert_eq!(buffer_len(max_slice + 1, 1), None);
        assert_eq!(buffer_len(max_slice, 2), None);
        assert_eq!(buffer_len(usize::MAX, 2), None);
    }
}
