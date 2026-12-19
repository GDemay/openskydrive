//! The `cursor-demo` subcommand: shows the agent cursor in every mood, without a session.
//!
//! Nothing is clicked or typed; only the overlay is drawn. It is the quick way to see what
//! the cursor looks like after changing it.

use crate::runner;
use anyhow::Context;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use osd_command::{Point, parse_line};
use osd_overlay::{Mood, OverlayHandle};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long each mood stays on screen.
const MOOD_TIME: Duration = Duration::from_millis(2600);
/// Time for a flight to end before the next thing happens.
const FLIGHT_TIME: Duration = Duration::from_millis(750);

/// Every mood with the name shown beside it.
const MOODS: [(Mood, &str); 6] = [
    (Mood::Idle, "idle"),
    (Mood::Listening, "listening"),
    (Mood::Thinking, "thinking"),
    (Mood::Looking, "looking"),
    (Mood::Speaking, "speaking"),
    (Mood::Acting, "acting"),
];

/// Time between two recorded frames of the tour: 20 a second.
const FRAME_GAP: Duration = Duration::from_millis(50);
/// How far from the middle the tour's flights go, in picture pixels: the recorded box is
/// sized to hold them.
const TOUR_REACH: (f64, f64) = (290.0, 190.0);

/// What `cursor-demo` shows.
#[derive(Debug, Default)]
pub struct DemoOptions {
    /// A folder for PNGs of the short demo: two moments of each mood, a flight and a click.
    pub snapshots: Option<PathBuf>,
    /// Play the longer tour of every motion and mood.
    pub is_tour: bool,
    /// A folder for the tour's frames and their frame list.
    pub frames: Option<PathBuf>,
    /// Only hold the cursor at rest for this many seconds.
    pub idle_seconds: Option<u64>,
}

/// Shows the demo and exits.
///
/// # Errors
/// Returns an error when not on the main thread, when there is no screen, or when the
/// frames folder cannot be made.
pub fn run(options: DemoOptions) -> anyhow::Result<()> {
    if let Some(folder) = &options.frames {
        std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
    }
    let mtm = MainThreadMarker::new().context("the overlay must be started on the main thread")?;
    let geometry = runner::default_geometry(None);
    let app = NSApplication::sharedApplication(mtm);
    // An accessory app shows windows but has no Dock icon and never takes focus.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let overlay = osd_overlay::install(mtm, geometry.points_per_pixel)
        .context("there is no screen to draw the overlay on")?;
    let centre = Point::new(geometry.width / 2.0, geometry.height / 2.0);
    let points_per_pixel = geometry.points_per_pixel;
    std::thread::spawn(move || {
        if let Some(seconds) = options.idle_seconds {
            overlay.set_cursor(centre);
            overlay.set_cursor_mood(Mood::Idle);
            std::thread::sleep(Duration::from_secs(seconds));
        } else if options.is_tour {
            let recorder =
                options.frames.map(|folder| Recorder::start(overlay, centre, points_per_pixel, folder));
            tour(overlay, centre);
            if let Some(recorder) = recorder {
                recorder.finish();
            }
        } else {
            play(overlay, centre, options.snapshots.as_deref());
        }
        std::process::exit(0);
    });
    app.run();
    Ok(())
}

