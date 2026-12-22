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

/// The bundle identifier of the app that opens `address`: the default browser for its scheme
/// (http and https can each have their own).
pub fn default_browser_id(address: &str) -> Option<String> {
    let page = objc2_foundation::NSURL::URLWithString(&objc2_foundation::NSString::from_str(address))?;
    let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&page)?;
    let bundle = objc2_foundation::NSBundle::bundleWithURL(&app)?;
    bundle.bundleIdentifier().map(|id| id.to_string())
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

/// The frame of the element that has the keyboard focus in the frontmost app, if any.
///
/// # Errors
/// Returns an error when Accessibility permission is missing or no app is frontmost.
pub fn focused_frame() -> Result<Option<Frame>, InspectError> {
    let (_, application) = frontmost_application()?;
    let focused =
        attribute(&application, "AXFocusedUIElement").and_then(|value| value.downcast::<AXUIElement>().ok());
    Ok(focused.as_deref().and_then(frame))
}

/// What [`choose_menu_item`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuChoice {
    /// An item was pressed. Whether it took is for the caller to check: a press on a menu
    /// item often reports failure because the menu closes during it.
    Pressed,
    /// The menu is open, but no single item in it matches.
    NotListed,
    /// No new menu was found by the control.
    NoMenu,
}

/// How many parents up from the focused element an open menu may be.
const MAX_MENU_CLIMB: usize = 6;

/// The open menu by `control` in the frontmost app: while a pop-up list is open it holds
/// the keyboard focus, so it is found from the focused element up, never by searching the
/// app. Failing that, the app's own top-level menus are looked at.
fn open_menu_by(application: &AXUIElement, control: &Frame) -> Option<CFRetained<AXUIElement>> {
    let is_menu = |element: &AXUIElement| text_attribute(element, "AXRole").as_deref() == Some("AXMenu");
    let is_placed = |element: &AXUIElement| crate::read::is_menu_by(frame(element).as_ref(), control);
    let mut element =
        attribute(application, "AXFocusedUIElement").and_then(|value| value.downcast::<AXUIElement>().ok());
    for _ in 0..MAX_MENU_CLIMB {
        let Some(current) = element else { break };
        if is_menu(&current) {
            return is_placed(&current).then_some(current);
        }
        element = attribute(&current, "AXParent").and_then(|value| value.downcast::<AXUIElement>().ok());
    }
    child_elements(application)
        .into_iter()
        .flat_map(|child| {
            let grandchildren = child_elements(&child);
            std::iter::once(child).chain(grandchildren)
        })
        .find(|element| is_menu(element) && is_placed(element))
}

/// True when a list opened by `control` is open in the frontmost app.
pub fn is_menu_open_by(control: &Frame) -> bool {
    frontmost_application().is_ok_and(|(_, application)| open_menu_by(&application, control).is_some())
}

/// The document of the frontmost app's focused window (a file, or in a browser the page's
/// address), which stays the same while the window's title changes as it is edited.
///
/// # Errors
/// Returns an error when Accessibility permission is missing or no app is frontmost.
pub fn front_window_document() -> Result<Option<String>, InspectError> {
    let (_, application) = frontmost_application()?;
    let window =
        attribute(&application, "AXFocusedWindow").and_then(|value| value.downcast::<AXUIElement>().ok());
    let Some(window) = window else { return Ok(None) };
    if let Some(document) = text_attribute(&window, "AXDocument") {
        return Ok(Some(document));
    }
    // Browsers that give no document for the window still give one for the web page.
    Ok(web_area_address(&application, &window))
}

/// Most elements looked at while collecting a page's player and transcript.
const MAX_PAGE_ELEMENTS: usize = 6000;

