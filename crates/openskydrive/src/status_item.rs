//! The menu-bar item: shows that a session is running, and whether listening is paused, and
//! offers Pause, Quit and switches for the assistant's cursor and for spoken replies, and the
//! tutor mode. When a newer version is known, a line in the menu says so.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValue, NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuDelegate, NSMenuItem,
    NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, NSTimer, NSURL, ns_string};
use osd_engine::language::Language;
use osd_engine::tutor_mode::TutorMode;
use std::cell::Cell;
use std::sync::{Arc, OnceLock};

/// Marks the menu line that tells of a newer version, so it can be found again.
const UPDATE_ITEM_TAG: isize = 1;
/// Marks the line that pauses or resumes listening.
const PAUSE_ITEM_TAG: isize = 8;
/// The first line of the menu while listening is paused.
const PAUSED_HEADER: &str = "OpenSkyDrive is paused";

/// How often the menu-bar icon checks whether listening is paused, in seconds.
const ICON_REFRESH_SECONDS: f64 = 0.5;

/// The title of the line that pauses or resumes listening.
fn pause_title(is_paused: bool) -> &'static str {
    if is_paused { "Resume Listening (Esc Esc)" } else { "Pause Listening (Esc Esc)" }
}

/// The menu-bar icon: a hollow circle while listening is paused, which is the only sign of a
/// pause when the cursor is turned off.
fn icon_title(is_paused: bool) -> &'static str {
    if is_paused { "◌ OSD" } else { "◉ OSD" }
}

/// Marks the menu lines for the task.
const TASK_TOGGLE_TAG: isize = 2;
const TASK_STOP_TAG: isize = 3;
/// Marks the first line of the menu, which tells of the task while one is open.
const HEADER_TAG: isize = 4;
/// Marks the switch for spoken replies, whose tick is brought up to date when the menu opens.
const REPLY_TAG: isize = 5;
/// The first line of the menu while no task is open.
const HEADER: &str = "OpenSkyDrive is listening";
/// Marks the menu line that shows the cost so far.
const COST_ITEM_TAG: isize = 6;
/// Marks the "Tutor" line, whose submenu holds one line per mode.
const TUTOR_TAG: isize = 7;
/// Marks the "Language" line, whose submenu holds one line per supported language.
const LANGUAGE_TAG: isize = 9;
/// The tag of the first mode's line in the "Tutor" submenu; the others follow in menu order.
const FIRST_TUTOR_MODE_TAG: isize = 10;
/// The tag of the first language's line in the "Language" submenu.
const FIRST_LANGUAGE_TAG: isize = 30;

/// The tag of `mode`'s line in the "Tutor" submenu.
pub fn tutor_tag(mode: TutorMode) -> isize {
    let index = TutorMode::ALL.iter().position(|each| *each == mode).unwrap_or_default();
    FIRST_TUTOR_MODE_TAG + isize::try_from(index).unwrap_or_default()
}

/// The mode a line of the "Tutor" submenu stands for, or `None` for any other tag.
pub fn tutor_mode_for_tag(tag: isize) -> Option<TutorMode> {
    TutorMode::ALL.into_iter().find(|mode| tutor_tag(*mode) == tag)
}

/// The tag of `language`'s line in the "Language" submenu.
pub fn language_tag(language: Language) -> isize {
    let index = Language::ALL.iter().position(|each| *each == language).unwrap_or_default();
    FIRST_LANGUAGE_TAG + isize::try_from(index).unwrap_or_default()
}

/// The language a line of the "Language" submenu stands for, or `None` for any other tag.
pub fn language_for_tag(tag: isize) -> Option<Language> {
    Language::ALL.into_iter().find(|language| language_tag(*language) == tag)
}

/// The menu line for the cost so far, such as
/// `Estimated API cost since start: $0.042 (prices of 2026-12)`.
pub fn cost_title(summary: &str) -> String {
    format!("Estimated API cost since start: {summary} (prices of {})", osd_engine::cost::PRICES_CHECKED)
}

/// What the menu shows of the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskShown {
    /// No task, or it has ended: the task lines are hidden.
    None,
    /// A task runs: it can be paused or stopped.
    Running,
    /// A task is paused: it can be resumed or stopped.
    Paused,
}

