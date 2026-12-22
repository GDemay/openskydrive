//! The real macOS event sink, built on `CGEvent`.

use crate::{
    EventSink, InputError, KeyDown, KeyWatch, MouseAction, PersonKey, PictureGeometry, ScreenPoint,
    WindowOnScreen,
};
use core_foundation::runloop::{CFRunLoop, kCFRunLoopCommonModes};
use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventType, CGMouseButton, CallbackResult, EventField, ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use osd_command::{Modifiers, MouseButton};
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

/// Marker stored in every event this crate posts, so an input monitor can tell the app's own
/// events apart from the person's physical input.
pub const SYNTHETIC_EVENT_TAG: i64 = 0x4F53_4431;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGEventTapEnable(tap: *mut std::ffi::c_void, enable: bool);
}

/// True when this process is trusted for Accessibility (reading other apps' interfaces).
pub fn is_accessibility_trusted() -> bool {
    // SAFETY: takes no arguments, has no preconditions and only reads system state.
    unsafe { AXIsProcessTrusted() }
}

/// True when this process may post mouse and keyboard events.
pub fn can_post_events() -> bool {
    // SAFETY: takes no arguments, has no preconditions and only reads system state.
    unsafe { CGPreflightPostEventAccess() }
}

/// True when this process may control the mouse and keyboard: both checks above pass.
pub fn has_input_permission() -> bool {
    is_accessibility_trusted() && can_post_events()
}

/// Asks macOS to show its permission prompt for posting events. Returns the current state.
pub fn request_input_permission() -> bool {
    // SAFETY: takes no arguments and has no preconditions; it may show a system dialog.
    unsafe { CGRequestPostEventAccess() }
}

/// Every window on screen, from front to back. `None` when the system gives no list.
pub fn windows_on_screen() -> Option<Vec<WindowOnScreen>> {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::{CFString, CFStringRef};
    use core_graphics::geometry::CGRect;
    use core_graphics::window::{
        copy_window_info, kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer,
        kCGWindowListOptionOnScreenOnly, kCGWindowOwnerPID,
    };

    let list = copy_window_info(kCGWindowListOptionOnScreenOnly, kCGNullWindowID)?;
    // SAFETY: these are constant strings owned by the system for the life of the process.
    let key = |name: CFStringRef| unsafe { CFString::wrap_under_get_rule(name) };
    // SAFETY: reading the statics only copies a pointer the system set up at load time.
    let (owner_key, layer_key, bounds_key, alpha_key) =
        unsafe { (key(kCGWindowOwnerPID), key(kCGWindowLayer), key(kCGWindowBounds), key(kCGWindowAlpha)) };
    let windows = list
        .iter()
        .filter_map(|item| {
            // SAFETY: the window list is documented to hold dictionaries with string keys;
            // the array keeps each one alive while it is read here.
            let window: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule((*item).cast::<_>() as CFDictionaryRef) };
            let number = |key: &CFString| window.find(key)?.downcast::<CFNumber>()?.to_i32();
            let bounds = window.find(&bounds_key)?.downcast::<CFDictionary>()?;
            let bounds = CGRect::from_dict_representation(&bounds)?;
            Some(WindowOnScreen {
                process_id: number(&owner_key)?,
                layer: number(&layer_key)?,
                x: bounds.origin.x,
                y: bounds.origin.y,
                width: bounds.size.width,
                height: bounds.size.height,
                // A window whose alpha cannot be read is taken as visible.
                is_visible: window
                    .find(&alpha_key)
                    .and_then(|alpha| alpha.downcast::<CFNumber>())
                    .and_then(|alpha| alpha.to_f64())
                    .is_none_or(|alpha| alpha > 0.0),
            })
        })
        .collect();
    Some(windows)
}

/// Geometry for a picture of the given pixel size that covers the whole main display.
pub fn main_display_geometry(picture_width: f64, picture_height: f64) -> PictureGeometry {
    display_geometry_for(CGDisplay::main().id, picture_width, picture_height)
}

/// Geometry for a picture of the given pixel size that covers the display `display_id`
/// (preserving arbitrary global origins, including negative coordinates on secondary screens).
pub fn display_geometry_for(display_id: u32, picture_width: f64, picture_height: f64) -> PictureGeometry {
    let bounds = CGDisplay::new(display_id).bounds();
    PictureGeometry {
        display_origin: ScreenPoint { x: bounds.origin.x, y: bounds.origin.y },
        points_per_pixel: bounds.size.width / picture_width,
        width: picture_width,
        height: picture_height,
    }
}

/// A running monitor of the person's key presses. Monitoring stops when this is dropped.
pub struct KeyMonitor {
    _tap: CGEventTap<'static>,
}

/// The device-dependent flag macOS sets while the right Option key is down
/// (`NX_DEVICERALTKEYMASK`), which tells it apart from the left one.
const RIGHT_OPTION_DOWN_FLAG: u64 = 0x40;

