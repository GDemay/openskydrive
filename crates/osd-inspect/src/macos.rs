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

/// How many parents up from the element under a point are read for its label: the words of
/// a web button are often in a text element inside it.
const MAX_LABEL_CLIMB: usize = 3;
/// Roles that a click works, whose words are what the click does.
const CLICKABLE_ROLES: [&str; 8] = [
    "AXButton",
    "AXLink",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXDisclosureTriangle",
];
/// Most characters of a label kept.
const MAX_LABEL_CHARS: usize = 300;

/// The words on what lies under the screen point `x`, `y` (top-left origin, in points): the
/// titles and descriptions of the element there and of the few elements holding it, and the
/// text of a plain text element. A text field's value is never read, so nothing typed, a
/// password included, comes back.
///
/// # Errors
/// Returns an error when Accessibility permission is missing.
pub fn label_at(x: f64, y: f64) -> Result<Option<String>, InspectError> {
    // SAFETY: takes no arguments, has no preconditions and only reads system state.
    if !unsafe { AXIsProcessTrusted() } {
        return Err(InspectError::PermissionDenied);
    }
    expose_accessibility_of_front_app();
    // SAFETY: creating the system-wide element has no preconditions.
    let system = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: a valid element and a finite timeout.
    unsafe { system.set_messaging_timeout(MESSAGING_TIMEOUT_SECONDS) };
    let mut found: *const AXUIElement = std::ptr::null();
    // Screen points fit a float, which is what the hit-test takes.
    #[allow(clippy::cast_possible_truncation)]
    let (x, y) = (x as f32, y as f32);
    // SAFETY: `found` is a valid place for one pointer; on success the function stores an
    // element this code then owns.
    let status = unsafe { system.copy_element_at_position(x, y, NonNull::from(&mut found)) };
    match status {
        AXError::Success => {}
        // The app says there is nothing to read there: a canvas or a game, not a control.
        AXError::NoValue | AXError::NotImplemented | AXError::AttributeUnsupported => return Ok(None),
        // A busy app that does not answer in time says nothing about what a click would do.
        _ => return Err(InspectError::NotRead),
    }
    // SAFETY: on success the pointer is either null or an owned (+1) element.
    let Some(element) = NonNull::new(found.cast_mut()).map(|found| unsafe { CFRetained::from_raw(found) })
    else {
        return Ok(None);
    };
    // The words of the first control a click works, at or above the element (never of the
    // groups and areas around it, whose captions such as "Order summary" would make every
    // click inside them look like the step they name), then those of the element itself.
    // The control's come first, so that a long text inside it cannot push them past the cut.
    let mut words: Vec<String> = Vec::new();
    let mut owner: i32 = 0;
    // SAFETY: a valid element and a valid place for one process id.
    let has_owner = unsafe { element.pid(NonNull::from(&mut owner)) } == AXError::Success;
    // Our own overlay or chip says nothing about the app under it.
    if has_owner && u32::try_from(owner).is_ok_and(|owner| owner == std::process::id()) {
        return Err(InspectError::NotRead);
    }
    // Every element has a role: one that cannot be read is an app too busy to answer.
    let role = text_attribute(&element, "AXRole").ok_or(InspectError::NotRead)?;
    // A bare window under the point means the app showed nothing finer, as an app without
    // accessibility does: what a click there would do is unknown.
    if role == "AXWindow" {
        return Err(InspectError::NotRead);
    }
    let mut control = None;
    if CLICKABLE_ROLES.contains(&role.as_str()) {
        control = Some(element.clone());
    } else {
        let mut current =
            attribute(&element, "AXParent").and_then(|value| value.downcast::<AXUIElement>().ok());
        for _ in 0..MAX_LABEL_CLIMB {
            let Some(parent) = current else { break };
            let parent_role = text_attribute(&parent, "AXRole").unwrap_or_default();
            // Text inside a text box is what the person typed: never read, never a label.
            if TEXT_ENTRY_ROLES.contains(&parent_role.as_str()) {
                return Ok(None);
            }
            if CLICKABLE_ROLES.contains(&parent_role.as_str()) {
                control = Some(parent);
                break;
            }
            current = attribute(&parent, "AXParent").and_then(|value| value.downcast::<AXUIElement>().ok());
        }
    }
    if let Some(control) = &control {
        add_control_words(control, &mut words);
    }
    add_element_words(&element, &role, &mut words);
    // A web button built from a plain group, hit on its padding, names itself only by the
    // text inside it. Never a text box: the text inside is what the person typed.
    if words.is_empty() && !TEXT_ENTRY_ROLES.contains(&role.as_str()) {
        add_child_words(&element, &mut words);
    }
    let label: String = words.join(" · ").chars().take(MAX_LABEL_CHARS).collect();
    Ok(Some(label).filter(|label| !label.is_empty()))
}

/// Adds the words naming `element` that `words` does not have yet: its title and
/// description, and the value of a static text.
fn add_element_words(element: &AXUIElement, role: &str, words: &mut Vec<String>) {
    let mut names = vec![text_attribute(element, "AXTitle"), text_attribute(element, "AXDescription")];
    if role == "AXStaticText" {
        names.push(text_attribute(element, "AXValue"));
    }
    for name in names.into_iter().flatten() {
        let name = name.trim().to_owned();
        if !name.is_empty() && !words.contains(&name) {
            words.push(name);
        }
    }
}