/// The title of the line that pauses or resumes the task, if it is shown.
pub fn task_toggle_title(shown: TaskShown) -> Option<&'static str> {
    match shown {
        TaskShown::None => None,
        TaskShown::Running => Some("Pause Task"),
        TaskShown::Paused => Some("Resume Task"),
    }
}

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
    /// Whether replies are spoken (ticked) or written; read each time the menu opens, since
    /// the model can also switch it.
    pub is_reply_spoken: Box<dyn Fn() -> bool>,
    /// Turns spoken replies on (true) or off, so they are written instead.
    pub on_reply_spoken: Box<dyn Fn(bool)>,
    /// False when the session has no sound (`--no-audio`): replies are always written, and
    /// the switch is shown greyed out.
    pub can_speak: bool,
    /// The tutor mode now; read each time the menu opens, since the model can also change it.
    pub tutor_mode: Box<dyn Fn() -> TutorMode>,
    /// Sets the tutor mode the person picked.
    pub on_tutor_mode: Box<dyn Fn(TutorMode)>,
    /// False when the session has no board or no lesson planner: the "Tutor" line is shown
    /// greyed out.
    pub can_tutor: bool,
    /// The active language; read each time the menu opens since the model can also switch it.
    pub language: Box<dyn Fn() -> Language>,
    /// Sets the language the person picked.
    pub on_language: Box<dyn Fn(Language)>,
    /// Whether listening is paused.
    pub is_paused: Box<dyn Fn() -> bool>,
    /// Listening: stop what the assistant is saying and doing, and pause listening.
    /// Paused: listen again. The session goes on either way.
    pub on_stop: Box<dyn Fn()>,
    /// End the session and the app.
    pub on_quit: Box<dyn Fn()>,
    /// Pause a running task, or resume a paused one, as the menu showed it when it opened.
    pub on_task_toggle: Box<dyn Fn(TaskShown)>,
    /// How the task stood when the menu last opened. Clicking the menu is itself the person's
    /// input, which may change the task before the choice arrives.
    pub task_shown_at_open: Cell<TaskShown>,
    /// Stop the task.
    pub on_task_stop: Box<dyn Fn()>,
    /// Told when the menu opens (true) and closes (false): a click that opened it is not the
    /// person taking over a task.
    pub on_menu_shown: Box<dyn Fn(bool)>,
    /// The task's line, read each time the menu opens; `None` while no task is open.
    pub task_line: Box<dyn Fn() -> Option<String>>,
    /// How the task stands, read each time the menu opens.
    pub task_shown: Box<dyn Fn() -> TaskShown>,
    /// The newer version, once it is known. Filled in from another thread; the menu reads
    /// it each time it opens.
    pub newer_version: Arc<OnceLock<String>>,
    /// The cost of the API use so far, for the menu, such as `$0.042`.
    pub cost: Box<dyn Fn() -> String>,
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

        /// Called by the icon's timer, whose user info is the menu-bar item.
        #[unsafe(method(refreshIcon:))]
        fn refresh_icon(&self, sender: Option<&AnyObject>) {
            let Some(timer) = sender.and_then(|sender| sender.downcast_ref::<NSTimer>()) else { return };
            let Some(info) = timer.userInfo() else { return };
            let Some(item) = info.downcast_ref::<NSStatusItem>() else { return };
            let Some(button) = item.button(self.mtm()) else { return };
            let title = icon_title((self.ivars().is_paused)());
            if button.title().to_string() != title {
                button.setTitle(&NSString::from_str(title));
            }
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

        #[unsafe(method(toggleReplySpoken:))]
        fn toggle_reply_spoken(&self, sender: Option<&AnyObject>) {
            let actions = self.ivars();
            let is_spoken = !(actions.is_reply_spoken)();
            if let Some(item) = sender.and_then(|sender| sender.downcast_ref::<NSMenuItem>()) {
                item.setState(tick(is_spoken));
            }
            (actions.on_reply_spoken)(is_spoken);
        }

        #[unsafe(method(chooseTutorMode:))]
        fn choose_tutor_mode(&self, sender: Option<&AnyObject>) {
            let Some(item) = sender.and_then(|sender| sender.downcast_ref::<NSMenuItem>()) else { return };
            let Some(mode) = tutor_mode_for_tag(item.tag()) else { return };
            // The ticks are set again from the mode each time the menu opens.
            (self.ivars().on_tutor_mode)(mode);
        }

        #[unsafe(method(chooseLanguage:))]
        fn choose_language(&self, sender: Option<&AnyObject>) {
            let Some(item) = sender.and_then(|sender| sender.downcast_ref::<NSMenuItem>()) else { return };
            let Some(language) = language_for_tag(item.tag()) else { return };
            (self.ivars().on_language)(language);
        }

        #[unsafe(method(toggleTask:))]
        fn toggle_task(&self, _sender: Option<&AnyObject>) {
            let actions = self.ivars();
            (actions.on_task_toggle)(actions.task_shown_at_open.get());
        }

        #[unsafe(method(stopTask:))]
        fn stop_task(&self, _sender: Option<&AnyObject>) {
            (self.ivars().on_task_stop)();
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
        #[unsafe(method(menuWillOpen:))]
        fn menu_will_open(&self, _menu: &NSMenu) {
            (self.ivars().on_menu_shown)(true);
        }

        #[unsafe(method(menuDidClose:))]
        fn menu_did_close(&self, _menu: &NSMenu) {
            (self.ivars().on_menu_shown)(false);
        }

        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            let is_paused = (self.ivars().is_paused)();
            if let Some(header) = menu.itemWithTag(HEADER_TAG) {
                let line = if is_paused { None } else { (self.ivars().task_line)() };
                let fallback = if is_paused { PAUSED_HEADER } else { HEADER };
                header.setTitle(&NSString::from_str(line.as_deref().unwrap_or(fallback)));
            }
            if let Some(item) = menu.itemWithTag(PAUSE_ITEM_TAG) {
                item.setTitle(&NSString::from_str(pause_title(is_paused)));
            }
            if let Some(item) = menu.itemWithTag(REPLY_TAG) {
                item.setState(tick((self.ivars().is_reply_spoken)()));
            }
            if let Some(submenu) = menu.itemWithTag(TUTOR_TAG).and_then(|item| item.submenu()) {
                tick_tutor_mode(&submenu, (self.ivars().tutor_mode)());
            }
            if let Some(submenu) = menu.itemWithTag(LANGUAGE_TAG).and_then(|item| item.submenu()) {
                tick_language(&submenu, (self.ivars().language)());
            }
            let shown = (self.ivars().task_shown)();
            self.ivars().task_shown_at_open.set(shown);
            let title = task_toggle_title(shown);
            if let Some(item) = menu.itemWithTag(TASK_TOGGLE_TAG) {
                item.setTitle(&NSString::from_str(title.unwrap_or_default()));
                item.setHidden(title.is_none());
            }
            if let Some(item) = menu.itemWithTag(TASK_STOP_TAG) {
                item.setHidden(title.is_none());
            }
            if let Some(item) = menu.itemWithTag(COST_ITEM_TAG) {
                item.setTitle(&NSString::from_str(&cost_title(&(self.ivars().cost)())));
                item.setToolTip(Some(ns_string!(
                    "An estimate from the tokens each answer reports and the provider's list prices, not the bill."
                )));
            }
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
    /// Keeps the icon in step with the pause; stopped when the item goes.
    icon_timer: Retained<NSTimer>,
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        self.icon_timer.invalidate();
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

/// Puts the item in the menu bar.
pub fn install(mtm: MainThreadMarker, actions: Actions) -> StatusItem {
    let target = MenuTarget::new(mtm, actions);
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        button.setTitle(&NSString::from_str(icon_title((target.ivars().is_paused)())));
    }
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let header = menu_item(mtm, &NSString::from_str(HEADER), None, &target);
    header.setEnabled(false);
    header.setTag(HEADER_TAG);
    menu.addItem(&header);
    // Filled in each time the menu opens; see `menu_needs_update`.
    let cost = menu_item(mtm, &NSString::from_str(&cost_title(&(target.ivars().cost)())), None, &target);
    cost.setTag(COST_ITEM_TAG);
    cost.setEnabled(false);
    menu.addItem(&cost);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let pause = menu_item(
        mtm,
        &NSString::from_str(pause_title((target.ivars().is_paused)())),
        Some(sel!(stop:)),
        &target,
    );
    pause.setTag(PAUSE_ITEM_TAG);
    menu.addItem(&pause);
    // Hidden until a task is open; see `menu_needs_update`.
    let task_toggle = menu_item(mtm, ns_string!("Pause Task"), Some(sel!(toggleTask:)), &target);
    task_toggle.setTag(TASK_TOGGLE_TAG);
    task_toggle.setHidden(true);
    menu.addItem(&task_toggle);
    let task_stop = menu_item(mtm, ns_string!("Stop Task"), Some(sel!(stopTask:)), &target);
    task_stop.setTag(TASK_STOP_TAG);
    task_stop.setHidden(true);
    menu.addItem(&task_stop);
    let cursor = menu_item(mtm, ns_string!("Show Cursor"), Some(sel!(toggleCursor:)), &target);
    cursor.setState(tick(target.ivars().is_cursor_shown.get()));
    menu.addItem(&cursor);
    let reply = menu_item(mtm, ns_string!("Speak Replies"), Some(sel!(toggleReplySpoken:)), &target);
    reply.setTag(REPLY_TAG);
    reply.setState(tick((target.ivars().is_reply_spoken)()));
    reply.setEnabled(target.ivars().can_speak);
    menu.addItem(&reply);
    let tutor = menu_item(mtm, ns_string!("Tutor"), None, &target);
    tutor.setTag(TUTOR_TAG);
    tutor.setEnabled(target.ivars().can_tutor);
    let modes = NSMenu::new(mtm);
    modes.setAutoenablesItems(false);
    for mode in TutorMode::ALL {
        let line = menu_item(mtm, &NSString::from_str(mode.title()), Some(sel!(chooseTutorMode:)), &target);
        line.setTag(tutor_tag(mode));
        modes.addItem(&line);
    }
    tick_tutor_mode(&modes, (target.ivars().tutor_mode)());
    tutor.setSubmenu(Some(&modes));
    menu.addItem(&tutor);
    let language = menu_item(mtm, ns_string!("Language"), None, &target);
    language.setTag(LANGUAGE_TAG);
    let languages = NSMenu::new(mtm);
    languages.setAutoenablesItems(false);
    for lang in Language::ALL {
        let line = menu_item(mtm, &NSString::from_str(lang.title()), Some(sel!(chooseLanguage:)), &target);
        line.setTag(language_tag(lang));
        languages.addItem(&line);
    }
    tick_language(&languages, (target.ivars().language)());
    language.setSubmenu(Some(&languages));
    menu.addItem(&language);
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
    let info: &AnyObject = &item;
    // SAFETY: the target implements `refreshIcon:`, which expects the menu-bar item as the
    // timer's user info, as given here. The timer runs on the main run loop, where both live,
    // and it is invalidated when the `StatusItem` is dropped.
    let icon_timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            ICON_REFRESH_SECONDS,
            &target,
            sel!(refreshIcon:),
            Some(info),
            true,
        )
    };
    StatusItem { item, _target: target, icon_timer }
}

