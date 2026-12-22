//! Screen capture: downscaled JPEG pictures of the primary display.
//!
//! The pure parts (picture sizing, skipping unchanged pictures) live here; the macOS capture
//! itself is in [`macos`].

pub mod display;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod watch;

use std::time::Duration;

/// One picture of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// JPEG bytes.
    pub jpeg: Vec<u8>,
    /// Picture width in pixels.
    pub width: u32,
    /// Picture height in pixels.
    pub height: u32,
    /// A coarse brightness map of the picture ([`THUMBNAIL_COLUMNS`] x [`THUMBNAIL_ROWS`]),
    /// used to tell whether the screen changed. Empty when it could not be computed.
    pub thumbnail: Vec<u8>,
}

/// Columns in a frame's thumbnail.
pub const THUMBNAIL_COLUMNS: usize = 64;
/// Rows in a frame's thumbnail.
pub const THUMBNAIL_ROWS: usize = 40;
/// How much a thumbnail cell's brightness must move to count as changed.
const CELL_THRESHOLD: u8 = 16;
/// The share of cells that must change for the screen to count as changed. A blinking text
/// cursor or a ticking clock stays below this; a new window or dialog does not.
const CHANGED_SHARE: f64 = 0.015;

/// A picture's raw pixels, as [`PixelLayout`] describes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    /// How the samples are laid out.
    pub layout: PixelLayout,
    /// The samples, `layout.bytes_per_row * layout.height` bytes.
    pub data: Vec<u8>,
}

/// Layout of raw pixel data, as rows of packed samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelLayout {
    /// Pixels per row.
    pub width: usize,
    /// Number of rows.
    pub height: usize,
    /// Bytes from the start of one row to the start of the next.
    pub bytes_per_row: usize,
    /// Bytes per pixel; the first three are taken as colour.
    pub bytes_per_pixel: usize,
}

/// Builds a coarse brightness map from raw pixels: each cell is the average of a few pixels
/// spread over its part of the picture. Returns an empty map when the layout does not fit
/// the data.
pub fn thumbnail(pixels: &[u8], layout: PixelLayout) -> Vec<u8> {
    let PixelLayout { width, height, bytes_per_row, bytes_per_pixel } = layout;
    let Some(row_bytes) = width.checked_mul(bytes_per_pixel) else {
        return Vec::new();
    };
    let Some(required) = height
        .checked_sub(1)
        .and_then(|rows| bytes_per_row.checked_mul(rows))
        .and_then(|prior| prior.checked_add(row_bytes))
    else {
        return Vec::new();
    };
    if width < THUMBNAIL_COLUMNS
        || height < THUMBNAIL_ROWS
        || bytes_per_pixel == 0
        || bytes_per_row < row_bytes
        || pixels.len() < required
    {
        return Vec::new();
    }
    let colour_bytes = bytes_per_pixel.min(3);
    let mut cells = Vec::with_capacity(THUMBNAIL_COLUMNS * THUMBNAIL_ROWS);
    for row in 0..THUMBNAIL_ROWS {
        for column in 0..THUMBNAIL_COLUMNS {
            let mut total = 0_usize;
            // A 3 x 3 spread of sample points inside the cell.
            for step_y in 0..3 {
                for step_x in 0..3 {
                    let x = sample_coord(column, step_x, width, THUMBNAIL_COLUMNS);
                    let y = sample_coord(row, step_y, height, THUMBNAIL_ROWS);
                    let start = y * bytes_per_row + x * bytes_per_pixel;
                    let pixel = &pixels[start..start + colour_bytes];
                    total += pixel.iter().map(|sample| usize::from(*sample)).sum::<usize>() / colour_bytes;
                }
            }
            cells.push((total / 9) as u8);
        }
    }
    cells
}

/// Pixel index of one sample inside `cell` without overflowing `usize` on wide dimensions.
fn sample_coord(cell: usize, step: usize, size: usize, cells: usize) -> usize {
    ((cell * 6 + 1 + step * 2) as u128 * size as u128 / (cells * 6) as u128) as usize
}

/// True when two thumbnails differ enough to call the screen changed. Thumbnails of
/// different sizes, or empty ones, always count as changed.
pub fn has_changed(before: &[u8], after: &[u8]) -> bool {
    if before.is_empty() || before.len() != after.len() {
        return true;
    }
    let changed = before.iter().zip(after).filter(|(old, new)| old.abs_diff(**new) > CELL_THRESHOLD).count();
    changed as f64 >= before.len() as f64 * CHANGED_SHARE
}

/// True when two thumbnails show the same screen: no cell differs by more than a blinking
/// caret or a ticking clock would cause. Stricter than "not [`has_changed`]", which lets a
/// small change through. Thumbnails of different sizes, or empty ones, are never the same.
pub fn is_same_screen(before: &[u8], after: &[u8]) -> bool {
    !before.is_empty()
        && before.len() == after.len()
        && before.iter().zip(after).all(|(old, new)| old.abs_diff(*new) <= CELL_THRESHOLD)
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

/// A rectangle in picture pixels: left, top, right, bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    /// Left edge.
    pub left: f64,
    /// Top edge.
    pub top: f64,
    /// Right edge.
    pub right: f64,
    /// Bottom edge.
    pub bottom: f64,
}

/// How many times larger a zoomed picture shows its area.
pub const ZOOM_FACTOR: f64 = 3.0;

