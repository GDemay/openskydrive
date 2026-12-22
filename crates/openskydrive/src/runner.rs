//! The `run` subcommand: executes commands read from standard input.

use crate::RunOptions;
use anyhow::Context;
use core_graphics::display::CGDisplay;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use osd_command::{Command, MoveTarget, WindowAction, parse_line};
use osd_input::macos::{CgSink, main_display_geometry};
use osd_input::{Executor, ExecutorConfig, InputError, PictureGeometry, ScreenPoint};
use osd_overlay::OverlayHandle;
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Exit status used when the run is interrupted by a signal, following shell convention.
const INTERRUPTED_EXIT_CODE: i32 = 130;

/// Set once the process is exiting on a signal. Nothing may clear the executor's cancel flag
/// after this.
pub(crate) static IS_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

/// The executor is shared with the signal handler so held input can be released on interrupt.
pub(crate) type SharedExecutor = Arc<Mutex<Executor<CgSink>>>;

/// Runs the overlay on the main thread and executes stdin commands on a worker thread.
///
/// # Errors
/// Returns an error when not on the main thread, when there is no screen, or when input is
/// requested without Accessibility permission.
pub fn run(options: RunOptions) -> anyhow::Result<()> {
    let mtm = MainThreadMarker::new().context("the overlay must be started on the main thread")?;
    remember_usable_area(mtm);
    let geometry = picture_geometry(options.picture_width);
    let executor = if options.no_input {
        None
    } else {
        let sink = CgSink::new().context("cannot post input; run `openskydrive doctor`")?;
        Some(Arc::new(Mutex::new(Executor::new(sink, geometry, ExecutorConfig::default()))))
    };
    release_input_on_interrupt(executor.clone())?;

    let app = NSApplication::sharedApplication(mtm);
    // An accessory app shows windows but has no Dock icon and never takes focus.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let overlay = osd_overlay::install(mtm, geometry.points_per_pixel)
        .context("there is no screen to draw the overlay on")?;

    let linger = Duration::from_secs_f64(options.linger.min(3600.0));
    let snapshot = options.snapshot;
    std::thread::spawn(move || {
        let worker = Worker { geometry, executor, overlay };
        let succeeded = worker.run_stdin();
        write_snapshot(&overlay, snapshot);
        std::thread::sleep(linger);
        std::process::exit(if succeeded { 0 } else { 1 });
    });
    app.run();
    Ok(())
}

/// On Ctrl-C or termination, stops execution and lifts every held key and button before exiting.
pub(crate) fn release_input_on_interrupt(executor: Option<SharedExecutor>) -> anyhow::Result<()> {
    // The flag is fetched now, while nothing else holds the lock: at interrupt time a running
    // command may be holding it, and setting the flag is what makes that command let go.
    let cancel = executor.as_ref().map(|executor| lock(executor).cancel_flag());
    ctrlc::set_handler(move || {
        IS_SHUTTING_DOWN.store(true, Ordering::SeqCst);
        crate::session_log::record("end", "stopped by a signal");
        if let (Some(executor), Some(cancel)) = (&executor, &cancel) {
            cancel.store(true, Ordering::Relaxed);
            if let Err(error) = lock(executor).release_all() {
                tracing::error!(%error, "could not release held input");
            }
        }
        // Added MCP servers run in their own process groups: the signal does not reach them.
        osd_mcp::kill_all();
        std::process::exit(INTERRUPTED_EXIT_CODE);
    })
    .context("could not install the interrupt handler")
}

/// Locks the executor, continuing even if another thread panicked while holding the lock:
/// releasing held input matters more than the poisoned state.
pub(crate) fn lock(executor: &SharedExecutor) -> MutexGuard<'_, Executor<CgSink>> {
    executor.lock().unwrap_or_else(PoisonError::into_inner)
}

fn write_snapshot(overlay: &OverlayHandle, path: Option<PathBuf>) {
    let Some(path) = path else {
        return;
    };
    match overlay.snapshot_png(path.clone()) {
        Ok(()) => tracing::info!(path = %path.display(), "overlay snapshot written"),
        Err(error) => tracing::error!(error, "overlay snapshot failed"),
    }
}

/// Geometry for a picture that covers the main display at the requested pixel width.
fn picture_geometry(picture_width: Option<f64>) -> PictureGeometry {
    let bounds = CGDisplay::main().bounds();
    let (width, height) = geometry_size(bounds.size.width, bounds.size.height, picture_width);
    main_display_geometry(width, height)
}

fn geometry_size(display_width: f64, display_height: f64, picture_width: Option<f64>) -> (f64, f64) {
    let valid = [display_width, display_height].into_iter().all(|v| v.is_finite() && v > 0.0);
    let (dw, dh) = if valid { (display_width, display_height) } else { (1280.0, 800.0) };
    let width = picture_width.filter(|w| (64.0..=100_000.0).contains(w)).unwrap_or(dw);
    (width, width * (dh / dw))
}

/// How long an opened app may take to come to the front.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// Time for the app's window to appear once it is in front.
const OPEN_SETTLE: Duration = Duration::from_millis(400);

/// The usable part of every connected display, read once on the main thread at start.
static USABLE_AREAS: std::sync::OnceLock<Vec<(u32, osd_inspect::Frame)>> = std::sync::OnceLock::new();