/// Ticks `mode`'s line in the "Tutor" submenu and unticks the others.
fn tick_tutor_mode(submenu: &NSMenu, mode: TutorMode) {
    for each in TutorMode::ALL {
        if let Some(line) = submenu.itemWithTag(tutor_tag(each)) {
            line.setState(tick(each == mode));
        }
    }
}

/// Ticks `language`'s line in the "Language" submenu and unticks the others.
fn tick_language(submenu: &NSMenu, language: Language) {
    for each in Language::ALL {
        if let Some(line) = submenu.itemWithTag(language_tag(each)) {
            line.setState(tick(each == language));
        }
    }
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
    use super::{
        Language, TaskShown, TutorMode, cost_title, icon_title, language_for_tag, language_tag, pause_title,
        task_toggle_title, tutor_mode_for_tag, tutor_tag, update_title,
    };

    #[test]
    fn the_pause_line_says_what_it_will_do() {
        assert_eq!(pause_title(false), "Pause Listening (Esc Esc)");
        assert_eq!(pause_title(true), "Resume Listening (Esc Esc)");
    }

    #[test]
    fn the_icon_shows_a_pause() {
        assert_eq!(icon_title(false), "◉ OSD");
        assert_eq!(icon_title(true), "◌ OSD");
    }

    #[test]
    fn each_tutor_mode_has_its_own_tag_and_reads_back() {
        let tags: Vec<isize> = TutorMode::ALL.into_iter().map(tutor_tag).collect();
        assert_eq!(tags, [10, 11, 12]);
        for mode in TutorMode::ALL {
            assert_eq!(tutor_mode_for_tag(tutor_tag(mode)), Some(mode));
            assert_eq!(TutorMode::from_word(mode.title()), Some(mode));
        }
        // The other lines' tags are never taken for a mode.
        for tag in [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 13, -1, -10, 100, isize::MIN, isize::MAX] {
            assert_eq!(tutor_mode_for_tag(tag), None, "{tag}");
        }
    }

    #[test]
    fn each_language_has_its_own_tag_and_reads_back() {
        for language in Language::ALL {
            let tag = language_tag(language);
            assert_eq!(language_for_tag(tag), Some(language));
            assert_eq!(tutor_mode_for_tag(tag), None);
        }
        for tag in [0, 1, 9, 10, 11, 12, 29, 99, -1] {
            assert_eq!(language_for_tag(tag), None, "{tag}");
        }
    }

    #[test]
    fn the_cost_line_shows_the_summary_and_when_the_prices_are_from() {
        assert_eq!(cost_title("$0.042"), "Estimated API cost since start: $0.042 (prices of 2026-12)");
    }

    #[test]
    fn the_task_line_says_what_it_will_do() {
        assert_eq!(task_toggle_title(TaskShown::None), None);
        assert_eq!(task_toggle_title(TaskShown::Running), Some("Pause Task"));
        assert_eq!(task_toggle_title(TaskShown::Paused), Some("Resume Task"));
    }

    #[test]
    fn the_update_line_names_the_version() {
        assert_eq!(update_title("0.2.0"), "Version 0.2.0 is available…");
    }
}