/// Watches every key press on the Mac, without changing or blocking any, and reports what
/// the person's own presses mean, including the talk key going down and up. Events posted by this app are recognised by their tag and
/// ignored. Must be called on the thread whose run loop will keep running (the main thread);
/// `on_key` is called on that thread and must return quickly.
///
/// # Errors
/// Returns [`InputError::PermissionDenied`] when macOS refuses the monitor, which it does
/// without Accessibility or Input Monitoring permission.
pub fn monitor_keys(on_key: impl Fn(PersonKey) + Send + 'static) -> Result<KeyMonitor, InputError> {
    let watch = Mutex::new(KeyWatch::default());
    // The tap's port, filled in once the tap exists, so the callback can switch it back on.
    let port = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let callback_port = std::sync::Arc::clone(&port);
    let tap = CGEventTap::new(
        CGEventTapLocation::Session,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::ListenOnly,
        vec![
            CGEventType::KeyDown,
            CGEventType::FlagsChanged,
            CGEventType::LeftMouseDown,
            CGEventType::RightMouseDown,
            CGEventType::OtherMouseDown,
        ],
        move |_, event_type, event| {
            if matches!(event_type, CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput) {
                // macOS switches a tap off when it thinks it is slow. Without this the stop
                // gesture would quietly stop working for the rest of the session.
                let address = callback_port.load(std::sync::atomic::Ordering::SeqCst);
                if address != 0 {
                    // SAFETY: the address is the tap's own mach port, stored below right after
                    // the tap was created; the tap, and so the port, lives until the app exits.
                    unsafe { CGEventTapEnable(address as *mut std::ffi::c_void, true) };
                }
                return CallbackResult::Keep;
            }
            if matches!(
                event_type,
                CGEventType::LeftMouseDown | CGEventType::RightMouseDown | CGEventType::OtherMouseDown
            ) {
                if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) != SYNTHETIC_EVENT_TAG {
                    on_key(PersonKey::Clicked);
                }
                return CallbackResult::Keep;
            }
            if matches!(event_type, CGEventType::FlagsChanged) {
                let key_code =
                    u16::try_from(event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE))
                        .unwrap_or(u16::MAX);
                let is_down = event.get_flags().bits() & RIGHT_OPTION_DOWN_FLAG != 0;
                let is_synthetic =
                    event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == SYNTHETIC_EVENT_TAG;
                if let Some(meaning) = crate::on_modifier_change(key_code, is_down, is_synthetic) {
                    on_key(meaning);
                }
                return CallbackResult::Keep;
            }
            if matches!(event_type, CGEventType::KeyDown) {
                let key = KeyDown {
                    // Key codes are small; anything else cannot be Escape and reads as "a key".
                    key_code: u16::try_from(
                        event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE),
                    )
                    .unwrap_or(u16::MAX),
                    is_synthetic: event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA)
                        == SYNTHETIC_EVENT_TAG,
                    is_repeat: event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0,
                };
                let meaning = watch.lock().ok().and_then(|mut watch| watch.on_key_down(key, Instant::now()));
                if let Some(meaning) = meaning {
                    on_key(meaning);
                }
            }
            CallbackResult::Keep
        },
    )
    .map_err(|()| InputError::PermissionDenied)?;
    let source =
        tap.mach_port().create_runloop_source(0).map_err(|()| InputError::EventCreation("a key monitor"))?;
    // SAFETY: `kCFRunLoopCommonModes` is a constant CoreFoundation string that lives for the
    // whole process; reading it has no preconditions.
    CFRunLoop::get_current().add_source(&source, unsafe { kCFRunLoopCommonModes });
    {
        use core_foundation::base::TCFType;
        port.store(tap.mach_port().as_concrete_TypeRef() as usize, std::sync::atomic::Ordering::SeqCst);
    }
    tap.enable();
    Ok(KeyMonitor { _tap: tap })
}

/// Posts events to macOS through the HID event tap.
pub struct CgSink {
    source: CGEventSource,
}

// SAFETY: the only field is a CoreFoundation event source. It is never shared: the sink is
// owned by one executor and used by one thread at a time (behind a mutex when it moves), which
// is the access pattern CoreFoundation objects support.
unsafe impl Send for CgSink {}

impl CgSink {
    /// Creates the sink.
    ///
    /// # Errors
    /// Returns [`InputError::PermissionDenied`] without Accessibility permission, or
    /// [`InputError::EventCreation`] if macOS refuses to create an event source.
    pub fn new() -> Result<Self, InputError> {
        if !has_input_permission() {
            return Err(InputError::PermissionDenied);
        }
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
            .map_err(|()| InputError::EventCreation("an event source"))?;
        Ok(Self { source })
    }

