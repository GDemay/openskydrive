//! The teaching blackboard: a chalkboard page shown over a dimmed screen, which the model
//! fills one step at a time with diagrams, formulas, code and notes through the `board` tool.
//!
//! The logic is platform-independent: [`tool`] reads the model's calls, [`state`] keeps
//! what the board holds and words the results, [`page`] builds the messages to the page and
//! reads its answers, and [`layout`] places the board. On macOS, [`install`] makes the
//! window with its web view on the main thread and returns a [`BoardHandle`] any thread can
//! use.

pub mod drill;
pub mod frame;
pub mod layout;
pub mod lesson;
pub mod notes;
pub mod page;
pub mod save;
pub mod state;
pub mod tool;

#[cfg(target_os = "macos")]
mod window;

pub use tool::{Block, BoardCall, Request, TOOL_NAME, parse_call, parse_request, spec};

#[cfg(target_os = "macos")]
pub use handle::{BoardHandle, LessonStage, Outcome, Placement, install};

use std::path::{Path, PathBuf};

/// The page's folder inside the app bundle, relative to the folder of the executable.
const BUNDLED_FOLDER: &str = "../Resources/board";

/// The folder holding the page, `index.html` and everything it loads: the app bundle's
/// `Resources/board` next to `executable`, else this crate's `web` folder for runs from the
/// source tree in a development build. `None` when neither holds the page.
pub fn web_folder(executable: &Path) -> Option<PathBuf> {
    let bundled = executable.parent().map(|folder| folder.join(BUNDLED_FOLDER));
    // Only a development build looks in the source tree: a released binary must never load a
    // page from a path that existed on the machine that built it.
    let source = cfg!(debug_assertions).then(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("web"));
    bundled
        .into_iter()
        .chain(source)
        .find(|folder| folder.join("index.html").is_file())
        .and_then(|folder| folder.canonicalize().ok())
}

#[cfg(target_os = "macos")]
mod handle {
    use crate::layout::Rect;
    use crate::page::PageReply;
    use crate::state::{BoardContents, Generation, NO_ANSWER, STOPPED, Stops};
    use crate::tool::BoardCall;
    use crate::window::BoardWindow;
    use dispatch2::DispatchQueue;
    use objc2::MainThreadMarker;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    thread_local! {
        /// The board lives on the main thread, where AppKit and WebKit must be used.
        static BOARD: RefCell<Option<BoardWindow>> = const { RefCell::new(None) };
    }

    /// The stops so far. One board per process, like `BOARD`, so one count; it is atomic
    /// because a stop raises it on the thread that sees the stop, before the hide is queued.
    static STOPS: Stops = Stops::new();

