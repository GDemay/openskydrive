//! The board's window: a borderless, click-through window over the screen, kept out of
//! screen captures, holding a web view with the board page.
//!
//! The window never takes the keyboard: a borderless window cannot become key, it ignores
//! the mouse, and it is only ever ordered in without activating the app.

use crate::handle::{LessonStage, Outcome, Placement};
use crate::layout::{Rect, board_rect, lesson_layout, page_point};
use crate::page::{self, Context, PageEvent, Pin, Staging};
use crate::state::{self, BoardContents, Ledger};
use crate::tool::BoardCall;
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSEvent, NSImage, NSScreen,
    NSStatusWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSNumber, NSObject, NSObjectNSKeyValueCoding, NSObjectProtocol, NSString,
    NSURL, ns_string,
};
use objc2_web_kit::{
    WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKPDFConfiguration, WKScriptMessage,
    WKScriptMessageHandler, WKUserContentController, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// How far off the screens an offscreen board is put, in points.
const OFFSCREEN_X: f64 = -30_000.0;

/// What the handler needs: the one page the web view may show.
pub struct HandlerState {
    page_path: String,
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements, and this class adds no `Drop`
    // logic beyond dropping its Rust fields. It is created and used on the main thread only.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OpenSkyDriveBoardHandler"]
    #[ivars = HandlerState]
    struct BoardHandler;

    unsafe impl NSObjectProtocol for BoardHandler {}

    unsafe impl WKScriptMessageHandler for BoardHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // Only the board page itself answers; a frame inside it (none is ever made, but a
            // drawn block must never be able to) is not trusted to speak for it.
            // SAFETY: reading the frame of a message WebKit handed over, on the main thread.
            let is_main_frame = unsafe { message.frameInfo().isMainFrame() };
            if !is_main_frame {
                tracing::warn!("a message from a frame inside the board page was ignored");
                return;
            }
            // SAFETY: reading the body of a message WebKit handed over, on the main thread.
            let body = unsafe { message.body() };
            // The page always posts a string of JSON; anything else is ignored.
            match body.downcast_ref::<NSString>() {
                Some(text) => crate::handle::on_page_message(&text.to_string()),
                None => tracing::warn!("the board page posted something that is not text"),
            }
        }
    }

    unsafe impl WKNavigationDelegate for BoardHandler {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(
            &self,
            _web_view: &WKWebView,
            action: &WKNavigationAction,
            decision: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // Only the board page itself may ever load: no link, form or script can take the
            // web view anywhere else.
            // SAFETY: reading the request of an action WebKit handed over, on the main thread.
            let url = unsafe { action.request() }.URL();
            let is_page = url.is_some_and(|url| {
                url.isFileURL() && url.path().is_some_and(|path| path.to_string() == self.ivars().page_path)
            });
            decision.call((if is_page {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn content_process_ended(&self, _web_view: &WKWebView) {
            tracing::warn!("the board page's process ended; loading it again");
            crate::handle::on_page_lost();
        }
    }
);

impl BoardHandler {
    fn new(mtm: MainThreadMarker, page_path: String) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(HandlerState { page_path });
        // SAFETY: the designated initialiser of the superclass, called once on a freshly
        // allocated object whose fields are set.
        unsafe { msg_send![super(this), init] }
    }
}

/// A call sent to the page and waiting for its answer.
struct Pending {
    call: BoardCall,
    answer: mpsc::Sender<Outcome>,
}

/// The board window and its page. Lives on the main thread.
pub struct BoardWindow {
    window: Retained<NSWindow>,
    web_view: Retained<WKWebView>,
    _handler: Retained<BoardHandler>,
    page_url: Retained<NSURL>,
    folder_url: Retained<NSURL>,
    placement: Placement,
    /// Where the board sits in the page, unless a lesson places it.
    frame: Rect,
    /// The screen's size in points, for placing a lesson's board.
    screen_size: (f64, f64),
    is_ready: bool,
    /// Scripts sent before the page was ready, run in order once it is.
    queued: Vec<String>,
    /// What the board holds and the order of the calls sent to the page.
    ledger: Ledger,
    pending: HashMap<u64, Pending>,
}

impl BoardWindow {
    /// Creates the window over the primary display (or far off it) and starts loading the
    /// page in `folder`. Returns `None` when there is no screen.
    pub fn new(mtm: MainThreadMarker, folder: &Path, placement: Placement) -> Option<Self> {
        // The primary display, like the overlay: the one the assistant works on.
        let screen = NSScreen::screens(mtm).firstObject()?.frame();
        let frame = match placement {
            Placement::Screen => screen,
            Placement::Offscreen => CGRect::new(CGPoint::new(OFFSCREEN_X, 0.0), screen.size),
        };
        // SAFETY: called on the main thread with a valid frame; these are the designated
        // initializer's ordinary arguments.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the window is owned by `Retained`, so AppKit must not also release it on close.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        // The person keeps using what is underneath: clicks go straight through.
        window.setIgnoresMouseEvents(true);
        // Like the overlay, the board stays out of screen captures and so out of the model's
        // pictures, which must show the real screen.
        window.setSharingType(NSWindowSharingType::None);
        // Above ordinary windows and the menu bar, below the overlay, so the agent cursor
        // and the confirm chip stay on top of it.
        window.setLevel(NSStatusWindowLevel);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );

        let page = folder.join("index.html");
        let handler = BoardHandler::new(mtm, page.to_string_lossy().into_owned());
        // SAFETY: plain WebKit object set-up on the main thread with valid objects.
        let web_view = unsafe {
            let configuration = WKWebViewConfiguration::new(mtm);
            configuration.userContentController().addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*handler),
                &NSString::from_str(page::HANDLER_NAME),
            );
            // Nothing the page does is kept on disk: no cache, no storage.
            configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
            let bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
            let web_view =
                WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), bounds, &configuration);
            web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*handler)));
            web_view
        };
        let no = NSNumber::new_bool(false);
        let no_object: &AnyObject = &no;
        // SAFETY: `drawsBackground` is a boolean property of the web view, set through key-value
        // coding with an NSNumber; it is the way to let the window behind show through.
        unsafe { web_view.setValue_forKey(Some(no_object), ns_string!("drawsBackground")) };
        window.setContentView(Some(&web_view));

        let page_url = NSURL::fileURLWithPath(&NSString::from_str(&page.to_string_lossy()));
        let folder_url =
            NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&folder.to_string_lossy()), true);
        let board = Self {
            window,
            web_view,
            _handler: handler,
            page_url,
            folder_url,
            placement,
            frame: board_rect(screen.size.width, screen.size.height),
            screen_size: (screen.size.width, screen.size.height),
            is_ready: false,
            queued: Vec::new(),
            ledger: Ledger::default(),
            pending: HashMap::new(),
        };
        board.load();
        if placement == Placement::Offscreen {
            // WebKit stops animation frames in a window it judges hidden, and one off every
            // screen is; measuring the first painted stroke needs them running.
            keep_painting_when_hidden(&board.web_view);
            // Ordered in, though off every screen, so the page lays out and paints.
            board.window.orderFrontRegardless();
        }
        Some(board)
    }

    fn load(&self) {
        // SAFETY: both URLs are file URLs; read access is limited to the page's own folder.
        let _ =
            unsafe { self.web_view.loadFileURL_allowingReadAccessToURL(&self.page_url, &self.folder_url) };
    }

    /// Loads the page again after its process ended; what it showed is gone.
    pub fn reload(&mut self) {
        self.is_ready = false;
        self.ledger.forget();
        self.load();
    }

    /// True once the page has loaded and can take calls.
    pub fn is_ready(&self) -> bool {
        self.is_ready
    }

    /// Checks `call`, sends it to the page, and answers through `answer` once the page has.
    /// A `stage` places an `open` for a lesson and may pin a frame or show it thinking.
    pub fn call(&mut self, call: BoardCall, stage: Option<LessonStage>, answer: mpsc::Sender<Outcome>) {
        let sending = match self.ledger.send(&call) {
            Ok(sending) => sending,
            Err(text) => {
                let _ = answer.send(Outcome { text, reply: None });
                return;
            }
        };
        let staging = match stage {
            None => Staging::default(),
            Some(stage) => {
                let (width, height) = self.screen_size;
                let layout = lesson_layout(width, height, stage.video);
                Staging {
                    frame: Some(layout.board),
                    pin: stage.pin_jpeg.as_deref().and_then(|jpeg| Pin::from_jpeg(jpeg, layout.pin_height)),
                    is_thinking: stage.is_thinking,
                }
            }
        };
        let frame = staging.frame.unwrap_or(self.frame);
        let context = Context { frame, step: sending.step, is_last_try: sending.is_last_try };
        let id = sending.id;
        let script = page::script(&page::message_staged(id, &call, &context, &staging));
        if matches!(call, BoardCall::Open { .. }) {
            self.show();
        }
        self.pending.insert(id, Pending { call, answer });
        self.run(script);
    }

    /// Hides the board at once and empties it; calls still waiting are told so.
    pub fn hide(&mut self) {
        if self.placement == Placement::Screen {
            self.window.orderOut(None);
        }
        for (_, pending) in self.pending.drain() {
            let text = "The board was put away by a stop.".to_owned();
            let _ = pending.answer.send(Outcome { text, reply: None });
        }
        let id = self.ledger.reset();
        self.run(page::script(&page::reset_message(id)));
    }

    /// Takes in what the page posted.
    pub fn on_page_message(&mut self, text: &str) {
        match page::parse_event(text) {
            Ok(PageEvent::Ready) => {
                self.is_ready = true;
                for script in std::mem::take(&mut self.queued) {
                    self.evaluate(&script);
                }
            }
            Ok(PageEvent::Reply(reply)) => {
                // Answers to a reset, or to calls a stop already answered, have no one waiting.
                let Some(pending) = self.pending.remove(&reply.id) else { return };
                let received = self.ledger.receive(&pending.call, &reply);
                if received.should_hide && self.placement == Placement::Screen {
                    self.window.orderOut(None);
                }
                let text = state::describe(&pending.call, &reply);
                // The caller may have given up waiting; the board is still up to date.
                let _ = pending.answer.send(Outcome { text, reply: Some(*reply) });
            }
            Ok(PageEvent::Problem(detail)) => tracing::warn!(detail, "the board page reported a problem"),
            Err(error) => tracing::warn!(error, "unreadable message from the board page"),
        }
    }

    /// Asks the page what is under the mouse pointer and circles it, answering through
    /// `answer`. The window ignores the mouse, so the pointer's place comes from AppKit.
    pub fn point(&mut self, answer: mpsc::Sender<Outcome>) {
        let frame = self.window.frame();
        let window =
            Rect { x: frame.origin.x, y: frame.origin.y, width: frame.size.width, height: frame.size.height };
        let pointer = NSEvent::mouseLocation();
        match page_point((pointer.x, pointer.y), window) {
            Some((x, y)) => self.call(BoardCall::Hit { x, y }, None, answer),
            None => {
                let text = if self.ledger.state().is_open() {
                    "The pointer is not on the board: it is on another display.".to_owned()
                } else {
                    "The board is not open.".to_owned()
                };
                let _ = answer.send(Outcome { text, reply: None });
            }
        }
    }

    /// What the board and the boards set aside under it hold.
    pub fn contents(&self) -> BoardContents {
        self.ledger.contents()
    }

    /// Makes a PDF of the part of the page in `rect` (page pixels) and reports its bytes
    /// through `done`.
    pub fn create_pdf(&self, rect: Rect, done: mpsc::Sender<Result<Vec<u8>, String>>) {
        let handler = RcBlock::new(move |data: *mut NSData, _error: *mut NSError| {
            // SAFETY: WebKit passes valid data or null, which `as_ref` turns into `None`.
            let result = match unsafe { data.as_ref() } {
                Some(data) if data.length() > 0 => Ok(data.to_vec()),
                _ => Err("the web view made no PDF".to_owned()),
            };
            let _ = done.send(result);
        });
        let mtm = MainThreadMarker::from(&*self.window);
        // SAFETY: a new configuration object on the main thread; the rect is in page
        // coordinates, which may reach below the visible part of the page.
        let configuration = unsafe { WKPDFConfiguration::new(mtm) };
        let area = CGRect::new(CGPoint::new(rect.x, rect.y), CGSize::new(rect.width, rect.height));
        // SAFETY: setting a plain struct property on the object made above.
        unsafe { configuration.setRect(area) };
        // SAFETY: the configuration is valid and the block is kept alive by WebKit until it
        // has been called.
        unsafe { self.web_view.createPDFWithConfiguration_completionHandler(Some(&configuration), &handler) };
    }

    /// Renders the page as it is now to a PNG file and reports through `done`.
    pub fn snapshot_png(&self, path: PathBuf, done: mpsc::Sender<Result<(), String>>) {
        let handler = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
            // SAFETY: WebKit passes a valid image or null, which `as_ref` turns into `None`.
            let result = match unsafe { image.as_ref() } {
                Some(image) => write_png(image, &path),
                None => Err("the web view gave no snapshot".to_owned()),
            };
            let _ = done.send(result);
        });
        // SAFETY: no configuration means the whole view; the block is kept alive by WebKit
        // until it has been called.
        unsafe { self.web_view.takeSnapshotWithConfiguration_completionHandler(None, &handler) };
    }

    fn show(&self) {
        if self.placement == Placement::Screen {
            // Never `makeKeyAndOrderFront`: the person's app keeps the keyboard.
            self.window.orderFrontRegardless();
        }
    }

    fn run(&mut self, script: String) {
        if self.is_ready {
            self.evaluate(&script);
        } else {
            self.queued.push(script);
        }
    }

    fn evaluate(&self, script: &str) {
        // SAFETY: the script is one call to the page's own function with a JSON argument; no
        // completion handler is needed because the page answers through its message handler.
        unsafe { self.web_view.evaluateJavaScript_completionHandler(&NSString::from_str(script), None) };
    }
}

