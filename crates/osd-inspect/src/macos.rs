//! Reads the frontmost app through the macOS Accessibility interface.

use crate::{Element, Frame, InspectError, Snapshot, WindowChange};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSScreen, NSWorkspace};
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::{CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::time::{Duration, Instant};

/// Seconds to wait for an app to answer one accessibility query. An unresponsive app must not
/// stall the session.
const MESSAGING_TIMEOUT_SECONDS: f32 = 0.5;
/// Longest a whole snapshot may take. What was read by then is returned.
const TIME_BUDGET: Duration = Duration::from_secs(2);
/// Most elements read in one snapshot.
const MAX_ELEMENTS: usize = 1500;
/// Deepest nesting followed.
const MAX_DEPTH: usize = 40;
/// Most characters kept from one attribute.
const MAX_ATTRIBUTE_CHARS: usize = 2000;

/// The frontmost app's name, bundle identifier and process id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmostApp {
    /// Display name.
    pub name: String,
    /// Bundle identifier, when the app has one.
    pub bundle_id: Option<String>,
    /// Process id.
    pub process_id: i32,
}

/// The app that currently receives keyboard input, if any.
pub fn frontmost_app() -> Option<FrontmostApp> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    Some(FrontmostApp {
        name: app.localizedName().map(|name| name.to_string()).unwrap_or_else(|| "Unknown".to_owned()),
        bundle_id: app.bundleIdentifier().map(|id| id.to_string()),
        process_id: app.processIdentifier(),
    })
}

/// The name and bundle identifier of the running app with this process id.
pub fn running_app(process_id: i32) -> Option<FrontmostApp> {
    let app = objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(process_id)?;
    Some(FrontmostApp {
        name: app.localizedName().map(|name| name.to_string()).unwrap_or_else(|| "Unknown".to_owned()),
        bundle_id: app.bundleIdentifier().map(|id| id.to_string()),
        process_id,
    })
}

/// The bundle identifier of the app at `path`, read from the bundle itself.
pub fn bundle_id_at(path: &std::path::Path) -> Option<String> {
    let path = objc2_foundation::NSString::from_str(path.to_str()?);
    let bundle = objc2_foundation::NSBundle::bundleWithPath(&path)?;
    bundle.bundleIdentifier().map(|id| id.to_string())
}

/// The frontmost app and its accessibility element, with the messaging timeout applied both
/// system-wide (for child elements) and on the application itself.
fn frontmost_application() -> Result<(FrontmostApp, CFRetained<AXUIElement>), InspectError> {
    // SAFETY: takes no arguments, has no preconditions and only reads system state.
    if !unsafe { AXIsProcessTrusted() } {
        return Err(InspectError::PermissionDenied);
    }
    let app = frontmost_app().ok_or(InspectError::NoFrontmostApp)?;
    // SAFETY: creating an element for a process id has no preconditions; a stale id yields an
    // element whose queries fail, which callers handle.
    let application = unsafe { AXUIElement::new_application(app.process_id) };
    // SAFETY: valid elements and a finite timeout. Set on the system-wide element, the
    // timeout applies to every query this process makes, including those on child elements.
    unsafe {
        AXUIElement::new_system_wide().set_messaging_timeout(MESSAGING_TIMEOUT_SECONDS);
        application.set_messaging_timeout(MESSAGING_TIMEOUT_SECONDS);
    }
    Ok((app, application))
}

/// Reads the focused window of the frontmost app.
///
/// # Errors
/// Returns an error when Accessibility permission is missing or no app is frontmost.
pub fn snapshot_frontmost() -> Result<Snapshot, InspectError> {
    let (app, application) = frontmost_application()?;
    let window =
        attribute(&application, "AXFocusedWindow").and_then(|value| value.downcast::<AXUIElement>().ok());
    let mut budget = Budget { elements: MAX_ELEMENTS, deadline: Instant::now() + TIME_BUDGET };
    let root = read_element(window.as_deref().unwrap_or(&application), 0, &mut budget);
    Ok(Snapshot { app_name: app.name, bundle_id: app.bundle_id, process_id: app.process_id, root })
}

/// What is left of a snapshot's limits.
struct Budget {
    elements: usize,
    deadline: Instant,
}

impl Budget {
    fn is_spent(&self) -> bool {
        self.elements == 0 || Instant::now() >= self.deadline
    }
}

