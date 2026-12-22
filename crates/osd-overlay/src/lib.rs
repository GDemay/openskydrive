//! The on-screen overlay: annotations the model draws and the agent cursor.
//!
//! [`Scene`] is the platform-independent bookkeeping. On macOS, [`install`] creates the
//! click-through window on the main thread and returns an [`OverlayHandle`] that any thread can
//! use to draw.

pub mod caption;
pub mod chip_text;
pub mod cursor;
mod scene;

#[cfg(target_os = "macos")]
mod confirm;
#[cfg(target_os = "macos")]
mod cursor_layer;
#[cfg(target_os = "macos")]
mod window;

pub use cursor::Mood;
pub use scene::{Scene, SceneChange, ShapeKey};

#[cfg(target_os = "macos")]
pub use handle::{OverlayHandle, install, install_on_display};

#[cfg(target_os = "macos")]
mod handle {
    use crate::cursor::Mood;
    use crate::window::OverlayWindow;
    use dispatch2::DispatchQueue;
    use objc2::MainThreadMarker;
    use objc2_core_foundation::CGSize;
    use osd_command::{Command, Point};
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    /// How often a question on the chip checks for a stop while it waits.
    /// How long [`OverlayHandle::ask`] waits for the main thread to hide the chip.
    #[cfg(target_os = "macos")]
    const HIDE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);
    const ASK_POLL: Duration = Duration::from_millis(250);

    /// How long to wait for the main thread to render a snapshot.
    const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

    thread_local! {
        /// The overlay lives on the main thread, where AppKit requires windows to be used.
        static OVERLAY: RefCell<Option<OverlayWindow>> = const { RefCell::new(None) };
        /// The confirm chip, made the first time it is needed.
        static CHIP: RefCell<Option<crate::confirm::ConfirmChip>> = const { RefCell::new(None) };
    }

    /// Creates the overlay window on the main thread and shows it.
    ///
    /// `points_per_pixel` is how many screen points one picture pixel covers. Returns `None`
    /// when there is no screen to draw on.
    pub fn install(mtm: MainThreadMarker, points_per_pixel: f64) -> Option<OverlayHandle> {
        install_on_display(mtm, None, points_per_pixel)
    }

    /// Creates the overlay window on `display_id` (or the primary display when `None`).
    pub fn install_on_display(
        mtm: MainThreadMarker,
        display_id: Option<u32>,
        points_per_pixel: f64,
    ) -> Option<OverlayHandle> {
        let window = OverlayWindow::new_for_display(mtm, display_id, points_per_pixel)?;
        let window_number = window.window_number();
        OVERLAY.with(|overlay| overlay.replace(Some(window)));
        if let Some(id) = display_id {
            CHIP.with(|chip| {
                if let Some(chip) = chip.borrow().as_ref() {
                    chip.move_to_display(mtm, id);
                }
            });
        }
        Some(OverlayHandle { window_number })
    }

    /// A handle for drawing on the overlay from any thread.
    ///
    /// Every call is forwarded to the main thread and returns immediately.
    #[derive(Debug, Clone, Copy)]
    pub struct OverlayHandle {
        window_number: isize,
    }

    impl OverlayHandle {
        /// The overlay's window number, used to keep it out of screen captures.
        pub fn window_number(&self) -> isize {
            self.window_number
        }

        /// Applies a drawing command. Commands that are not annotations are ignored.
        pub fn apply(&self, command: Command) {
            Self::on_main(move |overlay| overlay.apply(&command));
        }

        /// Moves the agent cursor to a picture position.
        pub fn set_cursor(&self, point: Point) {
            Self::on_main(move |overlay| overlay.set_cursor(point));
        }

        /// Takes the agent cursor off the screen until it is next given a position.
        pub fn hide_cursor(&self) {
            Self::on_main(OverlayWindow::hide_cursor);
        }

        /// Shows a click where the agent cursor is.
        pub fn click_cursor(&self) {
            Self::on_main(OverlayWindow::click_cursor);
        }

        /// Shows on the agent cursor what the assistant is doing.
        pub fn set_cursor_mood(&self, mood: Mood) {
            Self::on_main(move |overlay| overlay.set_cursor_mood(mood));
        }

        /// Shows how loud the person (while listening) or the assistant (while speaking)
        /// is, from 0 to 1. Meant to be called about 30 times a second.
        pub fn set_cursor_level(&self, level: f64) {
            Self::on_main(move |overlay| overlay.set_cursor_level(level));
        }

        /// Shows a line about the running task in a pill at the top of the screen; `None`
        /// takes it away. Drawings and `clear` leave it alone.
        pub fn set_hud(&self, line: Option<String>) {
            Self::on_main(move |overlay| overlay.set_hud(line.as_deref()));
        }

        /// Shows an arc around the agent cursor that fills as `done` of `total` steps are
        /// finished; `None`, or no steps, takes it away.
        pub fn set_cursor_progress(&self, steps: Option<(u32, u32)>) {
            let done = steps.and_then(|(done, total)| crate::cursor::progress_fraction(done, total));
            Self::on_main(move |overlay| overlay.set_cursor_progress(done));
        }

        /// Turns the agent cursor on or off. Drawings are not affected.
        pub fn set_cursor_enabled(&self, is_enabled: bool) {
            Self::on_main(move |overlay| overlay.set_cursor_enabled(is_enabled));
        }

        /// Lets screen recordings see the drawings. The caller must then keep this app's
        /// windows out of the pictures it takes for the model.
        pub fn set_visible_in_recordings(&self, is_visible: bool) {
            Self::on_main(move |overlay| overlay.set_visible_in_recordings(is_visible));
        }

        /// Updates how many screen points one picture pixel covers.
        pub fn set_points_per_pixel(&self, points_per_pixel: f64) {
            Self::on_main(move |overlay| overlay.set_points_per_pixel(points_per_pixel));
        }

        /// Moves the overlay and confirmation chip onto `display_id` with `points_per_pixel`.
        pub fn set_display(&self, display_id: u32, points_per_pixel: f64) {
            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else { return };
                OVERLAY.with(|overlay| {
                    if let Some(window) = overlay.borrow_mut().as_mut() {
                        window.set_display(mtm, display_id, points_per_pixel);
                    }
                });
                CHIP.with(|chip| {
                    if let Some(chip) = chip.borrow().as_ref() {
                        chip.move_to_display(mtm, display_id);
                    }
                });
            });
        }

        /// Renders the overlay to a PNG file, with every drawing complete, and waits until
        /// it is written.
        ///
        /// Must not be called from the main thread, which is where the rendering happens.
        ///
        /// # Errors
        /// Returns a description of the failure, including the main thread not answering.
        pub fn snapshot_png(&self, path: PathBuf) -> Result<(), String> {
            Self::snapshot(path, false, None)
        }

        /// As [`OverlayHandle::snapshot_png`], but of this very instant: animations are shown
        /// part-way through, as they are on screen.
        ///
        /// # Errors
        /// Returns a description of the failure, including the main thread not answering.
        pub fn snapshot_moment_png(&self, path: PathBuf) -> Result<(), String> {
            Self::snapshot(path, true, None)
        }

        /// As [`OverlayHandle::snapshot_moment_png`], of only a box `width` by `height`
        /// screen points centred on the picture position `centre`: quick enough to be the
        /// frames of a recording.
        ///
        /// # Errors
        /// Returns a description of the failure, including the main thread not answering.
        pub fn snapshot_moment_region_png(
            &self,
            path: PathBuf,
            centre: Point,
            (width, height): (f64, f64),
        ) -> Result<(), String> {
            Self::snapshot(path, true, Some((centre, CGSize::new(width, height))))
        }

        fn snapshot(
            path: PathBuf,
            is_in_motion: bool,
            region: Option<(Point, CGSize)>,
        ) -> Result<(), String> {
            let (sender, receiver) = mpsc::channel();
            Self::on_main(move |overlay| {
                // The receiver only disappears if the caller gave up waiting.
                let _ = sender.send(overlay.snapshot_region_png(&path, is_in_motion, region));
            });
            receiver
                .recv_timeout(SNAPSHOT_TIMEOUT)
                .map_err(|_| "the main thread did not render the snapshot in time".to_owned())?
        }

        /// Shows the confirm chip with `question` and waits up to `timeout` for the person to
        /// click Allow or Don't. Any other outcome is no: the time running out, `should_stop`
        /// turning true, no screen, or the main thread not answering. Blocks the calling
        /// thread, never the main one.
        pub fn ask(&self, question: &str, timeout: Duration, should_stop: &dyn Fn() -> bool) -> bool {
            let (sender, receiver) = mpsc::channel();
            let deadline = std::time::Instant::now() + timeout;
            let text = crate::chip_text::chip_text(question, timeout.as_secs());
            Self::on_chip(move |chip| chip.show(&text, sender));
            let answer = loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() || should_stop() {
                    break false;
                }
                let shown_seconds = left.as_secs();
                match receiver.recv_timeout(left.min(ASK_POLL)) {
                    Ok(answer) => break answer,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break false,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let seconds_left =
                            deadline.saturating_duration_since(std::time::Instant::now()).as_secs();
                        if seconds_left != shown_seconds {
                            let text = crate::chip_text::chip_text(question, seconds_left);
                            Self::on_chip(move |chip| chip.set_text(&text));
                        }
                    }
                }
            };
            // Gone before the step goes on: it would otherwise be read, or clicked, as part of
            // the app under it. No chip (no screen) drops the sender at once.
            let (hidden, is_hidden) = std::sync::mpsc::channel::<()>();
            Self::on_chip(move |chip| {
                chip.hide();
                let _ = hidden.send(());
            });
            let _ = is_hidden.recv_timeout(HIDE_WAIT);
            answer
        }

        fn on_chip(work: impl FnOnce(&crate::confirm::ConfirmChip) + Send + 'static) {
            DispatchQueue::main().exec_async(move || {
                CHIP.with(|chip| {
                    let mut chip = chip.borrow_mut();
                    if chip.is_none() {
                        // This closure runs on the main queue, so the marker is always there.
                        let Some(mtm) = MainThreadMarker::new() else { return };
                        *chip = crate::confirm::ConfirmChip::new(mtm);
                    }
                    match chip.as_ref() {
                        Some(chip) => work(chip),
                        None => tracing::warn!("the confirm chip could not be made: no screen"),
                    }
                });
            });
        }

        fn on_main(work: impl FnOnce(&mut OverlayWindow) + Send + 'static) {
            DispatchQueue::main().exec_async(move || {
                OVERLAY.with(|overlay| match overlay.borrow_mut().as_mut() {
                    Some(window) => work(window),
                    None => tracing::warn!("overlay command dropped: the overlay is not installed"),
                });
            });
        }
    }
}