/// Turns off WebKit's check for a covered window, when this WebKit has it, so the page keeps
/// painting off the screen. Only for the offscreen board; the one on the screen is visible
/// whenever it is open.
fn keep_painting_when_hidden(web_view: &WKWebView) {
    let setter = objc2::sel!(_setWindowOcclusionDetectionEnabled:);
    // SAFETY: asking whether an object answers a selector is always valid.
    let can_set: bool = unsafe { msg_send![web_view, respondsToSelector: setter] };
    if !can_set {
        tracing::warn!("this WebKit cannot paint a hidden board; first strokes will not be timed");
        return;
    }
    // SAFETY: the web view answers this selector, which takes one BOOL and returns nothing.
    let () = unsafe { msg_send![web_view, _setWindowOcclusionDetectionEnabled: false] };
}

/// Encodes `image` as PNG at `path`.
fn write_png(image: &NSImage, path: &Path) -> Result<(), String> {
    let tiff = image.TIFFRepresentation().ok_or("the snapshot has no bitmap")?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff).ok_or("the snapshot could not be read")?;
    // SAFETY: PNG takes no properties, so an empty dictionary is valid.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or("could not encode the PNG")?;
    std::fs::write(path, png.to_vec()).map_err(|error| format!("could not write {}: {error}", path.display()))
}