fn play(overlay: OverlayHandle, centre: Point, snapshots: Option<&Path>) {
    overlay.set_cursor(centre);
    for (mood, name) in MOODS {
        overlay.set_cursor_mood(mood);
        // Drawn after the mood starts on purpose: a drawing must not stop the cursor's movement.
        label(overlay, centre, name);
        if matches!(mood, Mood::Listening | Mood::Speaking) {
            pretend_voice(overlay, MOOD_TIME);
        } else {
            std::thread::sleep(MOOD_TIME);
        }
        // Two moments of the same mood, so its movement can be told from the pictures.
        snapshot(overlay, snapshots, &format!("{name}-1"));
        std::thread::sleep(Duration::from_millis(130));
        snapshot(overlay, snapshots, &format!("{name}-2"));
    }
    // A task of four steps fills the progress arc, then it goes away.
    label(overlay, centre, "progress");
    for done in 0..=4 {
        overlay.set_cursor_progress(Some((done, 4)));
        std::thread::sleep(MOOD_TIME / 4);
    }
    overlay.set_cursor_progress(None);
    // A round trip with a click at every stop, then the cursor is switched off and on.
    label(overlay, centre, "flying and clicking");
    let stops = [(260.0, -150.0), (-280.0, -60.0), (-120.0, 190.0), (240.0, 140.0), (0.0, 0.0)];
    for (index, (dx, dy)) in stops.into_iter().enumerate() {
        overlay.set_cursor(Point::new(centre.x + dx, centre.y + dy));
        if index == 0 {
            std::thread::sleep(Duration::from_millis(60));
            snapshot(overlay, snapshots, "flight");
        }
        std::thread::sleep(FLIGHT_TIME);
        overlay.click_cursor();
        if index == 0 {
            std::thread::sleep(Duration::from_millis(120));
            snapshot(overlay, snapshots, "click");
        }
        std::thread::sleep(FLIGHT_TIME);
    }
    overlay.set_cursor_mood(Mood::Idle);
    label(overlay, centre, "off");
    overlay.set_cursor_enabled(false);
    std::thread::sleep(MOOD_TIME / 2);
    label(overlay, centre, "on again");
    overlay.set_cursor_enabled(true);
    std::thread::sleep(MOOD_TIME);
}

/// The tour: every motion and mood in turn, each named under the cursor.
fn tour(overlay: OverlayHandle, centre: Point) {
    let at = |(dx, dy): (f64, f64)| Point::new(centre.x + dx, centre.y + dy);
    let pause = |milliseconds: u64| std::thread::sleep(Duration::from_millis(milliseconds));
    let (far_x, far_y) = TOUR_REACH;
    overlay.set_cursor(centre);
    overlay.set_cursor_mood(Mood::Idle);
    label(overlay, centre, "resting");
    pause(3500);
    label(overlay, centre, "short hops");
    for offset in [(30.0, 0.0), (30.0, 25.0), (0.0, 25.0), (0.0, 0.0)] {
        overlay.set_cursor(at(offset));
        pause(450);
    }
    label(overlay, centre, "long flights");
    for offset in [(far_x, 0.0), (far_x, -far_y), (-far_x, -far_y), (-far_x, far_y), (0.0, 0.0)] {
        overlay.set_cursor(at(offset));
        pause(900);
    }
    // As in a session: the real pointer arrives first, so the click comes mid-flight.
    label(overlay, centre, "flying, then clicking");
    for offset in [(220.0, -120.0), (-200.0, 120.0), (0.0, 0.0)] {
        overlay.set_cursor(at(offset));
        pause(180);
        overlay.click_cursor();
        pause(900);
    }
    label(overlay, centre, "changing its mind");
    for (offset, wait) in
        [((250.0, 150.0), 150), ((-250.0, 150.0), 150), ((0.0, -far_y), 1000), ((0.0, 0.0), 900)]
    {
        overlay.set_cursor(at(offset));
        pause(wait);
    }
    for (mood, name) in MOODS {
        overlay.set_cursor_mood(mood);
        label(overlay, centre, name);
        if matches!(mood, Mood::Listening | Mood::Speaking) {
            pretend_voice(overlay, Duration::from_millis(1800));
        } else {
            pause(1800);
        }
    }
    overlay.set_cursor_mood(Mood::Idle);
    label(overlay, centre, "progress");
    for done in 0..=4 {
        overlay.set_cursor_progress(Some((done, 4)));
        pause(550);
    }
    overlay.set_cursor_progress(None);
    label(overlay, centre, "resting");
    pause(1500);
}

/// Records the overlay around the cursor as PNG frames while the tour plays.
struct Recorder {
    is_done: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
}