/// The part of a `width` x `height` picture shown when zooming in on `(x, y)`: one
/// [`ZOOM_FACTOR`]th of each side, centred on the point and moved to stay inside the picture.
pub fn zoom_region(x: f64, y: f64, width: f64, height: f64) -> Region {
    let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
    let height = if height.is_finite() { height.max(0.0) } else { 0.0 };
    let (region_width, region_height) = (width / ZOOM_FACTOR, height / ZOOM_FACTOR);
    // A point that is not a number is read as the picture's centre; an infinite one is
    // clamped to the nearest edge like any other point outside the picture.
    let x = if x.is_nan() { width / 2.0 } else { x };
    let y = if y.is_nan() { height / 2.0 } else { y };
    let left = (x - region_width / 2.0).clamp(0.0, (width - region_width).max(0.0));
    let top = (y - region_height / 2.0).clamp(0.0, (height - region_height).max(0.0));
    Region { left, top, right: left + region_width, bottom: top + region_height }
}

/// A line of text read off a picture, with where it is in the recogniser's coordinates:
/// fractions of the picture from its bottom left, so a higher `top` is nearer the top.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    /// The line's top edge, from 0 (bottom) to 1 (top).
    pub top: f64,
    /// The line's left edge, from 0 to 1.
    pub left: f64,
    /// The line's width, as a fraction of the picture's width.
    pub width: f64,
    /// The line's height, as a fraction of the picture's height.
    pub height: f64,
    /// What it says.
    pub text: String,
}

/// Where a line of text is on its picture, in fractions of the picture from its top-left
/// corner, as a board's marks are placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextBox {
    /// The left edge, from 0 to 1.
    pub x: f64,
    /// The top edge, from 0 (top) to 1.
    pub y: f64,
    /// The width, from 0 to 1.
    pub width: f64,
    /// The height, from 0 to 1.
    pub height: f64,
}

impl TextLine {
    /// The line's box measured from the top-left, kept inside the picture, or `None` when
    /// the recogniser gave something that is not a finite box.
    pub fn top_left_box(&self) -> Option<TextBox> {
        let numbers = [self.top, self.left, self.width, self.height];
        if !numbers.iter().all(|n| n.is_finite()) || self.width < 0.0 || self.height < 0.0 {
            return None;
        }
        let left = self.left.clamp(0.0, 1.0);
        let right = (self.left + self.width).clamp(0.0, 1.0);
        let top = (1.0 - self.top).clamp(0.0, 1.0);
        let bottom = (1.0 - self.top + self.height).clamp(0.0, 1.0);
        Some(TextBox { x: left, y: top, width: right - left, height: bottom - top })
    }
}

/// How many rows a picture's height is split into for reading order: lines whose tops fall
/// in the same row are one row of text, read left to right.
const TEXT_ROWS: f64 = 100.0;

/// The row a line's top falls in, counted from the bottom. Anything that is not a finite
/// number counts as row 0, so the order stays total whatever the recogniser returns.
fn text_row(top: f64) -> i64 {
    if top.is_finite() { (top * TEXT_ROWS).round() as i64 } else { 0 }
}

/// The lines' texts in reading order: top row first, each row left to right, blank lines
/// left out. Rows are fixed bands rather than "close to the previous line", because closeness
/// is not transitive and a sort needs a consistent order (Rust's sort may panic without one).
pub fn reading_order(lines: Vec<TextLine>) -> Vec<String> {
    reading_order_lines(lines).into_iter().map(|line| line.text).collect()
}

/// The lines themselves in reading order, as [`reading_order`] orders their texts, blank
/// lines left out.
pub fn reading_order_lines(mut lines: Vec<TextLine>) -> Vec<TextLine> {
    lines.sort_by(|a, b| text_row(b.top).cmp(&text_row(a.top)).then(a.left.total_cmp(&b.left)));
    lines.retain(|line| !line.text.trim().is_empty());
    lines
}

/// How carefully text is read off a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextLevel {
    /// Vision's accurate reader: best on small or dense text, about 70 to 130 ms on a frame
    /// once loaded. Its first use in an app compiles a model for that app, which took 25 to
    /// 30 s on an M-series Mac; macOS keeps the result in the app's caches folder.
    Accurate,
    /// Vision's fast reader: misses more small text, but has no first-use cost (about 100 ms
    /// cold, 20 ms warm).
    Fast,
}

/// The level to read a frame at when the reader must answer quickly: accurate once its
/// model is loaded in this process, fast until then (the accurate one would hold the read
/// for its whole first-use compile).
pub fn quick_text_level(is_accurate_ready: bool) -> TextLevel {
    if is_accurate_ready { TextLevel::Accurate } else { TextLevel::Fast }
}