fn read_element(element: &AXUIElement, depth: usize, budget: &mut Budget) -> Element {
    budget.elements = budget.elements.saturating_sub(1);
    let role = text_attribute(element, "AXRole").unwrap_or_else(|| "AXUnknown".to_owned());
    // Each read can wait for the app. Once the budget is spent nothing more is asked, and
    // everything is read before the children so no queries remain when the walk unwinds.
    let read =
        |name: &str, budget: &Budget| if budget.is_spent() { None } else { text_attribute(element, name) };
    let title = read("AXTitle", budget)
        .filter(|title| !title.trim().is_empty())
        .or_else(|| read("AXDescription", budget));
    // A password field is a text field with its own subrole. Its value is never read, and it
    // is shown under its own role so nothing downstream mistakes it for a plain field.
    // A text field whose subrole could not be read (the app did not answer) may be a
    // password field: its value is left unread too, rather than risk it. Most plain fields
    // have no subrole at all, and that is an answer.
    let subrole = if budget.is_spent() { Subrole::Unread } else { subrole(element) };
    let is_secure = role == "AXSecureTextField"
        || matches!(&subrole, Subrole::Named(name) if name == "AXSecureTextField");
    // A role that was not read either ("AXUnknown") could be a text field too.
    let is_unanswered =
        matches!(role.as_str(), "AXTextField" | "AXUnknown") && matches!(subrole, Subrole::Unread);
    let value = if is_secure || is_unanswered { None } else { read("AXValue", budget) };
    let role = if is_secure { "AXSecureTextField".to_owned() } else { role };
    let frame = if budget.is_spent() { None } else { frame(element) };
    let children = if depth >= MAX_DEPTH || budget.is_spent() {
        Vec::new()
    } else {
        child_elements(element)
            .iter()
            .map_while(|child| (!budget.is_spent()).then(|| read_element(child, depth + 1, budget)))
            .collect()
    };
    Element { role: role.strip_prefix("AX").unwrap_or(&role).to_owned(), title, value, frame, children }
}

/// The part of the main screen that the menu bar and the Dock leave free, in global points
/// measured from the top left, as Accessibility measures them.
pub fn usable_area(mtm: MainThreadMarker) -> Option<Frame> {
    // The first screen is the one with the menu bar; global coordinates start at its corner.
    let screen = NSScreen::screens(mtm).firstObject()?;
    let whole = screen.frame();
    let visible = screen.visibleFrame();
    Some(Frame {
        x: visible.origin.x - whole.origin.x,
        // AppKit measures from the bottom of the screen.
        y: whole.size.height - (visible.origin.y - whole.origin.y) - visible.size.height,
        width: visible.size.width,
        height: visible.size.height,
    })
}

/// Changes the focused window of the frontmost app.
///
/// # Errors
/// Returns an error when Accessibility is not granted, when there is no app or window in
/// front, or when the app does not carry out the change.
pub fn change_frontmost_window(change: WindowChange) -> Result<(), InspectError> {
    let (_, application) = frontmost_application()?;
    let window = attribute(&application, "AXFocusedWindow")
        .and_then(|value| value.downcast::<AXUIElement>().ok())
        .ok_or(InspectError::NoWindow)?;
    match change {
        WindowChange::Place(frame) => {
            let origin = CGPoint { x: frame.x, y: frame.y };
            let size = CGSize { width: frame.width, height: frame.height };
            // The position goes first and last: a window too large for where it stands is
            // pushed back by the system when it is resized, and the second move corrects that.
            let is_done = set_point(&window, origin) && set_size(&window, size) && set_point(&window, origin);
            is_done.then_some(()).ok_or(InspectError::WindowRefused("be moved"))
        }
        WindowChange::Minimize => {
            let name = CFString::from_str("AXMinimized");
            // SAFETY: a valid element, attribute name and CoreFoundation boolean.
            let status = unsafe { window.set_attribute_value(&name, CFBoolean::new(true)) };
            (status == AXError::Success).then_some(()).ok_or(InspectError::WindowRefused("be minimized"))
        }
        WindowChange::Close => {
            let button = attribute(&window, "AXCloseButton")
                .and_then(|value| value.downcast::<AXUIElement>().ok())
                .ok_or(InspectError::WindowRefused("be closed"))?;
            // SAFETY: a valid element and the name of a standard action.
            let status = unsafe { button.perform_action(&CFString::from_str("AXPress")) };
            (status == AXError::Success).then_some(()).ok_or(InspectError::WindowRefused("be closed"))
        }
    }
}