impl Recorder {
    fn start(overlay: OverlayHandle, centre: Point, points_per_pixel: f64, folder: PathBuf) -> Self {
        let is_done = Arc::new(AtomicBool::new(false));
        let should_stop = Arc::clone(&is_done);
        // The box holds the farthest flight with room for the wing, its signs and the label.
        let size = (
            (TOUR_REACH.0 * 2.0 + 160.0) * points_per_pixel,
            (TOUR_REACH.1 * 2.0 + 200.0) * points_per_pixel,
        );
        let thread = std::thread::spawn(move || {
            let start = Instant::now();
            let mut frames = Vec::new();
            while !should_stop.load(Ordering::SeqCst) {
                let due = start + FRAME_GAP * u32::try_from(frames.len()).unwrap_or(u32::MAX);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                let name = format!("frame-{:05}.png", frames.len());
                let taken = start.elapsed();
                match overlay.snapshot_moment_region_png(folder.join(&name), centre, size) {
                    Ok(()) => frames.push((name, taken)),
                    Err(error) => {
                        tracing::error!(error, "a frame could not be recorded");
                        break;
                    }
                }
            }
            if let Err(error) = std::fs::write(folder.join("frames.txt"), concat_list(&frames, FRAME_GAP)) {
                tracing::error!(%error, "the frame list could not be written");
            }
            tracing::info!(frames = frames.len(), folder = %folder.display(), "frames recorded");
        });
        Self { is_done, thread }
    }

    fn finish(self) {
        self.is_done.store(true, Ordering::SeqCst);
        if self.thread.join().is_err() {
            tracing::error!("the frame recorder stopped with a panic");
        }
    }
}

/// A frame list for ffmpeg's concat demuxer: each frame shows until the next was taken, and
/// the last for `last` (the demuxer needs the last file named twice to honour its time).
fn concat_list(frames: &[(String, Duration)], last: Duration) -> String {
    let mut list = String::from("ffconcat version 1.0\n");
    for (index, (name, taken)) in frames.iter().enumerate() {
        let shown = frames.get(index + 1).map_or(last, |(_, next)| next.saturating_sub(*taken));
        list.push_str(&format!("file '{}'\nduration {:.3}\n", quoted(name), shown.as_secs_f64()));
    }
    if let Some((name, _)) = frames.last() {
        list.push_str(&format!("file '{}'\n", quoted(name)));
    }
    list
}

/// A file name made safe inside ffmpeg's single quotes: a quote ends them, is escaped, and
/// opens them again.
fn quoted(name: &str) -> String {
    name.replace('\'', "'\\''")
}

/// Feeds the cursor a voice level for `time`: syllables about five a second, louder and
/// softer, so listening and speaking can be seen reacting without a microphone.
fn pretend_voice(overlay: OverlayHandle, time: Duration) {
    let tick = Duration::from_millis(33);
    let ticks = time.as_millis() / tick.as_millis();
    let mut level = 0.0;
    for step in 0..ticks {
        #[allow(clippy::cast_precision_loss)]
        let seconds = step as f64 * tick.as_secs_f64();
        let syllable = (seconds * std::f64::consts::TAU * 2.5).sin().max(0.0);
        let phrase = 0.6 + 0.4 * (seconds * std::f64::consts::TAU * 0.4).sin();
        level = osd_overlay::cursor::follow_level(level, syllable * phrase);
        overlay.set_cursor_level(level);
        std::thread::sleep(tick);
    }
    overlay.set_cursor_level(0.0);
}

/// Writes a picture of the overlay as it is at this moment, when a folder was given.
fn snapshot(overlay: OverlayHandle, folder: Option<&Path>, name: &str) {
    let Some(folder) = folder else {
        return;
    };
    let path = folder.join(format!("cursor-{name}.png"));
    match overlay.snapshot_moment_png(path.clone()) {
        Ok(()) => tracing::info!(path = %path.display(), "snapshot written"),
        Err(error) => tracing::error!(error, "snapshot failed"),
    }
}