/// A small white BMP with a black bar: a picture to load a text reader's model with, made
/// without any image library. Rows are stored bottom up, 24 bits a pixel, padded to 4 bytes.
pub fn warm_up_bmp(width: u32, height: u32) -> Vec<u8> {
    const HEADER_BYTES: u32 = 14 + 40;
    let row_bytes = (width.saturating_mul(3).saturating_add(3)) / 4 * 4;
    let pixel_bytes = row_bytes.saturating_mul(height);
    let file_bytes = HEADER_BYTES.saturating_add(pixel_bytes);
    let mut bmp = Vec::with_capacity(file_bytes as usize);
    // The file header: magic, size, two reserved words, where the pixels start.
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_bytes.to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&HEADER_BYTES.to_le_bytes());
    // The information header: its size, the dimensions, one plane, 24 bits, no compression,
    // the pixel bytes, 72 dpi both ways, no palette.
    bmp.extend_from_slice(&40_u32.to_le_bytes());
    bmp.extend_from_slice(&width.to_le_bytes());
    bmp.extend_from_slice(&height.to_le_bytes());
    bmp.extend_from_slice(&1_u16.to_le_bytes());
    bmp.extend_from_slice(&24_u16.to_le_bytes());
    bmp.extend_from_slice(&0_u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_bytes.to_le_bytes());
    bmp.extend_from_slice(&2835_u32.to_le_bytes());
    bmp.extend_from_slice(&2835_u32.to_le_bytes());
    bmp.extend_from_slice(&[0; 8]);
    let (bar_top, bar_bottom) = (height / 3, height.saturating_sub(height / 3));
    let (bar_left, bar_right) = (width / 8, width.saturating_sub(width / 8));
    for row in 0..height {
        let mut written = 0;
        for column in 0..width {
            let is_bar = (bar_top..bar_bottom).contains(&row) && (bar_left..bar_right).contains(&column);
            let value = if is_bar { 0 } else { 255 };
            bmp.extend_from_slice(&[value; 3]);
            written += 3;
        }
        debug_assert!(written <= row_bytes, "a row's pixels fit in its padded length");
        bmp.resize(bmp.len() + row_bytes.saturating_sub(written) as usize, 0);
    }
    bmp
}

/// How long to wait for the screen to stop changing after the assistant has acted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleRule {
    /// Never done sooner than this: an app needs a moment before it starts to react.
    pub at_least: Duration,
    /// The screen counts as still once it has not changed for this long.
    pub still_for: Duration,
    /// Done at this point whatever the screen does, for a video or an animation that never stops.
    pub at_most: Duration,
}

impl Default for SettleRule {
    fn default() -> Self {
        Self {
            at_least: Duration::from_millis(250),
            still_for: Duration::from_millis(200),
            at_most: Duration::from_millis(1200),
        }
    }
}

/// Decides, from pictures taken one after another, when the screen has come to rest.
///
/// It uses the same measure as [`has_changed`], so a blinking caret or a small animation
/// counts as still; a page being drawn or a window sliding in does not.
#[derive(Debug)]
pub struct Settler {
    rule: SettleRule,
    previous: Vec<u8>,
    still_since: Duration,
}

impl Settler {
    /// Starts watching with `rule`.
    pub fn new(rule: SettleRule) -> Self {
        Self { rule, previous: Vec::new(), still_since: Duration::ZERO }
    }

    /// Takes the thumbnail of a picture made `elapsed` after the assistant stopped acting.
    /// True when that picture shows a screen at rest, or when the wait has run out.
    pub fn observe(&mut self, elapsed: Duration, thumbnail: &[u8]) -> bool {
        if has_changed(&self.previous, thumbnail) {
            // Also the first picture: there is nothing yet to compare it with.
            self.still_since = elapsed;
            self.previous.clear();
            self.previous.extend_from_slice(thumbnail);
        }
        if elapsed >= self.rule.at_most {
            return true;
        }
        elapsed >= self.rule.at_least && elapsed.saturating_sub(self.still_since) >= self.rule.still_for
    }
}

/// Remembers the last picture the model was given, so pictures of an unchanged screen can
/// be skipped.
#[derive(Debug, Default)]
pub struct ChangeDetector {
    last: Vec<u8>,
}

impl ChangeDetector {
    /// True if the screen in `frame` differs visibly from the last remembered one.
    pub fn is_new(&self, frame: &Frame) -> bool {
        has_changed(&self.last, &frame.thumbnail)
    }

    /// True if `frame` shows the same screen as the last remembered picture, cell for cell.
    pub fn shows_the_same(&self, frame: &Frame) -> bool {
        is_same_screen(&self.last, &frame.thumbnail)
    }

    /// The thumbnail of the picture the model has; empty before the first one.
    pub fn last(&self) -> &[u8] {
        &self.last
    }