/// The frontmost window's title, frame and address, and the sliders, buttons and texts of
/// its page in document order, read within `budget`: enough to tell what a video player
/// shows and to find an open transcript. Long sections that never hold either (comments,
/// recommendations) are skipped. Text fields are never read.
///
/// # Errors
/// Returns an error when Accessibility permission is missing or no app is frontmost.
pub fn read_front_page(budget: Duration) -> Result<crate::video::FrontPage, InspectError> {
    expose_accessibility_of_front_app();
    let (app, application) = frontmost_application()?;
    let deadline = Instant::now() + budget;
    let window =
        attribute(&application, "AXFocusedWindow").and_then(|value| value.downcast::<AXUIElement>().ok());
    let mut page = crate::video::FrontPage {
        app_name: app.name,
        bundle_id: app.bundle_id,
        process_id: app.process_id,
        ..crate::video::FrontPage::default()
    };
    let Some(window) = window else { return Ok(page) };
    page.window_title = text_attribute(&window, "AXTitle").filter(|title| !title.trim().is_empty());
    page.window_frame = frame(&window);
    page.address = text_attribute(&window, "AXDocument").or_else(|| web_area_address(&application, &window));
    // Depth first, so the items come in the page's order, which pairs a transcript's times
    // with their words.
    let mut stack = vec![CFRetained::from(&*window)];
    let mut looked_at = 0;
    while let Some(element) = stack.pop() {
        looked_at += 1;
        if looked_at > MAX_PAGE_ELEMENTS || Instant::now() >= deadline {
            page.is_partial = true;
            break;
        }
        let role = text_attribute(&element, "AXRole").unwrap_or_default();
        match role.as_str() {
            "AXSlider" => page.items.push(crate::video::PageItem {
                role: "Slider".to_owned(),
                title: named(&element),
                value: text_attribute(&element, "AXValue"),
                value_text: text_attribute(&element, "AXValueDescription"),
                max_value: text_attribute(&element, "AXMaxValue"),
                frame: frame(&element),
                dom_id: None,
            }),
            // The id tells YouTube's skip button from any other.
            "AXButton" => page.items.push(with_ad_sign_frame(
                &element,
                crate::video::PageItem {
                    role: "Button".to_owned(),
                    title: named(&element),
                    dom_id: text_attribute(&element, "AXDOMIdentifier").filter(|id| !id.is_empty()),
                    ..crate::video::PageItem::default()
                },
            )),
            "AXStaticText" => page.items.push(with_ad_sign_frame(
                &element,
                crate::video::PageItem {
                    role: "StaticText".to_owned(),
                    value: text_attribute(&element, "AXValue"),
                    ..crate::video::PageItem::default()
                },
            )),
            // Never a text field's value: it may hold what the person is typing.
            "AXTextField" | "AXTextArea" | "AXSecureTextField" | "AXComboBox" => continue,
            "AXGroup" => {
                let id = text_attribute(&element, "AXDOMIdentifier").unwrap_or_default();
                if crate::video::is_skipped_section(&id) {
                    continue;
                }
                // Only ad interface sections are kept: the id is already read, so this costs
                // nothing, and other groups would only crowd the items.
                if crate::video::is_ad_mark(&id) {
                    page.items.push(crate::video::PageItem {
                        role: "Group".to_owned(),
                        frame: frame(&element),
                        dom_id: Some(id),
                        ..crate::video::PageItem::default()
                    });
                }
            }
            _ => {}
        }
        // Reversed onto the stack, so the first child is read next.
        stack.extend(child_elements(&element).into_iter().rev());
    }
    Ok(page)
}

/// `item` with the frame of `element` when it may be a sign of an ad: where it lies tells an
/// ad in the player from a sponsored card beside it. Other items go without, which saves two
/// queries for each of the page's many texts.
fn with_ad_sign_frame(element: &AXUIElement, item: crate::video::PageItem) -> crate::video::PageItem {
    if crate::video::is_ad_sign(&item) {
        crate::video::PageItem { frame: frame(element), ..item }
    } else {
        item
    }
}