    fn post(event: &CGEvent, modifiers: Modifiers) {
        // Flags are always set explicitly so physically held modifiers never leak into our events.
        event.set_flags(flags_for(modifiers));
        event.set_integer_value_field(EventField::EVENT_SOURCE_USER_DATA, SYNTHETIC_EVENT_TAG);
        event.post(CGEventTapLocation::HID);
    }
}

fn flags_for(modifiers: Modifiers) -> CGEventFlags {
    let mut flags = CGEventFlags::empty();
    flags.set(CGEventFlags::CGEventFlagCommand, modifiers.command);
    flags.set(CGEventFlags::CGEventFlagShift, modifiers.shift);
    flags.set(CGEventFlags::CGEventFlagAlternate, modifiers.option);
    flags.set(CGEventFlags::CGEventFlagControl, modifiers.control);
    flags.set(CGEventFlags::CGEventFlagSecondaryFn, modifiers.function);
    flags
}

fn event_type(action: MouseAction, button: MouseButton) -> CGEventType {
    match (action, button) {
        (MouseAction::Move, _) => CGEventType::MouseMoved,
        (MouseAction::Down, MouseButton::Left) => CGEventType::LeftMouseDown,
        (MouseAction::Up, MouseButton::Left) => CGEventType::LeftMouseUp,
        (MouseAction::Drag, MouseButton::Left) => CGEventType::LeftMouseDragged,
        (MouseAction::Down, MouseButton::Right) => CGEventType::RightMouseDown,
        (MouseAction::Up, MouseButton::Right) => CGEventType::RightMouseUp,
        (MouseAction::Drag, MouseButton::Right) => CGEventType::RightMouseDragged,
        (MouseAction::Down, MouseButton::Middle) => CGEventType::OtherMouseDown,
        (MouseAction::Up, MouseButton::Middle) => CGEventType::OtherMouseUp,
        (MouseAction::Drag, MouseButton::Middle) => CGEventType::OtherMouseDragged,
    }
}

fn cg_button(button: MouseButton) -> CGMouseButton {
    match button {
        MouseButton::Left => CGMouseButton::Left,
        MouseButton::Right => CGMouseButton::Right,
        MouseButton::Middle => CGMouseButton::Center,
    }
}

impl EventSink for CgSink {
    fn pointer_position(&mut self) -> Result<ScreenPoint, InputError> {
        let event = CGEvent::new(self.source.clone()).map_err(|()| InputError::PointerUnavailable)?;
        let location = event.location();
        Ok(ScreenPoint { x: location.x, y: location.y })
    }

    fn mouse(
        &mut self,
        action: MouseAction,
        button: MouseButton,
        at: ScreenPoint,
        click_count: u8,
        modifiers: Modifiers,
    ) -> Result<(), InputError> {
        let event = CGEvent::new_mouse_event(
            self.source.clone(),
            event_type(action, button),
            CGPoint::new(at.x, at.y),
            cg_button(button),
        )
        .map_err(|()| InputError::EventCreation("a mouse event"))?;
        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, i64::from(click_count));
        Self::post(&event, modifiers);
        Ok(())
    }

    fn key(&mut self, keycode: u16, is_down: bool, modifiers: Modifiers) -> Result<(), InputError> {
        let event = CGEvent::new_keyboard_event(self.source.clone(), keycode, is_down)
            .map_err(|()| InputError::EventCreation("a keyboard event"))?;
        Self::post(&event, modifiers);
        Ok(())
    }

    fn type_character(&mut self, character: char) -> Result<(), InputError> {
        let mut buffer = [0u16; 2];
        let units = character.encode_utf16(&mut buffer);
        for is_down in [true, false] {
            let event = CGEvent::new_keyboard_event(self.source.clone(), 0, is_down)
                .map_err(|()| InputError::EventCreation("a keyboard event"))?;
            event.set_string_from_utf16_unchecked(units);
            Self::post(&event, Modifiers::default());
        }
        Ok(())
    }

    fn scroll(&mut self, dy: i32, dx: i32, modifiers: Modifiers) -> Result<(), InputError> {
        // CoreGraphics treats positive wheel values as "up" and "left"; the command language
        // treats positive values as "down" and "right".
        let event = CGEvent::new_scroll_event(
            self.source.clone(),
            ScrollEventUnit::PIXEL,
            2,
            dy.saturating_neg(),
            dx.saturating_neg(),
            0,
        )
        .map_err(|()| InputError::EventCreation("a scroll event"))?;
        Self::post(&event, modifiers);
        Ok(())
    }

    fn pause(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

#[cfg(test)]
mod window_list_tests {
    use super::windows_on_screen;

    /// Reads the real window list. It may be empty where there is no screen, so only what
    /// must hold for any answer is checked.
    #[test]
    fn listed_windows_have_an_owner_and_a_size() {
        let windows = windows_on_screen().unwrap_or_default();
        for window in &windows {
            assert!(window.process_id > 0, "{window:?}");
            assert!(window.width >= 0.0 && window.height >= 0.0, "{window:?}");
        }
    }
}
