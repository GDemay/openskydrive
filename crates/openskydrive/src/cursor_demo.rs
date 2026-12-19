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
use std::path::PathBuf;
use std::time::Duration;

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

/// Shows the demo and exits. With `snapshots`, also writes PNGs of the overlay into that
/// folder: two moments of each mood, one of a flight and one of a click.
///
/// # Errors
/// Returns an error when not on the main thread or when there is no screen.
pub fn run(snapshots: Option<PathBuf>) -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().context("the overlay must be started on the main thread")?;
    let geometry = runner::default_geometry(None);
    let app = NSApplication::sharedApplication(mtm);
    // An accessory app shows windows but has no Dock icon and never takes focus.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let overlay = osd_overlay::install(mtm, geometry.points_per_pixel)
        .context("there is no screen to draw the overlay on")?;
    let centre = Point::new(geometry.width / 2.0, geometry.height / 2.0);
    std::thread::spawn(move || {
        play(overlay, centre, snapshots.as_deref());
        std::process::exit(0);
    });
    app.run();
    Ok(())
}

fn play(overlay: OverlayHandle, centre: Point, snapshots: Option<&std::path::Path>) {
    overlay.set_cursor(centre);
    for (mood, name) in MOODS {
        overlay.set_cursor_mood(mood);
        // Drawn after the mood starts on purpose: a drawing must not stop the cursor's movement.
        label(overlay, centre, name);
        if matches!(mood, Mood::Listening | Mood::Speaking) {
            pretend_voice(overlay);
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

/// Feeds the cursor a voice level for a mood's time: syllables about five a second, louder
/// and softer, so listening and speaking can be seen reacting without a microphone.
fn pretend_voice(overlay: OverlayHandle) {
    let tick = Duration::from_millis(33);
    let ticks = MOOD_TIME.as_millis() / tick.as_millis();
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
fn snapshot(overlay: OverlayHandle, folder: Option<&std::path::Path>, name: &str) {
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