/// Presses the skip button of an ad on the front window's page through Accessibility
/// (`AXPress`), so nothing moves the pointer or types. The button is the first one, in the
/// page's order, that [`crate::video::is_skip_item`] matches, or the button around a text it
/// matches. When `player` (the player's frame, from [`crate::video::player_of`]) is known,
/// only a button whose centre lies inside it is pressed, so a sponsored card beside the
/// player is never clicked; a button whose frame cannot be read is then passed over.
/// Nothing is pressed unless `may_press` accepts the front app's bundle id and the page's
/// address, both read in this same call. Searching stops at `budget`.
///
/// # Errors
/// Returns an error when Accessibility permission is missing or no app is frontmost.
pub fn press_skip_button(
    budget: Duration,
    player: Option<Frame>,
    may_press: &dyn Fn(Option<&str>, Option<&str>) -> bool,
) -> Result<crate::video::SkipPress, InspectError> {
    use crate::video::{PageItem, SkipPress, is_skip_item, is_skipped_section};
    let (app, application) = frontmost_application()?;
    let deadline = Instant::now() + budget;
    let window =
        attribute(&application, "AXFocusedWindow").and_then(|value| value.downcast::<AXUIElement>().ok());
    let Some(window) = window else { return Ok(SkipPress::NotAllowed) };
    let address = text_attribute(&window, "AXDocument").or_else(|| web_area_address(&application, &window));
    if !may_press(app.bundle_id.as_deref(), address.as_deref()) {
        return Ok(SkipPress::NotAllowed);
    }
    // Each element comes with the nearest button around it, which a matching text presses.
    let mut stack: Vec<(CFRetained<AXUIElement>, Option<CFRetained<AXUIElement>>)> = vec![(window, None)];
    let mut looked_at = 0;
    while let Some((element, around)) = stack.pop() {
        looked_at += 1;
        if looked_at > MAX_PAGE_ELEMENTS || Instant::now() >= deadline {
            break;
        }
        let role = text_attribute(&element, "AXRole").unwrap_or_default();
        let target = match role.as_str() {
            "AXButton" => {
                let item = PageItem {
                    role: "Button".to_owned(),
                    title: named(&element),
                    dom_id: text_attribute(&element, "AXDOMIdentifier").filter(|id| !id.is_empty()),
                    ..PageItem::default()
                };
                is_skip_item(&item).then(|| element.clone())
            }
            "AXStaticText" => {
                let item = PageItem {
                    role: "StaticText".to_owned(),
                    value: text_attribute(&element, "AXValue"),
                    ..PageItem::default()
                };
                if is_skip_item(&item) { around.clone() } else { None }
            }
            // Never a text field's value: it may hold what the person is typing.
            "AXTextField" | "AXTextArea" | "AXSecureTextField" | "AXComboBox" => continue,
            "AXGroup" => {
                let id = text_attribute(&element, "AXDOMIdentifier").unwrap_or_default();
                if is_skipped_section(&id) {
                    continue;
                }
                None
            }
            _ => None,
        };
        let target = target.filter(|button| {
            player.is_none_or(|player| frame(button).is_some_and(|at| crate::video::is_inside(at, player)))
        });
        if let Some(button) = target {
            // SAFETY: a valid element and the name of a standard action.
            let status = unsafe { button.perform_action(&CFString::from_str("AXPress")) };
            return Ok(if status == AXError::Success { SkipPress::Pressed } else { SkipPress::Refused });
        }
        let around = if role == "AXButton" { Some(element.clone()) } else { around };
        // Reversed onto the stack, so the first child is read next.
        stack.extend(child_elements(&element).into_iter().rev().map(|child| (child, around.clone())));
    }
    Ok(SkipPress::NotFound)
}

/// An element's title, else its description.
fn named(element: &AXUIElement) -> Option<String> {
    text_attribute(element, "AXTitle")
        .filter(|title| !title.trim().is_empty())
        .or_else(|| text_attribute(element, "AXDescription"))
}