fn set_point(window: &AXUIElement, mut point: CGPoint) -> bool {
    // SAFETY: the pointer is to a `CGPoint`, the type named; the value is copied.
    let value = unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&mut point).cast::<c_void>()) };
    let Some(value) = value else { return false };
    // SAFETY: a valid element, attribute name and value object.
    unsafe { window.set_attribute_value(&CFString::from_str("AXPosition"), &value) == AXError::Success }
}

fn set_size(window: &AXUIElement, mut size: CGSize) -> bool {
    // SAFETY: the pointer is to a `CGSize`, the type named; the value is copied.
    let value = unsafe { AXValue::new(AXValueType::CGSize, NonNull::from(&mut size).cast::<c_void>()) };
    let Some(value) = value else { return false };
    // SAFETY: a valid element, attribute name and value object.
    unsafe { window.set_attribute_value(&CFString::from_str("AXSize"), &value) == AXError::Success }
}

/// Copies one attribute. Any failure, including an app that does not answer, reads as absent.
fn attribute(element: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    let name = CFString::from_str(name);
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid place for one pointer; on success the function stores an
    // object this code then owns.
    let status = unsafe { element.copy_attribute_value(&name, NonNull::from(&mut value)) };
    if status != AXError::Success {
        return None;
    }
    // SAFETY: on success the pointer is either null or an owned (+1) CoreFoundation object.
    NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::from_raw(value) })
}

/// What an element answered when asked for its subrole.
enum Subrole {
    /// It has this subrole.
    Named(String),
    /// It has none, or does not support subroles.
    Absent,
    /// It did not answer: a time-out or another error.
    Unread,
}

fn subrole(element: &AXUIElement) -> Subrole {
    let name = CFString::from_str("AXSubrole");
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid place for one pointer; on success the function stores an
    // object this code then owns.
    let status = unsafe { element.copy_attribute_value(&name, NonNull::from(&mut value)) };
    if status == AXError::NoValue || status == AXError::AttributeUnsupported {
        return Subrole::Absent;
    }
    if status != AXError::Success {
        return Subrole::Unread;
    }
    // SAFETY: on success the pointer is either null or an owned (+1) CoreFoundation object.
    let value = NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::<CFType>::from_raw(value) });
    match value.as_ref().and_then(|value| value.downcast_ref::<CFString>()) {
        Some(text) => Subrole::Named(text.to_string()),
        None => Subrole::Absent,
    }
}

/// An attribute rendered as text: strings as they are, numbers and booleans in plain form.
fn text_attribute(element: &AXUIElement, name: &str) -> Option<String> {
    let value = attribute(element, name)?;
    let text = if let Some(string) = value.downcast_ref::<CFString>() {
        string.to_string()
    } else if let Some(number) = value.downcast_ref::<CFNumber>() {
        number.as_f64().map(|number| number.to_string())?
    } else {
        value.downcast_ref::<CFBoolean>()?.as_bool().to_string()
    };
    Some(text.chars().take(MAX_ATTRIBUTE_CHARS).collect())
}

fn child_elements(element: &AXUIElement) -> Vec<CFRetained<AXUIElement>> {
    let Some(children) = attribute(element, "AXChildren").and_then(|value| value.downcast::<CFArray>().ok())
    else {
        return Vec::new();
    };
    // SAFETY: an accessibility children array holds CoreFoundation objects.
    let children = unsafe { children.cast_unchecked::<CFType>() };
    children.iter().filter_map(|child| child.downcast::<AXUIElement>().ok()).collect()
}

fn frame(element: &AXUIElement) -> Option<Frame> {
    let mut origin = CGPoint { x: 0.0, y: 0.0 };
    let mut size = CGSize { width: 0.0, height: 0.0 };
    let position = attribute(element, "AXPosition")?.downcast::<AXValue>().ok()?;
    let extent = attribute(element, "AXSize")?.downcast::<AXValue>().ok()?;
    // SAFETY: each destination matches the value type requested, and the calls report failure
    // rather than writing when the stored type differs.
    let is_read = unsafe {
        position.value(AXValueType::CGPoint, NonNull::from(&mut origin).cast::<c_void>())
            && extent.value(AXValueType::CGSize, NonNull::from(&mut size).cast::<c_void>())
    };
    is_read.then_some(Frame { x: origin.x, y: origin.y, width: size.width, height: size.height })
}