/// Adds the words of a control a click works, from the text inside it when it has none of
/// its own.
fn add_control_words(control: &AXUIElement, words: &mut Vec<String>) {
    let count = words.len();
    let role = text_attribute(control, "AXRole").unwrap_or_default();
    add_element_words(control, &role, words);
    if words.len() == count {
        add_child_words(control, words);
    }
}

/// Asks the frontmost app to show its accessibility tree. Electron apps (Slack, Discord ...)
/// show it only to an assistive app that asks; other apps ignore the request.
fn expose_accessibility_of_front_app() {
    let Some(app) = frontmost_app() else { return };
    // SAFETY: creating an element for a process id has no preconditions.
    let application = unsafe { AXUIElement::new_application(app.process_id) };
    let name = CFString::from_str("AXManualAccessibility");
    // SAFETY: a valid element, attribute name and CoreFoundation boolean. An app that does not
    // know the attribute refuses it, which changes nothing.
    let _refused_by_most_apps = unsafe { application.set_attribute_value(&name, CFBoolean::new(true)) };
}

/// How many children of an unnamed control are read for its words.
const MAX_LABEL_CHILDREN: usize = 8;

/// The words of a control that has none of its own, from the text inside it: a web link or
/// button often carries its name only in the text it holds (`<button><span>Pay</span>`).
fn add_child_words(control: &AXUIElement, words: &mut Vec<String>) {
    for child in child_elements(control).iter().take(MAX_LABEL_CHILDREN) {
        let role = text_attribute(child, "AXRole").unwrap_or_default();
        add_element_words(child, &role, words);
    }
}

/// The words on the control with the keyboard focus in the frontmost app, when it is one a
/// click works (a button, a link ...): Return or Space then works it as a click would. For
/// Return (`is_return`), also those of the sheet's or window's default button, which Return
/// presses. `None` when there are none.
///
/// # Errors
/// Returns an error when Accessibility permission is missing, no app is frontmost, or the
/// app does not answer.
pub fn focused_control_label(is_return: bool) -> Result<Option<String>, InspectError> {
    expose_accessibility_of_front_app();
    let (_, application) = frontmost_application()?;
    let element = |value: CFRetained<CFType>| value.downcast::<AXUIElement>().ok();
    let focused = read_attribute(&application, "AXFocusedUIElement")?.and_then(element);
    let mut words: Vec<String> = Vec::new();
    if let Some(focused) = &focused {
        // Every element has a role: one that cannot be read is an app too busy to answer.
        let role = text_attribute(focused, "AXRole").ok_or(InspectError::NotRead)?;
        if CLICKABLE_ROLES.contains(&role.as_str()) {
            add_control_words(focused, &mut words);
        }
    }
    // Return presses the default button of the sheet or window whatever has the focus, as in
    // a "Delete?" dialog: its words are read as well.
    if is_return && let Some(window) = read_attribute(&application, "AXFocusedWindow")?.and_then(element) {
        let sheets: Vec<_> = child_elements(&window)
            .into_iter()
            .filter(|child| text_attribute(child, "AXRole").as_deref() == Some("AXSheet"))
            .collect();
        let mut default_button = None;
        for holder in sheets.iter().map(|sheet| &**sheet).chain(std::iter::once(&*window)) {
            if let Some(button) = read_attribute(holder, "AXDefaultButton")?.and_then(element) {
                default_button = Some(button);
                break;
            }
        }
        if let Some(button) = default_button {
            add_control_words(&button, &mut words);
        }
    }
    let label: String = words.join(" · ").chars().take(MAX_LABEL_CHARS).collect();
    Ok(Some(label).filter(|label| !label.is_empty()))
}

/// Roles whose inner text is what the person typed, never read for a label.
const TEXT_ENTRY_ROLES: [&str; 5] =
    ["AXTextField", "AXTextArea", "AXComboBox", "AXSecureTextField", "AXSearchField"];

/// The role of the element with the keyboard focus in the frontmost app, if any.
///
/// # Errors
/// Returns an error when Accessibility permission is missing, no app is frontmost, or the
/// app does not answer.
pub fn focused_role() -> Result<Option<String>, InspectError> {
    let (_, application) = frontmost_application()?;
    let Some(focused) = read_attribute(&application, "AXFocusedUIElement")?
        .and_then(|value| value.downcast::<AXUIElement>().ok())
    else {
        return Ok(None);
    };
    text_attribute(&focused, "AXRole").map(Some).ok_or(InspectError::NotRead)
}

/// Like [`attribute`], but an app that fails to answer is an error, not a missing value.
fn read_attribute(element: &AXUIElement, name: &str) -> Result<Option<CFRetained<CFType>>, InspectError> {
    let name = CFString::from_str(name);
    let mut value: *const CFType = std::ptr::null();
    // SAFETY: `value` is a valid place for one pointer; on success the function stores an
    // object this code then owns.
    let status = unsafe { element.copy_attribute_value(&name, NonNull::from(&mut value)) };
    match status {
        // SAFETY: on success the pointer is either null or an owned (+1) CoreFoundation object.
        AXError::Success => {
            Ok(NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::from_raw(value) }))
        }
        AXError::NoValue | AXError::AttributeUnsupported | AXError::NotImplemented => Ok(None),
        _ => Err(InspectError::NotRead),
    }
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
    let value = read("AXValue", budget);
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