/// Most elements looked at while searching a window for its web page.
const MAX_WEB_AREA_SEARCH: usize = 400;

/// Longest the search for a window's web page may take.
const WEB_AREA_TIME_BUDGET: Duration = Duration::from_secs(1);

/// How many parents up from the focused element a web page may be.
const MAX_WEB_AREA_CLIMB: usize = 60;

/// The address of the web page in `window`: the one that holds the focus, or else the
/// first found nearest the top.
fn web_area_address(application: &AXUIElement, window: &AXUIElement) -> Option<String> {
    // Each query can wait for the app; a slow one must not hold up the session.
    let deadline = Instant::now() + WEB_AREA_TIME_BUDGET;
    let mut element =
        attribute(application, "AXFocusedUIElement").and_then(|value| value.downcast::<AXUIElement>().ok());
    // The outermost web page above the focus: a frame inside the page has its own address,
    // which must not count as another page.
    let mut outermost = None;
    for _ in 0..MAX_WEB_AREA_CLIMB {
        let Some(current) = element else { break };
        if Instant::now() >= deadline {
            return None;
        }
        element = attribute(&current, "AXParent").and_then(|value| value.downcast::<AXUIElement>().ok());
        if text_attribute(&current, "AXRole").as_deref() == Some("AXWebArea") {
            outermost = Some(current);
        }
    }
    if let Some(web_area) = outermost {
        return address_of(&web_area);
    }
    // Breadth first, so the first page found is the outermost one.
    let mut queue = std::collections::VecDeque::from([CFRetained::from(window)]);
    let mut looked_at = 0;
    while let Some(element) = queue.pop_front() {
        looked_at += 1;
        if looked_at > MAX_WEB_AREA_SEARCH || Instant::now() >= deadline {
            return None;
        }
        if text_attribute(&element, "AXRole").as_deref() == Some("AXWebArea") {
            return address_of(&element);
        }
        queue.extend(child_elements(&element));
    }
    None
}

/// A web page's address.
fn address_of(web_area: &AXUIElement) -> Option<String> {
    match attribute(web_area, "AXURL")?.downcast::<objc2_core_foundation::CFURL>() {
        Ok(url) => Some(url.string().to_string()),
        Err(other) => other.downcast_ref::<CFString>().map(ToString::to_string),
    }
}

/// Finds the list that `control` opened (a pop-up button's list, also in web pages) and
/// presses the item that `choose` picks from its titles.
///
/// # Errors
/// Returns an error when Accessibility permission is missing or no app is frontmost.
pub fn choose_menu_item(
    control: &Frame,
    choose: &dyn Fn(&[String]) -> Option<usize>,
) -> Result<MenuChoice, InspectError> {
    let (_, application) = frontmost_application()?;
    let Some(menu) = open_menu_by(&application, control) else { return Ok(MenuChoice::NoMenu) };
    let items: Vec<CFRetained<AXUIElement>> = child_elements(&menu)
        .into_iter()
        .filter(|item| text_attribute(item, "AXRole").as_deref() == Some("AXMenuItem"))
        .collect();
    let titles: Vec<String> =
        items.iter().map(|item| text_attribute(item, "AXTitle").unwrap_or_default()).collect();
    let Some(item) = choose(&titles).and_then(|index| items.get(index)) else {
        return Ok(MenuChoice::NotListed);
    };
    // SAFETY: a valid element and action name. The status is not trusted either way.
    let _ = unsafe { item.perform_action(&CFString::from_str("AXPress")) };
    Ok(MenuChoice::Pressed)
}

/// What is left of a snapshot's limits.
struct Budget {
    elements: usize,
    deadline: Instant,
}

impl Budget {
    fn is_timed_out(&self) -> bool {
        Instant::now() >= self.deadline
    }