    /// Remembers `frame` as the picture the model now has.
    pub fn remember(&mut self, frame: &Frame) {
        self.last.clone_from(&frame.thumbnail);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quick_reads_are_accurate_only_once_the_model_is_loaded() {
        assert_eq!(super::quick_text_level(true), super::TextLevel::Accurate);
        assert_eq!(super::quick_text_level(false), super::TextLevel::Fast);
    }

    #[test]
    fn the_warm_up_picture_is_a_well_formed_bmp() {
        let read_u32 = |bytes: &[u8], at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        let bmp = super::warm_up_bmp(5, 3);
        // Rows of 5 pixels are 15 bytes, padded to 16.
        assert_eq!(bmp.len(), 54 + 16 * 3);
        assert_eq!(&bmp[..2], b"BM");
        assert_eq!(read_u32(&bmp, 2) as usize, bmp.len());
        assert_eq!(read_u32(&bmp, 10), 54, "pixels start after the headers");
        assert_eq!((read_u32(&bmp, 18), read_u32(&bmp, 22)), (5, 3));
        assert_eq!(u16::from_le_bytes([bmp[28], bmp[29]]), 24);
        assert_eq!(read_u32(&bmp, 34), 16 * 3);
        // The bar is black in the middle row, the corners white, the padding zero.
        let pixel = |row: usize, column: usize| bmp[54 + row * 16 + column * 3];
        assert_eq!((pixel(0, 0), pixel(1, 2), pixel(2, 4)), (255, 0, 255));
        assert_eq!(bmp[54 + 15], 0);
        let even = super::warm_up_bmp(4, 2);
        assert_eq!(even.len(), 54 + 12 * 2, "rows already a multiple of four are not padded");
        assert_eq!(super::warm_up_bmp(0, 0).len(), 54);
    }

    use super::*;

    fn line(top: f64, left: f64, text: &str) -> TextLine {
        TextLine { top, left, width: 0.1, height: 0.05, text: text.to_owned() }
    }

    #[test]
    fn a_line_box_is_measured_from_the_top_left_and_kept_inside_the_picture() {
        let boxed = TextLine { top: 0.9, left: 0.25, width: 0.5, height: 0.1, text: "x".to_owned() };
        let found = boxed.top_left_box().expect("a box");
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(
            close(found.x, 0.25)
                && close(found.y, 0.1)
                && close(found.width, 0.5)
                && close(found.height, 0.1)
        );
        // A box hanging over the edges is cut to the picture.
        let over = TextLine { top: 1.05, left: -0.1, width: 0.3, height: 0.2, text: "x".to_owned() };
        let cut = over.top_left_box().expect("a box");
        assert!(close(cut.x, 0.0) && close(cut.y, 0.0) && close(cut.width, 0.2) && close(cut.height, 0.15));
        for bad in [f64::NAN, f64::INFINITY] {
            assert!(TextLine { top: bad, ..boxed.clone() }.top_left_box().is_none());
            assert!(TextLine { width: bad, ..boxed.clone() }.top_left_box().is_none());
        }
        assert!(TextLine { height: -0.1, ..boxed.clone() }.top_left_box().is_none());
    }

    #[test]
    fn the_lines_in_reading_order_keep_their_boxes() {
        let lines = vec![line(0.2, 0.1, "bottom"), line(0.9, 0.5, "title"), line(0.5, 0.0, " ")];
        let ordered = reading_order_lines(lines);
        let texts: Vec<&str> = ordered.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["title", "bottom"]);
        assert!(ordered.iter().all(|line| line.width == 0.1));
    }

    #[test]
    fn text_reads_top_row_first_then_left_to_right() {
        let lines = vec![
            line(0.2, 0.1, "bottom"),
            line(0.801, 0.6, "right"),
            line(0.799, 0.1, "left"),
            line(0.9, 0.5, "title"),
            line(0.5, 0.0, "   "),
        ];
        assert_eq!(reading_order(lines), ["title", "left", "right", "bottom"]);
    }

    #[test]
    fn reading_order_is_total_for_chained_near_rows_and_odd_numbers() {
        // Tops 0.004 apart chain across many "close" pairs: a closeness comparator is not a
        // total order here. Bands keep it consistent, with no panic and a stable result.
        let mut lines: Vec<TextLine> = (0..400)
            .map(|n| {
                let n = f64::from(n);
                line(0.2 + (n * 0.004) % 0.6, n / 400.0, &format!("t{n}"))
            })
            .collect();
        lines.push(line(f64::NAN, 0.5, "nan"));
        lines.push(line(f64::INFINITY, f64::NAN, "inf"));
        lines.push(line(0.5, f64::NEG_INFINITY, "far left"));
        let once = reading_order(lines.clone());
        lines.reverse();
        assert_eq!(reading_order(lines), once, "the order does not depend on the input order");
        assert_eq!(once.len(), 403);
    }

    fn frame(thumbnail: Vec<u8>) -> Frame {
        Frame { jpeg: Vec::new(), width: 2, height: 2, thumbnail }
    }

    fn layout(width: usize, height: usize) -> PixelLayout {
        PixelLayout { width, height, bytes_per_row: width * 4, bytes_per_pixel: 4 }
    }

    const fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    #[test]
    fn a_still_screen_settles_after_the_minimum_wait() {
        let mut settler = Settler::new(SettleRule::default());
        let still = vec![10_u8; 64];
        assert!(!settler.observe(ms(0), &still));
        assert!(!settler.observe(ms(100), &still));
        assert!(!settler.observe(ms(200), &still), "still for long enough, but too soon after acting");
        assert!(settler.observe(ms(250), &still));
    }

    #[test]
    fn a_changing_screen_is_waited_for_until_it_rests() {
        let mut settler = Settler::new(SettleRule::default());
        assert!(!settler.observe(ms(0), &[10; 64]));
        assert!(!settler.observe(ms(100), &[200; 64]));
        assert!(!settler.observe(ms(250), &[90; 64]), "it changed again");
        assert!(!settler.observe(ms(400), &[90; 64]), "still for 150 ms only");
        assert!(settler.observe(ms(450), &[90; 64]));
    }

    #[test]
    fn a_screen_that_never_rests_ends_the_wait_at_the_limit() {
        let mut settler = Settler::new(SettleRule::default());
        for step in 0..12_u64 {
            let shade = if step % 2 == 0 { 10 } else { 200 };
            assert!(!settler.observe(ms(step * 100), &[shade; 64]), "step {step}");
        }
        assert!(settler.observe(ms(1200), &[10; 64]));
    }

    #[test]
    fn small_differences_do_not_restart_the_wait() {
        let mut settler = Settler::new(SettleRule::default());
        let mut blink = vec![10_u8; 400];
        assert!(!settler.observe(ms(0), &blink));
        blink[0] = 250;
        assert!(settler.observe(ms(250), &blink), "one cell of 400 is a caret, not a change");
    }