    /// Where the board's window goes.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Placement {
        /// Over the primary display, shown while the board is open.
        Screen,
        /// Far off every display and always ordered in, so the page renders without anything
        /// appearing on the screen: for checks and measurements.
        Offscreen,
    }

    /// What came of a call.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Outcome {
        /// The short result for the model.
        pub text: String,
        /// The page's own answer, when one came in time.
        pub reply: Option<PageReply>,
    }

    /// How a lesson's `open` is staged: placed around the video, with the paused frame pinned,
    /// and showing that the lesson is still being written.
    #[derive(Debug, Clone, Default, PartialEq)]
    pub struct LessonStage {
        /// Where the video is on the screen, in points from the top-left, if one was found.
        pub video: Option<Rect>,
        /// The paused frame as a JPEG from this app's own capture; never from a model.
        pub pin_jpeg: Option<Vec<u8>>,
        /// True while the lesson is being written.
        pub is_thinking: bool,
    }

    /// Creates the board's window on the main thread and starts loading its page. The board
    /// stays hidden until it is opened. Returns `None` when there is no screen or the page's
    /// files cannot be found.
    pub fn install(mtm: MainThreadMarker, placement: Placement) -> Option<BoardHandle> {
        let executable = std::env::current_exe().ok()?;
        let Some(folder) = crate::web_folder(&executable) else {
            tracing::warn!("the board's page was not found; the board is off");
            return None;
        };
        let window = BoardWindow::new(mtm, &folder, placement)?;
        BOARD.with(|board| board.replace(Some(window)));
        Some(BoardHandle { _private: () })
    }

    /// A handle for using the board from any thread but the main one.
    #[derive(Debug, Clone, Copy)]
    pub struct BoardHandle {
        _private: (),
    }

    impl BoardHandle {
        /// Carries out `call` and waits up to `timeout` for the page's answer.
        ///
        /// Must not be called from the main thread, which is where the page answers.
        pub fn call(&self, call: BoardCall, timeout: Duration) -> Outcome {
            self.call_unless_stopped(call, self.generation(), timeout)
        }

        /// The stop count now. Read it before checking that a call is still wanted, and pass
        /// it to [`Self::call_unless_stopped`].
        pub fn generation(&self) -> Generation {
            STOPS.now()
        }

        /// As [`Self::call`], but the call is refused on the main thread when a [`Self::hide`]
        /// came after `since` was read: checking and drawing are then one step as far as a
        /// stop is concerned, so a stop can never be followed by a board drawn for before it.
        pub fn call_unless_stopped(&self, call: BoardCall, since: Generation, timeout: Duration) -> Outcome {
            self.call_staged(call, None, since, timeout)
        }

        /// As [`Self::call_unless_stopped`], with `stage` placing an `open` for a lesson.
        pub fn call_staged(
            &self,
            call: BoardCall,
            stage: Option<LessonStage>,
            since: Generation,
            timeout: Duration,
        ) -> Outcome {
            let (sender, receiver) = mpsc::channel();
            Self::on_main(move |board| {
                if !STOPS.is_current(since) {
                    let _ = sender.send(Outcome { text: STOPPED.to_owned(), reply: None });
                    return;
                }
                board.call(call, stage, sender);
            });
            receiver
                .recv_timeout(timeout)
                .unwrap_or_else(|_| Outcome { text: NO_ANSWER.to_owned(), reply: None })
        }

        /// Hides the board at once and empties it, as after a stop. Returns immediately.
        pub fn hide(&self) {
            // Counted here, before the hide is queued, so any call queued after it whose
            // stamp is older is refused, whatever order the main thread runs them in.
            STOPS.stop();
            Self::on_main(BoardWindow::hide);
        }

        /// Says what on the board is under the person's mouse pointer and circles it, unless a
        /// stop came after `since` was read. Waits up to `timeout` for the page.
        pub fn point(&self, since: Generation, timeout: Duration) -> Outcome {
            let (sender, receiver) = mpsc::channel();
            Self::on_main(move |board| {
                if !STOPS.is_current(since) {
                    let _ = sender.send(Outcome { text: STOPPED.to_owned(), reply: None });
                    return;
                }
                board.point(sender);
            });
            receiver
                .recv_timeout(timeout)
                .unwrap_or_else(|_| Outcome { text: NO_ANSWER.to_owned(), reply: None })
        }

        /// What the board and the boards set aside under it hold, or `None` when the main
        /// thread did not answer within `timeout`.
        pub fn contents(&self, timeout: Duration) -> Option<BoardContents> {
            let (sender, receiver) = mpsc::channel();
            Self::on_main(move |board| {
                let _ = sender.send(board.contents());
            });
            receiver.recv_timeout(timeout).ok()
        }

        /// A PDF of the whole board, every step laid out one under another, unless a stop came
        /// after `since` was read. Each of its three parts waits up to `timeout`.
        ///
        /// # Errors
        /// Returns a description when the board could not be laid out or the PDF not made.
        pub fn export_pdf(&self, since: Generation, timeout: Duration) -> Result<Vec<u8>, String> {
            use crate::tool::BoardCall;
            let laid_out = self.call_unless_stopped(BoardCall::Sheet { is_on: true }, since, timeout);
            let Some(rect) = laid_out.reply.as_ref().and_then(|reply| reply.sheet) else {
                // Whatever went wrong, the copy is taken away again.
                self.call_unless_stopped(BoardCall::Sheet { is_on: false }, since, timeout);
                return Err(laid_out.text);
            };
            let (sender, receiver) = mpsc::channel();
            Self::on_main(move |board| {
                if STOPS.is_current(since) {
                    board.create_pdf(rect, sender);
                } else {
                    let _ = sender.send(Err(STOPPED.to_owned()));
                }
            });
            let pdf = receiver.recv_timeout(timeout).map_err(|_| "the PDF was not made in time".to_owned());
            self.call_unless_stopped(BoardCall::Sheet { is_on: false }, since, timeout);
            pdf?
        }

        /// True once the page has loaded and can take calls.
        pub fn is_ready(&self) -> bool {
            let (sender, receiver) = mpsc::channel();
            Self::on_main(move |board| {
                let _ = sender.send(board.is_ready());
            });
            receiver.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
        }

        /// Renders the page to a PNG file and waits up to `timeout` until it is written.
        ///
        /// # Errors
        /// Returns a description of the failure, including the main thread not answering.
        pub fn snapshot_png(&self, path: PathBuf, timeout: Duration) -> Result<(), String> {
            let (sender, receiver) = mpsc::channel();
            Self::on_main(move |board| board.snapshot_png(path, sender));
            receiver.recv_timeout(timeout).map_err(|_| "the snapshot was not taken in time".to_owned())?
        }

        fn on_main(work: impl FnOnce(&mut BoardWindow) + Send + 'static) {
            DispatchQueue::main().exec_async(move || {
                BOARD.with(|board| match board.borrow_mut().as_mut() {
                    Some(window) => work(window),
                    None => tracing::warn!("board call dropped: the board is not installed"),
                });
            });
        }
    }

    /// Takes in what the page posted. Called by the message handler on the main thread.
    pub(crate) fn on_page_message(text: &str) {
        BOARD.with(|board| match board.try_borrow_mut() {
            Ok(mut board) => {
                if let Some(window) = board.as_mut() {
                    window.on_page_message(text);
                }
            }
            // Messages arrive from the run loop, never while the board is in use; if one did,
            // dropping it only costs a timeout.
            Err(_) => tracing::warn!("a board message came while the board was busy"),
        });
    }

    /// The page's content process ended: load the page again.
    pub(crate) fn on_page_lost() {
        BOARD.with(|board| {
            if let Ok(mut board) = board.try_borrow_mut()
                && let Some(window) = board.as_mut()
            {
                window.reload();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_page_is_found_from_any_executable() {
        let folder = web_folder(Path::new("/nonexistent/bin/openskydrive")).expect("the source page");
        assert!(folder.join("index.html").is_file());
        assert!(folder.ends_with("web"));
    }

    #[test]
    fn the_bundled_page_comes_first() {
        let app = std::env::temp_dir().join(format!("osd-board-test-{}", std::process::id()));
        let board = app.join("Contents/Resources/board");
        std::fs::create_dir_all(&board).expect("a folder");
        std::fs::create_dir_all(app.join("Contents/MacOS")).expect("a folder");
        std::fs::write(board.join("index.html"), "<!DOCTYPE html>").expect("a page");
        let found = web_folder(&app.join("Contents/MacOS/openskydrive"));
        let _ = std::fs::remove_dir_all(&app);
        assert!(found.is_some_and(|folder| folder.ends_with("Contents/Resources/board")));
    }

    #[test]
    fn the_page_loads_nothing_from_outside_its_folder() {
        let folder = web_folder(Path::new("/x/y")).expect("the source page");
        let html = std::fs::read_to_string(folder.join("index.html")).expect("index.html");
        assert!(html.contains("default-src 'none'") && html.contains("script-src 'self'"));
        for remote in ["http:", "https:", "//cdn", "@import"] {
            assert!(!html.contains(remote), "index.html refers to {remote}");
        }
        let script = std::fs::read_to_string(folder.join("board.js")).expect("board.js");
        for sink in ["eval(", "new Function", "fetch(", "XMLHttpRequest", "document.write"] {
            assert!(!script.contains(sink), "board.js uses {sink}");
        }
        assert!(script.contains("securityLevel: 'strict'") && script.contains("trust: false"));
        // A diagram's own config may not turn HTML labels on or restyle the page.
        let secure = script.split("secure: [").nth(1).and_then(|rest| rest.split(']').next());
        let secure = secure.expect("a secure list in mermaid.initialize");
        for key in ["'securityLevel'", "'htmlLabels'", "'themeCSS'", "'themeVariables'", "'fontFamily'"] {
            assert!(secure.contains(key), "{key} is not in Mermaid's secure list");
        }
    }
}
