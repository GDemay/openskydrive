//! The confirm chip: a small panel at the top of the screen that asks the person to approve a
//! risky step with a click. It takes clicks, unlike the overlay, and is kept out of screen
//! pictures so the model never sees it to click it.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSColor, NSFont, NSPanel, NSScreen, NSScreenSaverWindowLevel, NSTextField,
    NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString, ns_string};
use std::cell::{Cell, RefCell};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Clicks this soon after the chip appears are ignored: a click meant for what was there.
const IGNORE_CLICKS_FOR: Duration = Duration::from_millis(400);
/// The chip's size in points.
const WIDTH: f64 = 460.0;
const HEIGHT: f64 = 92.0;
/// Space between the top of the usable screen and the chip.
const TOP_GAP: f64 = 12.0;

/// What the buttons need: where to send the answer and when the chip appeared.
pub struct ChipState {
    answer: RefCell<Option<mpsc::Sender<bool>>>,
    shown_at: Cell<Option<Instant>>,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements, and this class adds no `Drop`
    // logic beyond dropping its Rust fields. It is created and used on the main thread only.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenSkyDriveConfirmTarget"]
    #[ivars = ChipState]
    struct ChipTarget;

    impl ChipTarget {
        #[unsafe(method(allow:))]
        fn allow(&self, _sender: Option<&AnyObject>) {
            self.answer(true);
        }

        #[unsafe(method(deny:))]
        fn deny(&self, _sender: Option<&AnyObject>) {
            self.answer(false);
        }
    }

    unsafe impl NSObjectProtocol for ChipTarget {}
);

impl ChipTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this =
            Self::alloc(mtm).set_ivars(ChipState { answer: RefCell::new(None), shown_at: Cell::new(None) });
        // SAFETY: the designated initialiser of the superclass, called once on a freshly
        // allocated object whose fields are set.
        unsafe { msg_send![super(this), init] }
    }

    /// Sends the person's answer once, unless the click came too soon after the chip appeared.
    fn answer(&self, is_allowed: bool) {
        let state = self.ivars();
        let is_too_soon = state.shown_at.get().is_none_or(|shown_at| shown_at.elapsed() < IGNORE_CLICKS_FOR);
        if is_too_soon {
            return;
        }
        if let Some(sender) = state.answer.borrow_mut().take() {
            let _ = sender.send(is_allowed);
        }
    }
}

/// The chip and its parts. Lives on the main thread.
pub struct ConfirmChip {
    panel: Retained<NSPanel>,
    label: Retained<NSTextField>,
    target: Retained<ChipTarget>,
}

impl ConfirmChip {
    /// Makes the chip, hidden. `None` when there is no screen.
    pub fn new(mtm: MainThreadMarker) -> Option<Self> {
        let screen = NSScreen::screens(mtm).firstObject()?;
        let usable = screen.visibleFrame();
        let origin = CGPoint::new(
            usable.origin.x + (usable.size.width - WIDTH) / 2.0,
            usable.origin.y + usable.size.height - HEIGHT - TOP_GAP,
        );
        let frame = CGRect::new(origin, CGSize::new(WIDTH, HEIGHT));
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: the panel is owned by `Retained`, so AppKit must not also release it on close.
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setFloatingPanel(true);
        panel.setBecomesKeyOnlyIfNeeded(true);
        panel.setHidesOnDeactivate(false);
        // Above the overlay, and never in a screen picture: the model must not see it.
        panel.setLevel(NSScreenSaverWindowLevel + 1);
        panel.setSharingType(NSWindowSharingType::None);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
        panel.setHasShadow(true);

        let target = ChipTarget::new(mtm);
        let view = panel.contentView()?;
        let label = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
        label.setFrame(CGRect::new(CGPoint::new(16.0, 44.0), CGSize::new(WIDTH - 32.0, 40.0)));
        label.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        view.addSubview(&label);
        // SAFETY: the target outlives the buttons: both are kept in this struct.
        let (allow, deny) = unsafe {
            (
                NSButton::buttonWithTitle_target_action(
                    ns_string!("Allow"),
                    Some(&target),
                    Some(sel!(allow:)),
                    mtm,
                ),
                NSButton::buttonWithTitle_target_action(
                    ns_string!("Don't"),
                    Some(&target),
                    Some(sel!(deny:)),
                    mtm,
                ),
            )
        };
        deny.setFrame(CGRect::new(CGPoint::new(WIDTH - 200.0, 10.0), CGSize::new(88.0, 28.0)));
        allow.setFrame(CGRect::new(CGPoint::new(WIDTH - 104.0, 10.0), CGSize::new(88.0, 28.0)));
        view.addSubview(&deny);
        view.addSubview(&allow);
        Some(Self { panel, label, target })
    }

    /// Shows `text` and sends the answer to `answer` when a button is clicked.
    pub fn show(&self, text: &str, answer: mpsc::Sender<bool>) {
        let state = self.target.ivars();
        state.answer.replace(Some(answer));
        state.shown_at.set(Some(Instant::now()));
        self.set_text(text);
        self.panel.orderFrontRegardless();
    }

    /// Changes the text, for the countdown.
    pub fn set_text(&self, text: &str) {
        self.label.setStringValue(&NSString::from_str(text));
    }

    /// Moves the chip to the top-center of `display_id` (or the primary screen if missing).
    pub fn move_to_display(&self, mtm: MainThreadMarker, display_id: u32) {
        let Some(screen) = crate::window::screen_for_display(mtm, Some(display_id)) else {
            return;
        };
        let usable = screen.visibleFrame();
        let origin = CGPoint::new(
            usable.origin.x + (usable.size.width - WIDTH) / 2.0,
            usable.origin.y + usable.size.height - HEIGHT - TOP_GAP,
        );
        self.panel.setFrame_display(CGRect::new(origin, CGSize::new(WIDTH, HEIGHT)), true);
    }

    /// Hides the chip; a click after this answers nothing.
    pub fn hide(&self) {
        let state = self.target.ivars();
        state.answer.replace(None);
        state.shown_at.set(None);
        self.panel.orderOut(None);
    }
}