/// Writes the name of what is being shown under the cursor.
fn label(overlay: OverlayHandle, centre: Point, text: &str) {
    let line = format!("label {:.0},{:.0} white size 16 id demo : {text}", centre.x - 60.0, centre.y + 70.0);
    match parse_line(&line) {
        Ok(command) => overlay.apply(command),
        Err(error) => tracing::error!(%error, "the demo label could not be drawn"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_frame_shows_until_the_next_and_the_last_is_named_twice() {
        let frames = vec![
            ("frame-00000.png".to_owned(), Duration::ZERO),
            ("frame-00001.png".to_owned(), Duration::from_millis(52)),
            ("frame-00002.png".to_owned(), Duration::from_millis(100)),
        ];
        let list = concat_list(&frames, FRAME_GAP);
        assert_eq!(
            list,
            "ffconcat version 1.0\nfile 'frame-00000.png'\nduration 0.052\nfile 'frame-00001.png'\nduration 0.048\n\
             file 'frame-00002.png'\nduration 0.050\nfile 'frame-00002.png'\n"
        );
    }

    #[test]
    fn no_frames_make_an_empty_list() {
        assert_eq!(concat_list(&[], FRAME_GAP), "ffconcat version 1.0\n");
    }

    fn frame(name: &str, milliseconds: u64) -> (String, Duration) {
        (name.to_owned(), Duration::from_millis(milliseconds))
    }

    #[test]
    fn a_single_frame_lasts_the_given_time_and_is_named_twice() {
        let list = concat_list(&[frame("frame-00000.png", 0)], Duration::from_millis(200));
        assert_eq!(
            list,
            "ffconcat version 1.0\nfile 'frame-00000.png'\nduration 0.200\nfile 'frame-00000.png'\n"
        );
    }

    #[test]
    fn frames_taken_out_of_order_last_no_time_instead_of_underflowing() {
        let frames = [frame("a.png", 100), frame("b.png", 40)];
        let list = concat_list(&frames, FRAME_GAP);
        assert!(list.contains("file 'a.png'\nduration 0.000\n"));
        assert!(list.contains("file 'b.png'\nduration 0.050\n"));
    }

    #[test]
    fn durations_are_rounded_to_three_decimals() {
        let frames = [
            ("a.png".to_owned(), Duration::ZERO),
            ("b.png".to_owned(), Duration::from_micros(51_678)),
            ("c.png".to_owned(), Duration::from_micros(51_678 + 1_234)),
        ];
        let list = concat_list(&frames, Duration::from_micros(49_999));
        assert!(list.contains("duration 0.052\n"));
        assert!(list.contains("duration 0.001\n"));
        assert!(list.contains("duration 0.050\n"));
    }

    #[test]
    fn a_zero_last_duration_is_written_as_zero() {
        let list = concat_list(&[frame("a.png", 0)], Duration::ZERO);
        assert!(list.contains("duration 0.000\n"));
    }

    #[test]
    fn names_with_spaces_are_kept_inside_the_quotes() {
        let list = concat_list(&[frame("my frame 1.png", 0)], FRAME_GAP);
        assert_eq!(list.matches("file 'my frame 1.png'\n").count(), 2);
    }

    #[test]
    fn the_list_has_one_file_line_per_frame_plus_the_repeated_last() {
        let frames: Vec<(String, Duration)> = (0..10)
            .map(|index| (format!("frame-{index:05}.png"), Duration::from_millis(index * 50)))
            .collect();
        let list = concat_list(&frames, FRAME_GAP);
        assert_eq!(list.lines().filter(|line| line.starts_with("file ")).count(), 11);
        assert_eq!(list.lines().filter(|line| line.starts_with("duration ")).count(), 10);
        assert!(list.starts_with("ffconcat version 1.0\n"));
        assert!(list.ends_with("file 'frame-00009.png'\n"));
    }

    /// Known gap, not a fix: a quote in a name ends the quoted name early for ffmpeg. The
    /// recorder only makes `frame-NNNNN.png`, so this is pinned as the current behaviour.
    #[test]
    fn a_quote_in_a_name_is_escaped_for_ffmpeg() {
        let list = concat_list(&[frame("it's.png", 0)], FRAME_GAP);
        assert!(list.contains("file 'it'\\''s.png'\n"), "{list}");
    }
}