/// Reads the usable part of every screen for later `window` commands. Call it on the main
/// thread before any command runs.
pub fn remember_usable_area(mtm: MainThreadMarker) {
    let _ = USABLE_AREAS.set(osd_inspect::macos::usable_areas(mtm));
}

/// Picks which display's usable area contains `window_frame` (by center point), falling back
/// to the first (primary) display.
fn area_for_window(
    areas: &[(u32, osd_inspect::Frame)],
    window_frame: Option<osd_inspect::Frame>,
) -> Option<(usize, u32, osd_inspect::Frame)> {
    if areas.is_empty() {
        return None;
    }
    if let Some(win) = window_frame {
        let cx = win.x + win.width / 2.0;
        let cy = win.y + win.height / 2.0;
        if let Some((index, &(id, area))) = areas.iter().enumerate().find(|(_, (_, area))| {
            cx >= area.x && cx <= area.x + area.width && cy >= area.y && cy <= area.y + area.height
        }) {
            return Some((index, id, area));
        }
    }
    areas.first().map(|&(id, area)| (0, id, area))
}

/// Carries out `window ACTION` on the frontmost window and says what happened.
///
/// # Errors
/// Returns a message for the model when the window could not be changed.
pub fn arrange_window(action: WindowAction) -> Result<String, String> {
    use osd_inspect::{Placement, WindowChange, placed};
    let areas = USABLE_AREAS.get().map(Vec::as_slice).unwrap_or_default();
    let window_frame = osd_inspect::macos::frontmost_window_frame();
    let current = area_for_window(areas, window_frame);
    let place = |placement| {
        let (_, _, area) = current.ok_or("the screen's size is not known")?;
        Ok::<_, String>(WindowChange::Place(placed(area, placement)))
    };
    let (change, done) = match action {
        WindowAction::Left => {
            (place(Placement::LeftHalf)?, "The window fills the left half of the screen.".to_owned())
        }
        WindowAction::Right => {
            (place(Placement::RightHalf)?, "The window fills the right half of the screen.".to_owned())
        }
        WindowAction::Top => {
            (place(Placement::TopHalf)?, "The window fills the top half of the screen.".to_owned())
        }
        WindowAction::Bottom => {
            (place(Placement::BottomHalf)?, "The window fills the bottom half of the screen.".to_owned())
        }
        WindowAction::TopLeft => {
            (place(Placement::TopLeft)?, "The window fills the top-left quarter of the screen.".to_owned())
        }
        WindowAction::TopRight => {
            (place(Placement::TopRight)?, "The window fills the top-right quarter of the screen.".to_owned())
        }
        WindowAction::BottomLeft => (
            place(Placement::BottomLeft)?,
            "The window fills the bottom-left quarter of the screen.".to_owned(),
        ),
        WindowAction::BottomRight => (
            place(Placement::BottomRight)?,
            "The window fills the bottom-right quarter of the screen.".to_owned(),
        ),
        WindowAction::Center => {
            (place(Placement::Center)?, "The window is centered on the screen.".to_owned())
        }
        WindowAction::LeftThird => {
            (place(Placement::LeftThird)?, "The window fills the left third of the screen.".to_owned())
        }
        WindowAction::CenterThird => {
            (place(Placement::CenterThird)?, "The window fills the center third of the screen.".to_owned())
        }
        WindowAction::RightThird => {
            (place(Placement::RightThird)?, "The window fills the right third of the screen.".to_owned())
        }
        WindowAction::NextDisplay => {
            if areas.len() < 2 {
                return Err("only one display is connected".to_owned());
            }
            let (current_index, _, _) = current.ok_or("the screen's size is not known")?;
            let next_index = (current_index + 1) % areas.len();
            let (_, target_area) = areas[next_index];
            let target_frame = match window_frame {
                Some(win) if win.width > 1.0 && win.height > 1.0 => {
                    let width = win.width.min(target_area.width);
                    let height = win.height.min(target_area.height);
                    osd_inspect::Frame {
                        x: target_area.x + ((target_area.width - width) / 2.0).floor(),
                        y: target_area.y + ((target_area.height - height) / 2.0).floor(),
                        width,
                        height,
                    }
                }
                _ => placed(target_area, Placement::Center),
            };
            (WindowChange::Place(target_frame), format!("Moved the window to display {}.", next_index + 1))
        }
        WindowAction::Maximize => (place(Placement::Full)?, "The window fills the screen.".to_owned()),
        WindowAction::Minimize => (WindowChange::Minimize, "The window is in the Dock.".to_owned()),
        WindowAction::Close => (WindowChange::Close, "The window is closed.".to_owned()),
    };
    osd_inspect::macos::change_frontmost_window(change).map_err(|error| error.to_string())?;
    Ok(done)
}