    #[test]
    fn a_missing_thumbnail_never_counts_as_still_before_the_limit() {
        let mut settler = Settler::new(SettleRule::default());
        assert!(!settler.observe(ms(0), &[]));
        assert!(!settler.observe(ms(600), &[]));
        assert!(settler.observe(ms(1200), &[]));
    }

    #[test]
    fn a_screen_still_for_exactly_the_still_time_settles() {
        let mut settler = Settler::new(SettleRule::default());
        assert!(!settler.observe(ms(50), &[10; 64]));
        assert!(!settler.observe(ms(249), &[10; 64]), "one millisecond short of both limits");
        assert!(settler.observe(ms(250), &[10; 64]), "still for exactly 200 ms, at exactly the minimum");
    }

    #[test]
    fn a_change_at_the_limit_still_ends_the_wait() {
        let mut settler = Settler::new(SettleRule::default());
        assert!(!settler.observe(ms(1100), &[10; 64]));
        assert!(settler.observe(ms(1200), &[200; 64]), "changed this very moment, but time is up");
    }

    #[test]
    fn a_picture_that_changes_size_restarts_the_wait() {
        let mut settler = Settler::new(SettleRule::default());
        assert!(!settler.observe(ms(0), &[10; 64]));
        assert!(!settler.observe(ms(300), &[10; 32]), "a different size counts as a change");
        assert!(!settler.observe(ms(450), &[10; 32]), "still for 150 ms only");
        assert!(settler.observe(ms(500), &[10; 32]));
    }

    #[test]
    fn zero_durations_settle_on_the_first_picture() {
        let rule = SettleRule { at_least: ms(0), still_for: ms(0), at_most: ms(1000) };
        let mut settler = Settler::new(rule);
        assert!(settler.observe(ms(0), &[10; 64]));
    }

    #[test]
    fn a_minimum_longer_than_the_limit_is_cut_short_by_the_limit() {
        let rule = SettleRule { at_least: ms(500), still_for: ms(100), at_most: ms(300) };
        let mut settler = Settler::new(rule);
        assert!(!settler.observe(ms(0), &[10; 64]));
        assert!(!settler.observe(ms(299), &[10; 64]), "past still_for but before at_least");
        assert!(settler.observe(ms(300), &[10; 64]), "at_most wins over at_least");
    }

    #[test]
    fn repeated_or_backwards_times_do_not_panic() {
        let mut settler = Settler::new(SettleRule::default());
        assert!(!settler.observe(ms(300), &[10; 64]));
        assert!(!settler.observe(ms(300), &[10; 64]), "same time again");
        assert!(!settler.observe(ms(100), &[10; 64]), "time went backwards");
        assert!(!settler.observe(ms(50), &[200; 64]), "a change at an earlier time");
        assert!(!settler.observe(ms(0), &[200; 64]));
    }

    #[test]
    fn a_first_picture_taken_late_still_has_to_be_seen_still() {
        let mut settler = Settler::new(SettleRule::default());
        assert!(!settler.observe(ms(500), &[10; 64]), "past the minimum, but nothing to compare with yet");
        assert!(!settler.observe(ms(699), &[10; 64]));
        assert!(settler.observe(ms(700), &[10; 64]));
    }

    #[test]
    fn the_default_rule_is_ordered_sensibly() {
        let rule = SettleRule::default();
        assert!(rule.still_for > Duration::ZERO);
        assert!(rule.at_least < rule.at_most);
        assert!(rule.still_for < rule.at_most);
    }

    #[test]
    fn the_same_screen_allows_no_changed_cell_at_all() {
        let before = vec![100_u8; 2560];
        let mut after = before.clone();
        assert!(is_same_screen(&before, &after));
        after[7] = 116;
        assert!(is_same_screen(&before, &after), "a caret's worth of difference");
        after[7] = 117;
        assert!(!is_same_screen(&before, &after), "one changed cell is a change");
        assert!(!has_changed(&before, &after), "though far too little to send a new picture for");
    }

    #[test]
    fn screens_that_cannot_be_compared_are_never_the_same() {
        assert!(!is_same_screen(&[], &[]));
        assert!(!is_same_screen(&[1, 2], &[1, 2, 3]));
        let detector = ChangeDetector::default();
        assert!(!detector.shows_the_same(&frame(vec![5; 16])), "nothing remembered yet");
    }

    #[test]
    fn the_detector_recognises_the_picture_it_remembers() {
        let mut detector = ChangeDetector::default();
        detector.remember(&frame(vec![5; 16]));
        assert!(detector.shows_the_same(&frame(vec![5; 16])));
        assert!(!detector.shows_the_same(&frame(vec![90; 16])));
    }

    #[test]
    fn the_threshold_is_exact_for_brighter_and_darker_cells_and_u8_extremes() {
        let cases: [(u8, u8, bool); 8] = [
            (100, 116, true),
            (100, 117, false),
            (116, 100, true),
            (117, 100, false),
            (0, 16, true),
            (0, 17, false),
            (255, 239, true),
            (255, 238, false),
        ];
        for (before_cell, after_cell, expected) in cases {
            let before = vec![before_cell; 8];
            let after = vec![after_cell; 8];
            assert_eq!(is_same_screen(&before, &after), expected, "{before_cell} vs {after_cell}");
        }
        assert!(!is_same_screen(&[0; 4], &[255; 4]), "black against white");
    }