    fn is_spent(&self) -> bool {
        self.elements == 0 || self.is_timed_out()
    }
}

fn read_element(element: &AXUIElement, depth: usize, budget: &mut Budget) -> Element {
    budget.elements = budget.elements.saturating_sub(1);
    // Each read can wait for the app. Once the deadline passes nothing more is asked, and
    // everything is read before the children so no queries remain when the walk unwinds.
    let read = |name: &str, budget: &Budget| {
        if budget.is_timed_out() { None } else { text_attribute(element, name) }
    };
    let role = read("AXRole", budget).unwrap_or_else(|| "AXUnknown".to_owned());
    let title = read("AXTitle", budget)
        .filter(|title| !title.trim().is_empty())
        .or_else(|| read("AXDescription", budget));
    // A password field is a text field with its own subrole. Its value is never read, and it
    // is shown under its own role so nothing downstream mistakes it for a plain field.
    // A text field whose subrole could not be read (the app did not answer) may be a
    // password field: its value is left unread too, rather than risk it. Most plain fields
    // have no subrole at all, and that is an answer.
    let subrole = if budget.is_timed_out() { Subrole::Unread } else { subrole(element) };
    let is_secure = role == "AXSecureTextField"
        || matches!(&subrole, Subrole::Named(name) if name == "AXSecureTextField");
    // A role that was not read either ("AXUnknown") could be a text field too.
    let is_unanswered =
        matches!(role.as_str(), "AXTextField" | "AXUnknown") && matches!(subrole, Subrole::Unread);
    let value = if is_secure || is_unanswered { None } else { read("AXValue", budget) };
    let role = if is_secure { "AXSecureTextField".to_owned() } else { role };
    let frame = if budget.is_timed_out() { None } else { frame(element) };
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
    usable_areas(mtm).into_iter().next().map(|(_, frame)| frame)
}

/// The usable part of every connected screen (excluding menu bar and Dock), keyed by each
/// screen's `CGDirectDisplayID`, in global top-left Accessibility coordinates.
pub fn usable_areas(mtm: MainThreadMarker) -> Vec<(u32, Frame)> {
    use objc2_foundation::{NSNumber, ns_string};
    let screens = NSScreen::screens(mtm);
    let Some(primary) = screens.firstObject() else {
        return Vec::new();
    };
    let primary_height = primary.frame().size.height;
    let key = ns_string!("NSScreenNumber");
    screens
        .iter()
        .filter_map(|screen| {
            let desc = screen.deviceDescription();
            let display_id = desc
                .objectForKey(key)
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .map(|number| number.unsignedIntValue())?;
            let visible = screen.visibleFrame();
            Some((
                display_id,
                Frame {
                    x: visible.origin.x,
                    // AppKit measures from the bottom-left of the primary screen.
                    y: primary_height - (visible.origin.y + visible.size.height),
                    width: visible.size.width,
                    height: visible.size.height,
                },
            ))
        })
        .collect()
}

/// The global screen frame of the frontmost app's focused window, if readable.
pub fn frontmost_window_frame() -> Option<Frame> {
    let (_, application) = frontmost_application().ok()?;
    let window =
        attribute(&application, "AXFocusedWindow").and_then(|value| value.downcast::<AXUIElement>().ok())?;
    frame(&window)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_allows_attributes_on_last_element_before_deadline() {
        let mut budget = Budget { elements: 1, deadline: Instant::now() + Duration::from_secs(60) };
        assert!(!budget.is_timed_out());
        assert!(!budget.is_spent());

        budget.elements = budget.elements.saturating_sub(1);
        assert!(!budget.is_timed_out());
        assert!(budget.is_spent());

        let deadline = Instant::now().checked_sub(Duration::from_millis(1)).unwrap_or_else(Instant::now);
        let expired = Budget { elements: 10, deadline };
        assert!(expired.is_timed_out());
        assert!(expired.is_spent());
    }
}