/// Brings an app to the front by name, starting it if needed, and waits until it is there.
/// Returns the name of the app that ended up in front.
///
/// The name comes from the model. It is passed as one argument to the system's own `open`
/// tool, never through a shell, and the parser only lets plain names through.
///
/// # Errors
/// Returns a message for the model when no such app exists or it does not come forward.
pub fn open_app(name: &str) -> Result<String, String> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let Some(app) =
        crate::batch::app_locations(name, home.as_deref()).into_iter().find(|place| place.is_dir())
    else {
        return Err(format!("there is no app named `{name}` in the Applications folders"));
    };
    let Some(wanted) = osd_inspect::macos::bundle_id_at(&app) else {
        return Err(format!("`{name}` could not be identified as an app"));
    };
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-a")
        .arg(&app)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| format!("could not run the system's open tool: {error}"))?;
    if !status.success() {
        return Err(format!("`{name}` could not be opened"));
    }
    let deadline = std::time::Instant::now() + OPEN_TIMEOUT;
    loop {
        let now = osd_inspect::macos::frontmost_app();
        if crate::batch::is_app_in_front(&wanted, now.as_ref().and_then(|app| app.bundle_id.as_deref())) {
            std::thread::sleep(OPEN_SETTLE);
            return Ok(now.map_or_else(|| name.to_owned(), |app| app.name));
        }
        if std::time::Instant::now() >= deadline {
            let current = now.map_or_else(|| "unknown".to_owned(), |app| app.name);
            return Err(format!(
                "`{name}` is still starting and is not in front yet; the frontmost app is {current}. \
                 Wait, then check a new picture before typing, because it may come forward at any moment"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Opens `address` (already checked to be an http or https address) in the default browser.
/// The open tool returns before the browser comes forward, so this waits up to
/// [`ADDRESS_FRONT_WAIT`] for the page to be in front (see [`crate::batch::is_page_in_front`]),
/// checking `should_stop` as it goes. Returns the name of the app then in front.
///
/// # Errors
/// Returns a description when the system's open tool fails, when nothing came forward in
/// time, or `should_stop`'s reason; after the page was opened, each says so.
pub fn open_address(address: &str, should_stop: impl Fn() -> Result<(), String>) -> Result<String, String> {
    should_stop()?;
    let before = osd_inspect::macos::frontmost_app().and_then(|app| app.bundle_id);
    let browser = osd_inspect::macos::default_browser_id(address);
    // No shell: the address is one argument, and it starts with http, so it is never read
    // as an option.
    let status = std::process::Command::new("/usr/bin/open")
        .arg(address)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|error| format!("could not run the system's open tool: {error}"))?;
    if !status.success() {
        return Err("the web page could not be opened".to_owned());
    }
    let deadline = std::time::Instant::now() + ADDRESS_FRONT_WAIT;
    loop {
        should_stop().map_err(|reason| format!("{reason}; the web page was already opened"))?;
        let now = osd_inspect::macos::frontmost_app();
        let front = now.as_ref().and_then(|app| app.bundle_id.as_deref());
        let name = now.as_ref().map_or_else(|| "unknown".to_owned(), |app| app.name.clone());
        if crate::batch::is_page_in_front(browser.as_deref(), before.as_deref(), front) {
            return Ok(name);
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "the web page was opened, but the browser is not in front yet (it may still be starting); the frontmost app is {name}. Check a new picture before clicking or typing"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// How long `open_address` waits for the browser to come forward: as long as `open APP`
/// waits, since a browser that is not running starts the same way.
pub const ADDRESS_FRONT_WAIT: Duration = OPEN_TIMEOUT;

/// Refuses to go on while an app that holds secrets is frontmost.
///
/// # Errors
/// Returns [`InputError::ProtectedApp`] naming the app.
pub fn refuse_protected_app() -> Result<(), InputError> {
    match osd_inspect::macos::frontmost_app() {
        Some(app) if crate::batch::is_protected_app(app.bundle_id.as_deref()) => {
            Err(InputError::ProtectedApp(app.name))
        }
        _ => Ok(()),
    }
}

/// Where on screen `command` would touch with the pointer, as things stand in `executor`.
///
/// # Errors
/// Returns an error when the pointer cannot be read or a position is outside the picture.
pub fn touched_places<S: osd_input::EventSink>(
    executor: &mut Executor<S>,
    command: &Command,
    geometry: PictureGeometry,
) -> Result<Vec<ScreenPoint>, InputError> {
    let pointer = executor.pointer_on_screen()?;
    crate::batch::pointer_places(command, executor.is_button_held(), pointer, geometry)
}

/// The risky step `command` would take, if any, with the words on what it would click:
/// a click on a control whose label names paying, buying, sending and the like, or a key
/// combination that sends or deletes.
///
/// # Errors
/// Returns an error when the pointer's place cannot be read.
pub fn risk_of<S: osd_input::EventSink>(
    executor: &mut Executor<S>,
    command: &Command,
    geometry: PictureGeometry,
) -> Result<Option<(crate::risk::Risk, Option<String>)>, InputError> {
    use crate::risk::Risk;
    use crate::risk::{is_activating_key, risk_in_keys, risk_in_label};
    use osd_command::HoldTarget;
    // A control with no words is not a risk found (most risky ones have words), but one
    // that could not be read at all may be anything: that is asked about too.
    let risk_in = |label: Result<Option<String>, osd_inspect::InspectError>| match label {
        Ok(label) => label.as_deref().and_then(risk_in_label).map(|risk| (risk, label.clone())),
        Err(error) => {
            crate::session_log::record("confirm", &format!("could not read the target: {error}"));
            Some((Risk::Unread, None))
        }
    };
    let at = |place: &ScreenPoint| risk_in(osd_inspect::macos::label_at(place.x, place.y));
    // Modifiers held by `hold` go with every press.
    let held = executor.held_modifiers();
    let for_keys = |chord: &osd_command::KeyChord| {
        if let Some(risk) = risk_in_keys(chord, held) {
            return Some((risk, None));
        }
        // A plain Delete with something selected (a list, a grid, an event) removes it.
        if crate::risk::is_plain_delete(chord, held) {
            return match osd_inspect::macos::focused_role() {
                Ok(role) => role
                    .as_deref()
                    .is_some_and(crate::risk::is_deleting_focus)
                    .then_some((Risk::Delete, None)),
                Err(error) => risk_in(Err(error)),
            };
        }
        // Return or Space works the focused button as a click would.
        if !is_activating_key(chord, held) {
            return None;
        }
        let is_return = matches!(chord.key, Some(osd_command::Key::Named(osd_command::NamedKey::Return)));
        let found = risk_in(osd_inspect::macos::focused_control_label(is_return));
        // Return in a chat app's message box sends the message.
        let is_chat = || {
            osd_inspect::macos::frontmost_app()
                .and_then(|app| app.bundle_id)
                .is_some_and(|bundle| crate::risk::is_messaging_app(&bundle))
        };
        found.or_else(|| (is_return && is_chat()).then_some((Risk::Send, None)))
    };
    let named = |name: &str| osd_command::KeyChord::parse(name).and_then(|chord| for_keys(&chord));
    match command {
        // A key held down acts as it goes down, as a press does.
        Command::Press(chord) | Command::Hold(HoldTarget::Key(chord)) => Ok(for_keys(chord)),
        Command::Keys { chords, .. } => Ok(chords.iter().find_map(for_keys)),
        // A typed space or newline works a focused button as Space or Return would.
        Command::Text(text) => {
            // A tab moves the focus partway, so the focus read now says nothing about what a
            // later space or newline works.
            // A carriage return or Enter character is typed as Return too.
            const RETURNS: [char; 3] = ['\n', '\r', '\u{3}'];
            if text.contains('\t') && (text.contains(' ') || text.contains(RETURNS)) {
                return Ok(Some((Risk::Unread, None)));
            }
            // A delete or backspace character is typed as Delete.
            if text.contains(['\u{7f}', '\u{8}'])
                && let Some(found) = named("delete")
            {
                return Ok(Some(found));
            }
            let on_return = if text.contains(RETURNS) { named("return") } else { None };
            Ok(on_return.or_else(|| if text.contains(' ') { named("space") } else { None }))
        }
        // A drag sent one step at a time: the move with the button held, and the release.
        Command::Move { .. } if executor.is_button_held() => {
            Ok(touched_places(executor, command, geometry)?.first().and_then(at))
        }
        Command::Release if executor.is_button_held() => Ok(at(&executor.pointer_on_screen()?)),
        // A press and release on the same control is a click, however it is sent: a hold
        // asks before the button goes down, so its release never lands unapproved.
        Command::Click { .. } | Command::Hold(HoldTarget::Button(_)) => {
            Ok(touched_places(executor, command, geometry)?.first().and_then(at))
        }
        // A drag works a control when it starts and ends on it.
        Command::Drag { .. } => {
            let places = touched_places(executor, command, geometry)?;
            Ok(places.first().and_then(at).or_else(|| places.last().and_then(at)))
        }
        _ => Ok(None),
    }
}

/// Refuses a pointer command that would touch a window of an app that holds secrets, even
/// when another app is in front of it. `places` come from [`crate::batch::pointer_places`].
///
/// The check is made once, before the command. A window that appears while the pointer is
/// on its way is not seen, nor is one that a drag only passes over.
///
/// # Errors
/// Returns [`InputError::ProtectedApp`] naming the app, or another error when the windows
/// on screen cannot be listed: a click whose target is unknown is not made.
pub fn refuse_protected_window(places: &[ScreenPoint]) -> Result<(), InputError> {
    if places.is_empty() {
        return Ok(());
    }
    let windows = osd_input::macos::windows_on_screen().ok_or_else(|| {
        InputError::Other(
            "macOS did not say which windows are on screen, so the pointer was not used".to_owned(),
        )
    })?;
    let own_process = i32::try_from(std::process::id()).unwrap_or(i32::MAX);
    for place in places {
        for owner in osd_input::owners_under(*place, &windows, own_process) {
            let app = osd_inspect::macos::running_app(owner);
            if let Some(app) = app.filter(|app| crate::batch::is_protected_app(app.bundle_id.as_deref())) {
                return Err(InputError::ProtectedApp(app.name));
            }
        }
    }
    Ok(())
}

/// The text the front window shows (titles and values, typed fields left out), for `wait
/// for`. Refuses protected apps like [`inspect_text`].
pub fn shown_text() -> anyhow::Result<String> {
    refuse_protected_app()?;
    let snapshot = osd_inspect::macos::snapshot_frontmost()?;
    if crate::batch::is_protected_app(snapshot.bundle_id.as_deref()) {
        return Err(InputError::ProtectedApp(snapshot.app_name).into());
    }
    Ok(osd_inspect::shown_text(&snapshot.root))
}

/// The frontmost app's interface as a text outline, with frames in picture pixels.
///
/// # Errors
/// Returns an error when the frontmost app is protected, Accessibility permission is missing,
/// or no app is frontmost.
pub fn inspect_text(geometry: PictureGeometry) -> anyhow::Result<String> {
    refuse_protected_app()?;
    let snapshot = osd_inspect::macos::snapshot_frontmost()?;
    // The frontmost app can change between the check above and the read, so what was actually
    // read is checked too, and thrown away if it came from a protected app.
    if crate::batch::is_protected_app(snapshot.bundle_id.as_deref()) {
        return Err(InputError::ProtectedApp(snapshot.app_name).into());
    }
    Ok(osd_inspect::render(&snapshot, picture_box(geometry), osd_inspect::RenderLimits::default()))
}

/// The front window as a short page of text with its controls numbered, for `read`.
///
/// # Errors
/// As [`inspect_text`].
pub fn read_text(geometry: PictureGeometry) -> anyhow::Result<String> {
    Ok(reading(geometry)?.0.text)
}

/// The front window as `read` gives it, with its numbered controls, and the process id of
/// the window it was read from.
///
/// # Errors
/// Fails when a protected app is in front or the window cannot be read.
pub fn reading(geometry: PictureGeometry) -> anyhow::Result<(osd_inspect::read::Reading, ReadFrom)> {
    refuse_protected_app()?;
    let snapshot = osd_inspect::macos::snapshot_frontmost()?;
    if crate::batch::is_protected_app(snapshot.bundle_id.as_deref()) {
        return Err(InputError::ProtectedApp(snapshot.app_name).into());
    }
    let document = osd_inspect::macos::front_window_document().ok().flatten();
    let read_from = ReadFrom {
        process_id: snapshot.process_id,
        document,
        frame: snapshot.root.frame,
        title: snapshot.root.title.clone(),
    };
    Ok((osd_inspect::read::read(&snapshot, picture_box(geometry)), read_from))
}

/// The window a reading was taken from: its app's process and the window's document (a
/// file, or in a browser the page's address), so another page or tab reads as another
/// window while an edited title does not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReadFrom {
    /// The app's process id.
    pub process_id: i32,
    /// The window's document, if it has one.
    pub document: Option<String>,
    /// The window's frame, which with its title tells apart windows that have no document.
    pub frame: Option<osd_inspect::Frame>,
    /// The window's title; in a browser that gives no address, the page's title.
    pub title: Option<String>,
}

impl ReadFrom {
    /// True when both come from the same window: the same app, and the same document, or
    /// with no document the same place, size and title. An untitled document whose title
    /// changes as it is edited then reads as another window: the safe side.
    pub fn is_same_window(&self, other: &Self) -> bool {
        self.process_id == other.process_id
            && self.document == other.document
            && (self.document.is_some()
                || (self.frame.is_some_and(|frame| other.frame == Some(frame)) && self.title == other.title))
    }
}

/// The middle of a box on the screen in picture pixels, with the box first cut to the
/// picture, as `read` shows it in `at X,Y`. `None` when it lies outside the picture.
pub fn picture_middle(geometry: PictureGeometry, frame: osd_inspect::Frame) -> Option<osd_command::Point> {
    let [left, top, right, bottom] = picture_box(geometry)(frame)?;
    Some(osd_command::Point::new(((left + right) / 2) as f64, ((top + bottom) / 2) as f64))
}

/// Turns a box on the screen into picture pixels (left, top, right, bottom), or `None` when
/// it lies outside the picture.
fn picture_box(geometry: PictureGeometry) -> impl Fn(osd_inspect::Frame) -> Option<[i64; 4]> {
    move |frame: osd_inspect::Frame| {
        let top_left = geometry.to_picture(ScreenPoint { x: frame.x, y: frame.y });
        let bottom_right =
            geometry.to_picture(ScreenPoint { x: frame.x + frame.width, y: frame.y + frame.height });
        let is_inside = bottom_right.x > 0.0
            && bottom_right.y > 0.0
            && top_left.x < geometry.width
            && top_left.y < geometry.height;
        // Clipped to the picture, so the middle of a box that runs off the screen is still a
        // point on it.
        is_inside.then(|| {
            [
                top_left.x.max(0.0),
                top_left.y.max(0.0),
                bottom_right.x.min(geometry.width),
                bottom_right.y.min(geometry.height),
            ]
            .map(|value| value.round() as i64)
        })
    }
}

/// Geometry for the `inspect` subcommand and other one-off uses.
pub fn default_geometry(picture_width: Option<f64>) -> PictureGeometry {
    picture_geometry(picture_width)
}

struct Worker {
    geometry: PictureGeometry,
    executor: Option<SharedExecutor>,
    overlay: OverlayHandle,
}

impl Worker {
    /// Executes stdin line by line and stops at the first line that fails, so later input can
    /// never land somewhere the earlier commands did not set up. Returns true if every line ran.
    fn run_stdin(&self) -> bool {
        let succeeded = self.run_lines();
        if let Some(executor) = &self.executor
            && let Err(error) = lock(executor).release_all()
        {
            tracing::error!(%error, "could not release held input");
        }
        succeeded
    }

    fn run_lines(&self) -> bool {
        execute_lines(std::io::stdin().lock(), |command| self.execute(command))
    }

    fn execute(&self, command: &Command) -> Result<(), InputError> {
        if command.is_annotation() {
            self.overlay.apply(command.clone());
            return Ok(());
        }
        if matches!(command, Command::Inspect | Command::Read) {
            return run_window_read(
                || {
                    if matches!(command, Command::Read) {
                        read_text(self.geometry)
                    } else {
                        inspect_text(self.geometry)
                    }
                },
                &mut std::io::stdout().lock(),
            );
        }
        if let Command::OpenAddress(address) = command {
            if self.executor.is_some() {
                let app = open_address(address, || Ok(())).map_err(InputError::Other)?;
                tracing::info!(app, "opened a web page");
                std::thread::sleep(OPEN_SETTLE);
            }
            return Ok(());
        }
        if let Command::Open(name) = command {
            if self.executor.is_some() {
                let app = open_app(name).map_err(InputError::Other)?;
                tracing::info!(app, "opened");
            }
            return Ok(());
        }
        if let Command::Window(action) = command {
            if self.executor.is_some() {
                refuse_protected_app()?;
                let note = arrange_window(*action).map_err(InputError::Other)?;
                tracing::info!(note, "window");
            }
            return Ok(());
        }
        if matches!(command, Command::Element { .. }) {
            return Err(InputError::Other(
                "press #N, fill #N and pick #N act on a live session's last read; they are not available in run"
                    .to_owned(),
            ));
        }
        if matches!(command, Command::Find(_) | Command::Aimed { .. }) {
            return Err(InputError::Other(
                "finding things by description needs a live session; it is not available in run".to_owned(),
            ));
        }
        if matches!(command, Command::Wait { .. } | Command::Watch { .. } | Command::Display(_)) {
            return Err(InputError::Other(
                "waiting, watching, or switching displays needs a live session; it is not available in run"
                    .to_owned(),
            ));
        }
        self.show_cursor_target(command);
        let Some(executor) = &self.executor else {
            if let Command::Sleep { milliseconds } = command {
                std::thread::sleep(Duration::from_millis(*milliseconds));
            }
            return Ok(());
        };
        refuse_protected_app()?;
        let mut executor = lock(executor);
        // Before anything is read from the window there.
        refuse_protected_window(&touched_places(&mut executor, command, self.geometry)?)?;
        // `run` has no one to ask: a risky step is refused, never taken unasked.
        if let Some((risk, _)) = risk_of(&mut executor, command, self.geometry)? {
            return Err(InputError::Other(format!(
                "this step would {}, which needs the person's approval; only a live session can ask for it",
                risk.describe()
            )));
        }
        if let Command::Keys { chords, times } = command {
            // One press at a time, as in a live session: a protected app that comes to the
            // front partway through a row gets none of the remaining keys.
            for (index, press) in key_presses(chords, *times).iter().enumerate() {
                if index > 0 {
                    std::thread::sleep(osd_input::KEY_GAP);
                    refuse_protected_app()?;
                    // Each press is checked where the focus is by then, as in a live session.
                    if let Some((risk, _)) = risk_of(&mut executor, press, self.geometry)? {
                        return Err(InputError::Other(format!(
                            "this step would {}, which needs the person's approval; only a live session can ask for it",
                            risk.describe()
                        )));
                    }
                }
                executor.execute(press)?;
            }
            return Ok(());
        }
        match executor.execute(command) {
            Ok(()) => {
                self.overlay.set_cursor(executor.pointer_in_picture()?);
                if matches!(command, Command::Click { .. } | Command::Drag { .. }) {
                    self.overlay.click_cursor();
                }
                Ok(())
            }
            Err(InputError::NotInput) => {
                tracing::info!(?command, "not supported by `run` yet");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Shows the agent cursor at a command's target before the pointer gets there.
    fn show_cursor_target(&self, command: &Command) {
        let target = match command {
            Command::Move { target: MoveTarget::Absolute(point), .. } => Some(*point),
            Command::Click { at: Some(point), .. } => Some(*point),
            Command::Drag { path, .. } => path.last().copied(),
            _ => None,
        };
        if let Some(point) = target {
            self.overlay.set_cursor(point);
        }
    }
}

/// Reads the front window for `inspect` or `read`, writing the report to `out` and turning
/// any failure into an [`InputError`] so `run` stops and exits non-zero.
fn run_window_read(
    read: impl FnOnce() -> anyhow::Result<String>,
    out: &mut impl std::io::Write,
) -> Result<(), InputError> {
    let text = read().map_err(|error| {
        error.downcast::<InputError>().unwrap_or_else(|error| InputError::Other(error.to_string()))
    })?;
    // A closed stdout only loses this report; the run itself can continue.
    let _ = out.write_all(text.as_bytes());
    Ok(())
}

/// A row of keys as single presses, in the order they are pressed: the whole row `times` times.
fn key_presses(chords: &[osd_command::KeyChord], times: u32) -> Vec<Command> {
    (0..times).flat_map(|_| chords.iter().map(|chord| Command::Press(*chord))).collect()
}

/// Reads commands from `reader` line by line and passes each to `execute`, stopping on the
/// first error or `stop`. Failed and invalid lines are redacted before logging so typed text
/// and unrecognised lines never appear in logs.
fn execute_lines<R, F>(reader: R, mut execute: F) -> bool
where
    R: BufRead,
    F: FnMut(&Command) -> Result<(), InputError>,
{
    let mut grids = osd_command::grid::Grids::default();
    for line in reader.lines() {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                tracing::error!(%error, "could not read standard input");
                return false;
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let line = match grids.resolve(&line) {
            Ok(line) => line,
            Err(error) => {
                tracing::error!(%error, "stopped: invalid cell");
                return false;
            }
        };
        let command = match parse_line(&line) {
            Ok(Command::Stop) => return true,
            Ok(Command::Grid { name, grid }) => {
                if let Err(error) = grids.set(&name, grid) {
                    tracing::error!(%error, "stopped: grid not set");
                    return false;
                }
                continue;
            }
            Ok(command) => command,
            Err(error) => {
                let reason = crate::batch::loggable_error(&error);
                tracing::error!(error = %reason, line = %crate::batch::loggable(&line), "stopped: invalid command");
                return false;
            }
        };
        if let Err(error) = execute(&command) {
            tracing::error!(%error, line = %crate::batch::loggable(&line), "stopped: command failed");
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_box_that_runs_off_the_screen_is_clipped_to_the_picture() {
        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 1.0,
            width: 1000.0,
            height: 600.0,
        };
        let to_picture = picture_box(geometry);
        let tall = osd_inspect::Frame { x: -50.0, y: 400.0, width: 200.0, height: 1000.0 };
        assert_eq!(to_picture(tall), Some([0, 400, 150, 600]));
        let below = osd_inspect::Frame { x: 10.0, y: 700.0, width: 20.0, height: 20.0 };
        assert_eq!(to_picture(below), None);
    }

    #[derive(Clone, Default)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log lock").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn capture(input: &str, execute: impl FnMut(&Command) -> Result<(), InputError>) -> (bool, String) {
        let writer = SharedWriter::default();
        let sink = writer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || sink.clone())
            .finish();
        let ok = tracing::subscriber::with_default(subscriber, || execute_lines(input.as_bytes(), execute));
        let logged = String::from_utf8(writer.0.lock().expect("log lock").clone()).expect("utf-8 logs");
        (ok, logged)
    }

    #[test]
    fn a_row_of_keys_is_pressed_one_key_at_a_time() {
        let Ok(Command::Keys { chords, times }) = osd_command::parse_line("press down left x2") else {
            panic!("a row of keys");
        };
        let presses = key_presses(&chords, times);
        let expected: Vec<Command> = ["press down", "press left", "press down", "press left"]
            .into_iter()
            .map(|line| osd_command::parse_line(line).expect("a press"))
            .collect();
        assert_eq!(presses, expected);
        assert!(key_presses(&chords, 0).is_empty());
    }

    #[test]
    fn failed_text_command_is_logged_only_as_a_length() {
        let mut ran = 0;
        let (ok, logged) = capture("text hunter2-secret\nclick 1,2\n", |_| {
            ran += 1;
            Err(InputError::ProtectedApp("1Password".to_owned()))
        });
        assert!(!ok);
        assert_eq!(ran, 1);
        assert!(!logged.contains("hunter2"), "secret leaked: {logged}");
        assert!(logged.contains("text <14 characters>"), "{logged}");
        assert!(logged.contains("1Password"), "{logged}");
    }

    #[test]
    fn invalid_line_and_unknown_command_are_redacted() {
        let (ok, logged) = capture("hunter2 my secret pin\n", |_| Ok(()));
        assert!(!ok);
        assert!(!logged.contains("hunter2"), "first word leaked: {logged}");
        assert!(!logged.contains("secret"), "rest leaked: {logged}");
        assert!(logged.contains("<not a command, 21 characters>"), "{logged}");
        assert!(logged.contains("Unsupported command."), "{logged}");

        let (ok, logged) = capture("text\n", |_| Ok(()));
        assert!(!ok);
        assert!(logged.contains("Usage: text TEXT"), "{logged}");
        assert!(logged.contains("<not a command, 4 characters>"), "{logged}");
    }

    #[test]
    fn non_text_failure_keeps_the_command_and_stop_ends_cleanly() {
        let (ok, logged) = capture("click 10,20\n", |_| Err(InputError::Cancelled));
        assert!(!ok);
        assert!(logged.contains("click 10,20"), "{logged}");

        let mut ran = 0;
        let (ok, logged) = capture("\nclick 1,2\nstop\ntext never\n", |_| {
            ran += 1;
            Ok(())
        });
        assert!(ok);
        assert_eq!(ran, 1);
        assert!(logged.is_empty(), "{logged}");
    }

    #[test]
    fn geometry_size_rejects_overflowing_width_and_zero_display() {
        let bad = [1e308, f64::INFINITY, f64::NAN, 10.0];
        assert!(bad.into_iter().all(|w| geometry_size(1280.0, 800.0, Some(w)) == (1280.0, 800.0)));
        assert_eq!(geometry_size(0.0, 0.0, Some(640.0)), (640.0, 400.0));
        assert_eq!(geometry_size(1920.0, 1080.0, Some(960.0)), (960.0, 540.0));
    }

    fn run_collecting(input: &str) -> (bool, Vec<Command>) {
        let mut seen: Vec<Command> = Vec::new();
        let ok = execute_lines(std::io::Cursor::new(input.to_owned()), |command: &Command| {
            seen.push(command.clone());
            Ok(())
        });
        (ok, seen)
    }

    #[test]
    fn a_grid_line_then_a_click_on_a_cell_clicks_the_resolved_point() {
        let (ok, seen) = run_collecting("grid board 100,50 900,850 8x8\nclick board:a1\n");
        assert!(ok);
        assert_eq!(
            seen,
            vec![Command::Click {
                button: osd_command::MouseButton::Left,
                count: 1,
                at: Some(osd_command::Point::new(150.0, 800.0)),
            }]
        );
    }

    #[test]
    fn a_grid_line_alone_runs_nothing_and_the_name_is_not_case_sensitive() {
        let (ok, seen) = run_collecting("grid BOARD 100,50 900,850 8x8\n");
        assert!(ok);
        assert!(seen.is_empty());

        let (ok, seen) = run_collecting("grid Board 100,50 900,850 8x8 flipped\nmove BOARD:a1\n");
        assert!(ok);
        assert_eq!(
            seen,
            vec![Command::Move {
                target: MoveTarget::Absolute(osd_command::Point::new(850.0, 100.0)),
                speed: None
            }]
        );
    }

    #[test]
    fn a_grid_set_again_replaces_the_old_one() {
        let (ok, seen) =
            run_collecting("grid g 0,0 80,80 8x8\nclick g:a1\ngrid g 0,0 160,160 8x8\nclick g:a1\n");
        assert!(ok);
        let points: Vec<Option<osd_command::Point>> = seen
            .iter()
            .map(|command| match command {
                Command::Click { at, .. } => *at,
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(
            points,
            vec![Some(osd_command::Point::new(5.0, 75.0)), Some(osd_command::Point::new(10.0, 150.0))]
        );
    }

    #[test]
    fn an_unknown_cell_stops_the_run_without_calling_the_closure() {
        let (ok, seen) = run_collecting("grid board 100,50 900,850 8x8\nclick board:z9\nclick 1,2\n");
        assert!(!ok);
        assert!(seen.is_empty());
    }

    #[test]
    fn an_unknown_grid_stops_the_run_without_calling_the_closure() {
        let (ok, seen) = run_collecting("click nowhere:a1\nclick 1,2\n");
        assert!(!ok);
        assert!(seen.is_empty());
    }

    #[test]
    fn commands_before_a_bad_cell_still_run() {
        let (ok, seen) = run_collecting("click 1,2\nclick nowhere:a1\nclick 3,4\n");
        assert!(!ok);
        assert_eq!(seen.len(), 1);
    }

    #[test]
    fn a_bad_grid_line_stops_the_run() {
        let (ok, seen) = run_collecting("grid board 900,850 100,50 8x8\nclick 1,2\n");
        assert!(!ok);
        assert!(seen.is_empty());
    }

    #[test]
    fn a_ninth_grid_stops_the_run_but_a_reused_name_does_not() {
        let mut input = String::new();
        for index in 0..8 {
            input.push_str(&format!("grid g{index} 0,0 80,80 8x8\n"));
        }
        input.push_str("grid g0 0,0 80,80 4x4\n");
        let (ok, _) = run_collecting(&input);
        assert!(ok);
        input.push_str("grid g8 0,0 80,80 8x8\nclick 1,2\n");
        let (ok, seen) = run_collecting(&input);
        assert!(!ok);
        assert!(seen.is_empty());
    }

    #[test]
    fn a_wait_on_a_grid_reaches_the_closure_as_its_corners() {
        let (ok, seen) =
            run_collecting("grid board 100,50 900,850 8x8\nwait until changed board up to 500\n");
        assert!(ok);
        assert_eq!(
            seen,
            vec![Command::Wait {
                condition: osd_command::WaitCondition::Changed {
                    region: Some((
                        osd_command::Point::new(100.0, 50.0),
                        osd_command::Point::new(900.0, 850.0)
                    )),
                },
                up_to_milliseconds: 500,
            }]
        );
    }

    #[test]
    fn run_window_read_writes_report_and_propagates_errors() {
        let mut out = Vec::new();
        assert_eq!(run_window_read(|| Ok("button OK\n".to_owned()), &mut out), Ok(()));
        assert_eq!(out, b"button OK\n");

        out.clear();
        let protected =
            run_window_read(|| Err(InputError::ProtectedApp("1Password".to_owned()).into()), &mut out);
        assert_eq!(protected, Err(InputError::ProtectedApp("1Password".to_owned())));
        assert!(out.is_empty());

        let generic = run_window_read(|| Err(anyhow::anyhow!("accessibility denied")), &mut out);
        assert_eq!(generic, Err(InputError::Other("accessibility denied".to_owned())));
        assert!(out.is_empty());
    }
}

#[cfg(test)]
mod read_from_tests {
    use super::ReadFrom;
    use osd_inspect::Frame;

    #[test]
    fn a_window_is_the_same_by_document_or_with_none_by_frame() {
        let frame = Some(Frame { x: 0.0, y: 0.0, width: 800.0, height: 600.0 });
        let moved = Some(Frame { x: 22.0, y: 22.0, width: 800.0, height: 600.0 });
        let page = |document: &str, frame| ReadFrom {
            process_id: 7,
            document: Some(document.to_owned()),
            frame,
            title: None,
        };
        let untitled =
            |frame| ReadFrom { process_id: 7, document: None, frame, title: Some("Tab A".to_owned()) };
        assert!(page("https://a.test/", frame).is_same_window(&page("https://a.test/", moved)));
        assert!(!page("https://a.test/", frame).is_same_window(&page("https://b.test/", frame)));
        assert!(untitled(frame).is_same_window(&untitled(frame)));
        assert!(!untitled(frame).is_same_window(&untitled(moved)), "another untitled window");
        assert!(!untitled(None).is_same_window(&untitled(None)), "cannot be told");
        assert!(!untitled(frame).is_same_window(&ReadFrom { process_id: 8, ..untitled(frame) }));
        let other_tab = ReadFrom { title: Some("Tab B".to_owned()), ..untitled(frame) };
        assert!(!untitled(frame).is_same_window(&other_tab), "another tab in a browser with no address");
        let edited = ReadFrom { title: Some("Edited".to_owned()), ..page("https://a.test/", frame) };
        assert!(page("https://a.test/", frame).is_same_window(&edited), "a document's title may change");
    }
}