    #[test]
    fn comparing_screens_gives_the_same_answer_in_either_order() {
        let pairs: [(Vec<u8>, Vec<u8>); 4] = [
            (vec![10, 20, 30], vec![26, 4, 46]),
            (vec![10, 20, 30], vec![27, 20, 30]),
            (vec![0, 255], vec![255, 0]),
            (vec![], vec![]),
        ];
        for (first, second) in pairs {
            assert_eq!(
                is_same_screen(&first, &second),
                is_same_screen(&second, &first),
                "{first:?} vs {second:?}"
            );
        }
    }

    #[test]
    fn a_same_screen_is_never_reported_as_changed() {
        let base = vec![100_u8; 2560];
        let mut caret = base.clone();
        caret[0] = 116;
        let mut clock = base.clone();
        for cell in clock.iter_mut().take(30) {
            *cell = 90;
        }
        for after in [base.clone(), caret, clock, vec![116; 2560], vec![84; 2560]] {
            assert!(is_same_screen(&base, &after));
            assert!(!has_changed(&base, &after), "same screen must not count as changed");
        }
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
    fn a_zoom_region_is_centred_and_stays_inside() {
        let centre = zoom_region(600.0, 300.0, 1200.0, 900.0);
        assert_eq!(centre, Region { left: 400.0, top: 150.0, right: 800.0, bottom: 450.0 });
        let corner = zoom_region(5.0, 895.0, 1200.0, 900.0);
        assert_eq!(corner, Region { left: 0.0, top: 600.0, right: 400.0, bottom: 900.0 });
        let beyond = zoom_region(5000.0, -20.0, 1200.0, 900.0);
        assert_eq!(beyond, Region { left: 800.0, top: 0.0, right: 1200.0, bottom: 300.0 });
    }

    #[test]
    fn unchanged_pictures_are_skipped() {
        let mut detector = ChangeDetector::default();
        let cells = THUMBNAIL_COLUMNS * THUMBNAIL_ROWS;
        let first = frame(vec![100; cells]);
        assert!(detector.is_new(&first), "the first picture is always new");
        detector.remember(&first);
        assert!(!detector.is_new(&first));
        // A blinking cursor: a couple of cells.
        let mut blink = vec![100; cells];
        blink[5] = 200;
        blink[6] = 0;
        assert!(!detector.is_new(&frame(blink)));
        // A dialog: a block of cells.
        let mut dialog = vec![100; cells];
        dialog[..cells / 20].fill(240);
        assert!(detector.is_new(&frame(dialog)));
        // No thumbnail: assume the screen changed.
        assert!(detector.is_new(&frame(Vec::new())));
    }

    #[test]
    fn small_brightness_drift_is_not_a_change() {
        let cells = THUMBNAIL_COLUMNS * THUMBNAIL_ROWS;
        assert!(!has_changed(&vec![100; cells], &vec![100 + CELL_THRESHOLD; cells]));
        assert!(has_changed(&vec![100; cells], &vec![101 + CELL_THRESHOLD; cells]));
    }

    #[test]
    fn a_thumbnail_maps_brightness_by_position() {
        let (width, height) = (640, 400);
        let mut pixels = vec![0_u8; width * height * 4];
        // The right half is white.
        for y in 0..height {
            for x in width / 2..width {
                let start = (y * width + x) * 4;
                pixels[start..start + 3].fill(255);
            }
        }
        let cells = thumbnail(&pixels, layout(width, height));
        assert_eq!(cells.len(), THUMBNAIL_COLUMNS * THUMBNAIL_ROWS);
        assert_eq!(cells[0], 0);
        assert_eq!(cells[THUMBNAIL_COLUMNS - 1], 255);
        assert_eq!(cells[cells.len() - 1], 255);
        assert_eq!(cells[cells.len() - THUMBNAIL_COLUMNS], 0);
    }

    #[test]
    fn a_layout_that_does_not_fit_gives_no_thumbnail() {
        assert!(thumbnail(&[0; 16], layout(640, 400)).is_empty());
        assert!(thumbnail(&[0; 64], layout(4, 4)).is_empty());
        let short_rows = PixelLayout { width: 640, height: 400, bytes_per_row: 100, bytes_per_pixel: 4 };
        assert!(thumbnail(&vec![0; 640 * 400 * 4], short_rows).is_empty());
    }

    fn uniform(
        width: usize,
        height: usize,
        bytes_per_row: usize,
        bytes_per_pixel: usize,
        value: u8,
    ) -> (Vec<u8>, PixelLayout) {
        let layout = PixelLayout { width, height, bytes_per_row, bytes_per_pixel };
        (vec![value; bytes_per_row * (height - 1) + width * bytes_per_pixel], layout)
    }

    #[test]
    fn the_smallest_picture_that_fits_gives_a_thumbnail() {
        let (pixels, layout) = uniform(THUMBNAIL_COLUMNS, THUMBNAIL_ROWS, THUMBNAIL_COLUMNS * 4, 4, 90);
        let cells = thumbnail(&pixels, layout);
        assert_eq!(cells.len(), THUMBNAIL_COLUMNS * THUMBNAIL_ROWS);
        assert!(cells.iter().all(|cell| *cell == 90));
    }

    #[test]
    fn a_picture_one_pixel_below_the_minimum_gives_no_thumbnail() {
        let (pixels, layout) = uniform(THUMBNAIL_COLUMNS - 1, THUMBNAIL_ROWS, 400, 4, 1);
        assert!(thumbnail(&pixels, layout).is_empty());
        let (pixels, layout) = uniform(THUMBNAIL_COLUMNS, THUMBNAIL_ROWS - 1, 400, 4, 1);
        assert!(thumbnail(&pixels, layout).is_empty());
    }

    #[test]
    fn zero_sized_or_zero_depth_layouts_give_no_thumbnail() {
        assert!(thumbnail(&[], layout(0, 0)).is_empty());
        let zero_depth = PixelLayout { width: 64, height: 40, bytes_per_row: 0, bytes_per_pixel: 0 };
        assert!(thumbnail(&[0; 4096], zero_depth).is_empty());
    }

    #[test]
    fn the_exact_data_length_is_enough_and_one_byte_less_is_not() {
        let (pixels, layout) = uniform(128, 80, 128 * 4 + 16, 4, 50);
        assert_eq!(thumbnail(&pixels, layout).len(), THUMBNAIL_COLUMNS * THUMBNAIL_ROWS);
        assert!(thumbnail(&pixels[..pixels.len() - 1], layout).is_empty());
    }

    #[test]
    fn three_byte_pixels_average_their_colour_channels() {
        let (mut pixels, layout) = uniform(64, 40, 64 * 3, 3, 0);
        for pixel in pixels.as_chunks_mut::<3>().0.iter_mut() {
            pixel.copy_from_slice(&[30, 60, 90]);
        }
        let cells = thumbnail(&pixels, layout);
        assert!(cells.iter().all(|cell| *cell == 60));
    }

    #[test]
    fn one_byte_pixels_are_used_as_they_are() {
        let (pixels, layout) = uniform(64, 40, 64, 1, 200);
        let cells = thumbnail(&pixels, layout);
        assert_eq!(cells.len(), THUMBNAIL_COLUMNS * THUMBNAIL_ROWS);
        assert!(cells.iter().all(|cell| *cell == 200));
    }

    #[test]
    fn the_fourth_byte_of_a_pixel_is_ignored() {
        let (mut pixels, layout) = uniform(64, 40, 64 * 4, 4, 0);
        for pixel in pixels.as_chunks_mut::<4>().0.iter_mut() {
            pixel.copy_from_slice(&[10, 10, 10, 255]);
        }
        assert!(thumbnail(&pixels, layout).iter().all(|cell| *cell == 10));
    }

    #[test]
    fn padding_at_the_end_of_each_row_is_never_sampled() {
        let (width, height, bytes_per_row) = (64, 40, 64 * 4 + 32);
        let mut pixels = vec![255_u8; bytes_per_row * height];
        for row in 0..height {
            pixels[row * bytes_per_row..row * bytes_per_row + width * 4].fill(20);
        }
        let layout = PixelLayout { width, height, bytes_per_row, bytes_per_pixel: 4 };
        assert!(thumbnail(&pixels, layout).iter().all(|cell| *cell == 20));
    }

    #[test]
    fn a_row_stride_smaller_than_the_row_gives_no_thumbnail() {
        let layout = PixelLayout { width: 64, height: 40, bytes_per_row: 64 * 4 - 1, bytes_per_pixel: 4 };
        assert!(thumbnail(&vec![0; 64 * 4 * 40], layout).is_empty());
    }

    #[test]
    fn a_bright_pixel_value_does_not_overflow_the_average() {
        let (pixels, layout) = uniform(64, 40, 64 * 4, 4, 255);
        assert!(thumbnail(&pixels, layout).iter().all(|cell| *cell == 255));
    }

    #[test]
    fn the_changed_share_boundary_is_exact() {
        let cells = THUMBNAIL_COLUMNS * THUMBNAIL_ROWS;
        // 1.5% of 2560 cells is 38.4, so 38 changed cells stay below and 39 reach it.
        let mut after = vec![100_u8; cells];
        after[..38].fill(200);
        assert!(!has_changed(&vec![100; cells], &after));
        after[38] = 200;
        assert!(has_changed(&vec![100; cells], &after));
    }

    #[test]
    fn a_cell_moving_exactly_the_threshold_is_not_changed_in_either_direction() {
        let cells = 100;
        assert!(!has_changed(&vec![100; cells], &vec![100 - CELL_THRESHOLD; cells]));
        assert!(has_changed(&vec![100; cells], &vec![100 - CELL_THRESHOLD - 1; cells]));
        assert!(has_changed(&vec![0; cells], &vec![255; cells]));
    }

    #[test]
    fn mismatched_or_empty_thumbnails_count_as_changed() {
        assert!(has_changed(&[], &[]));
        assert!(has_changed(&[1, 2, 3], &[1, 2]));
        assert!(has_changed(&[1], &[]));
    }

    #[test]
    fn a_zoom_picture_smaller_than_a_region_stays_at_the_origin() {
        let region = zoom_region(50.0, 50.0, 0.0, 0.0);
        assert_eq!(region, Region { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 });
        let tiny = zoom_region(1000.0, 1000.0, 3.0, 6.0);
        assert_eq!(tiny, Region { left: 2.0, top: 4.0, right: 3.0, bottom: 6.0 });
    }

    #[test]
    fn a_negative_picture_size_does_not_panic() {
        let region = zoom_region(0.0, 0.0, -30.0, -30.0);
        assert_eq!(region.left, 0.0);
        assert_eq!(region.top, 0.0);
    }

    #[test]
    fn negative_and_non_finite_picture_sizes_produce_valid_zero_regions() {
        let zero = Region { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
        for (width, height) in [(-30.0, -30.0), (f64::NAN, f64::INFINITY), (f64::NEG_INFINITY, f64::NAN)] {
            assert_eq!(zoom_region(10.0, 20.0, width, height), zero);
        }
        let partial = zoom_region(100.0, 150.0, -10.0, 300.0);
        assert_eq!((partial.left, partial.right), (0.0, 0.0));
        assert!(partial.top >= 0.0 && partial.bottom <= 300.0 && partial.top <= partial.bottom);
    }

    #[test]
    fn nan_inputs_to_zoom_do_not_panic() {
        let _ = zoom_region(f64::NAN, f64::NAN, 1200.0, 900.0);
        let _ = zoom_region(1.0, 1.0, f64::NAN, f64::NAN);
        let _ = zoom_region(f64::INFINITY, f64::NEG_INFINITY, 1200.0, 900.0);
    }

    #[test]
    fn a_nan_zoom_point_gives_a_finite_region() {
        let region = zoom_region(f64::NAN, 10.0, 1200.0, 900.0);
        assert!(region.left.is_finite() && region.right.is_finite());
    }

    #[test]
    fn an_infinite_zoom_point_is_clamped_inside_the_picture() {
        let region = zoom_region(f64::INFINITY, f64::NEG_INFINITY, 1200.0, 900.0);
        assert_eq!(region, Region { left: 800.0, top: 0.0, right: 1200.0, bottom: 300.0 });
    }

    #[test]
    fn the_region_always_has_the_zoom_proportions() {
        let region = zoom_region(300.0, 200.0, 900.0, 600.0);
        assert_eq!(region.right - region.left, 300.0);
        assert_eq!(region.bottom - region.top, 200.0);
    }

    #[test]
    fn overflowing_layouts_return_no_thumbnail_without_panicking() {
        let row_wrap = PixelLayout {
            width: 1_usize << (usize::BITS - 2),
            height: THUMBNAIL_ROWS,
            bytes_per_row: 0,
            bytes_per_pixel: 4,
        };
        assert!(thumbnail(&[], row_wrap).is_empty());

        let stride_overflow = PixelLayout {
            width: THUMBNAIL_COLUMNS,
            height: THUMBNAIL_ROWS,
            bytes_per_row: usize::MAX,
            bytes_per_pixel: 1,
        };
        assert!(thumbnail(&[], stride_overflow).is_empty());

        let total_overflow = PixelLayout {
            width: THUMBNAIL_COLUMNS,
            height: THUMBNAIL_ROWS,
            bytes_per_row: usize::MAX / (THUMBNAIL_ROWS - 1),
            bytes_per_pixel: 4,
        };
        assert!(thumbnail(&[], total_overflow).is_empty());
        assert!(sample_coord(THUMBNAIL_COLUMNS - 1, 2, usize::MAX, THUMBNAIL_COLUMNS) < usize::MAX);
    }

    #[test]
    fn a_line_box_flips_visions_bottom_left_origin_to_the_top_left() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        // A line at the very top of the picture (Vision y 0.9 to 1.0) is at y 0 from the top.
        let top = TextLine { top: 1.0, left: 0.0, width: 1.0, height: 0.1, text: "t".to_owned() };
        let found = top.top_left_box().expect("a box");
        assert!(close(found.y, 0.0) && close(found.height, 0.1));
        // A line at the very bottom (Vision y 0 to 0.1) is at y 0.9 from the top.
        let bottom = TextLine { top: 0.1, left: 0.0, width: 1.0, height: 0.1, text: "b".to_owned() };
        let found = bottom.top_left_box().expect("a box");
        assert!(close(found.y, 0.9) && close(found.y + found.height, 1.0));
        // A higher line (greater Vision top) has a smaller y, so reading order maps to rising y.
        let high = TextLine { top: 0.8, ..bottom.clone() }.top_left_box().expect("a box");
        let low = TextLine { top: 0.3, ..bottom }.top_left_box().expect("a box");
        assert!(high.y < low.y);
    }

    #[test]
    fn a_line_box_with_odd_numbers_is_cut_or_dropped_never_out_of_range() {
        let base = TextLine { top: 0.5, left: 0.5, width: 0.2, height: 0.2, text: "x".to_owned() };
        for bad in [f64::NEG_INFINITY, f64::INFINITY, f64::NAN] {
            assert!(TextLine { left: bad, ..base.clone() }.top_left_box().is_none());
            assert!(TextLine { height: bad, ..base.clone() }.top_left_box().is_none());
        }
        assert!(TextLine { width: -0.001, ..base.clone() }.top_left_box().is_none());
        // Wholly outside the picture gives an empty box on the edge, still within 0..1.
        for (top, left) in [(5.0, 0.5), (-5.0, 0.5), (0.5, 5.0), (0.5, -5.0)] {
            let found = TextLine { top, left, ..base.clone() }.top_left_box().expect("a box");
            for n in [found.x, found.y, found.width, found.height] {
                assert!((0.0..=1.0).contains(&n), "{top} {left}: {n}");
            }
            assert!(found.x + found.width <= 1.0 + 1e-9 && found.y + found.height <= 1.0 + 1e-9);
        }
        let zero = TextLine { width: 0.0, height: 0.0, ..base }.top_left_box().expect("a box");
        assert!(zero.width == 0.0 && zero.height == 0.0);
    }
}
