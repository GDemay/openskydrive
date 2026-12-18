//! The menu-bar item: shows that a session is running and offers Stop, Quit and a switch for
//! the assistant's cursor. When a newer version is known, a line in the menu says so.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValue, NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuDelegate, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSURL, ns_string};
use std::cell::Cell;
use std::sync::{Arc, OnceLock};

/// Marks the menu line that tells of a newer version, so it can be found again.
const UPDATE_ITEM_TAG: isize = 1;

/// The menu line for a newer version.
pub fn update_title(version: &str) -> String {
    format!("Version {version} is available…")
}

/// What the menu's commands do.
pub struct Actions {
    /// Whether the assistant's cursor is shown; the menu item's tick follows it.
    pub is_cursor_shown: Cell<bool>,
    /// Shows or hides the assistant's cursor.
    pub on_cursor_shown: Box<dyn Fn(bool)>,
    /// Stop what the assistant is saying and doing; the session goes on.
    pub on_stop: Box<dyn Fn()>,
    /// End the session and the app.
    pub on_quit: Box<dyn Fn()>,
    /// The newer version, once it is known. Filled in from another thread; the menu reads
    /// it each time it opens.
    pub newer_version: Arc<OnceLock<String>>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements, and this class adds no `Drop`
    // logic beyond dropping its Rust fields. It is created and used on the main thread only.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenSkyDriveMenuTarget"]
    #[ivars = Actions]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(stop:))]
        fn stop(&self, _sender: Option<&AnyObject>) {
            (self.ivars().on_stop)();
        }

        #[unsafe(method(toggleCursor:))]
        fn toggle_cursor(&self, sender: Option<&AnyObject>) {
            let actions = self.ivars();
            let is_shown = !actions.is_cursor_shown.get();
            actions.is_cursor_shown.set(is_shown);
            if let Some(item) = sender.and_then(|sender| sender.downcast_ref::<NSMenuItem>()) {
                item.setState(tick(is_shown));
            }
            (actions.on_cursor_shown)(is_shown);
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            (self.ivars().on_quit)();
        }

        #[unsafe(method(openReleases:))]
        fn open_releases(&self, _sender: Option<&AnyObject>) {
            let page = NSURL::URLWithString(&NSString::from_str(osd_engine::update::RELEASES_PAGE));
            if let Some(page) = page {
                NSWorkspace::sharedWorkspace().openURL(&page);
            }
        }
    }

    unsafe impl NSObjectProtocol for MenuTarget {}

    unsafe impl NSMenuDelegate for MenuTarget {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            let Some(version) = self.ivars().newer_version.get() else { return };
            if let Some(item) = menu.itemWithTag(UPDATE_ITEM_TAG) {
                item.setTitle(&NSString::from_str(&update_title(version)));
                item.setHidden(false);
            }
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, actions: Actions) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(actions);
        // SAFETY: the designated initialiser of the superclass, called once on a freshly
        // allocated object whose fields are set.
        unsafe { msg_send![super(this), init] }
    }
}

/// The installed menu-bar item. It disappears when this is dropped.
pub struct StatusItem {
    item: Retained<NSStatusItem>,
    // Menu items do not retain their target, so it is kept alive here.
    _target: Retained<MenuTarget>,
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// Puts the item in the menu bar.
pub fn install(mtm: MainThreadMarker, actions: Actions) -> StatusItem {
    let target = MenuTarget::new(mtm, actions);
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        button.setTitle(ns_string!("◉ OSD"));
    }
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let header = menu_item(mtm, ns_string!("OpenSkyDrive is listening"), None, &target);
    header.setEnabled(false);
    menu.addItem(&header);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&menu_item(mtm, ns_string!("Stop (Esc Esc)"), Some(sel!(stop:)), &target));
    let cursor = menu_item(mtm, ns_string!("Show Cursor"), Some(sel!(toggleCursor:)), &target);
    cursor.setState(tick(target.ivars().is_cursor_shown.get()));
    menu.addItem(&cursor);
    // Hidden until a newer version is known; see `menu_needs_update`.
    let update = menu_item(mtm, ns_string!(""), Some(sel!(openReleases:)), &target);
    update.setTag(UPDATE_ITEM_TAG);
    update.setHidden(true);
    menu.addItem(&update);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&menu_item(mtm, ns_string!("Quit OpenSkyDrive"), Some(sel!(quit:)), &target));
    // The menu does not retain its delegate; `StatusItem` keeps the target alive.
    menu.setDelegate(Some(ProtocolObject::from_ref(&*target)));
    item.setMenu(Some(&menu));
    StatusItem { item, _target: target }
}

/// The tick beside a menu item that is switched on.
fn tick(is_on: bool) -> NSControlStateValue {
    if is_on { NSControlStateValueOn } else { NSControlStateValueOff }
}

fn menu_item(
    mtm: MainThreadMarker,
    title: &NSString,
    action: Option<objc2::runtime::Sel>,
    target: &MenuTarget,
) -> Retained<NSMenuItem> {
    // SAFETY: a standard initialiser with a valid title and an empty key equivalent; the
    // target implements the selectors passed here and outlives the menu (see `StatusItem`).
    unsafe {
        let item = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            title,
            action,
            ns_string!(""),
        );
        item.setTarget(Some(target));
        item
    }
}

#[cfg(test)]
mod tests {
    use super::update_title;

    #[test]
    fn the_update_line_names_the_version() {
        assert_eq!(update_title("0.2.0"), "Version 0.2.0 is available…");
    }
}
