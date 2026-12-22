//! The transparent, click-through window that annotations and the agent cursor are drawn in.
//!
//! Each annotation is one Core Animation layer, so drawing is composited by the system and
//! strokes can animate on without any per-frame work here.

use crate::cursor::Mood;
use crate::cursor_layer::CursorLayer;
use crate::scene::{Scene, SceneChange, ShapeKey};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSScreen, NSScreenSaverWindowLevel,
    NSWindow, NSWindowCollectionBehavior, NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGMutablePath,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, ns_string};
use objc2_quartz_core::{
    CABasicAnimation, CALayer, CAMediaTiming, CAShapeLayer, CATextLayer, CATransaction, kCALineCapRound,
    kCALineJoinRound,
};
use osd_command::{Color, Command, Point, Shape, ShapeKind};
use std::collections::HashMap;
use std::path::Path;

/// How long a stroke takes to draw itself on.
const STROKE_ANIMATION_SECONDS: f64 = 0.22;
/// Padding around label text, in points.
const LABEL_PADDING: CGFloat = 5.0;
/// The task pill's text size, in points.
const HUD_FONT_SIZE: CGFloat = 13.0;
/// The task pill's padding, in points.
const HUD_PADDING: CGFloat = 7.0;
/// How far below the top of the screen the task pill sits, in points: under the menu bar.
const HUD_TOP: CGFloat = 34.0;

/// The overlay window and everything drawn in it. Lives on the main thread.
pub struct OverlayWindow {
    window: Retained<NSWindow>,
    root: Retained<CALayer>,
    cursor: CursorLayer,
    layers: HashMap<ShapeKey, Retained<CALayer>>,
    scene: Scene,
    /// The task pill, when a task is open. Kept apart from the drawings, so `clear` leaves it.
    hud: Option<(Retained<CALayer>, Retained<CATextLayer>)>,
    /// Screen points covered by one picture pixel.
    points_per_pixel: f64,
    /// Height of the overlay in points, used to flip the y axis.
    height: f64,
    backing_scale: CGFloat,
}

impl OverlayWindow {
    /// Creates the overlay over `display_id` (or the primary display when `None`) and shows it.
    ///
    /// Returns `None` when there is no screen to draw on.
    pub fn new_for_display(
        mtm: MainThreadMarker,
        display_id: Option<u32>,
        points_per_pixel: f64,
    ) -> Option<Self> {
        // The first screen is the primary display, the same one input coordinates are mapped
        // to. `mainScreen` would follow keyboard focus to another display.
        let screen = screen_for_display(mtm, display_id)?;
        let frame = screen.frame();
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
        // Clicks must pass straight through to whatever is underneath.
        window.setIgnoresMouseEvents(true);
        // Keep the overlay out of screen captures: the model should see the real screen, not
        // its own drawings on top of it.
        window.setSharingType(NSWindowSharingType::None);
        window.setLevel(NSScreenSaverWindowLevel);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );

        let view = window.contentView()?;
        view.setWantsLayer(true);
        let root = CALayer::new();
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        root.setFrame(bounds);
        view.layer()?.addSublayer(&root);

        let cursor = CursorLayer::new();
        root.addSublayer(cursor.trail());
        root.addSublayer(cursor.layer());

        window.orderFrontRegardless();
        Some(Self {
            backing_scale: window.backingScaleFactor(),
            window,
            root,
            cursor,
            layers: HashMap::new(),
            scene: Scene::default(),
            hud: None,
            points_per_pixel,
            height: frame.size.height,
        })
    }

    /// Updates the picture scale, for example after the capture size changes.
    pub fn set_points_per_pixel(&mut self, points_per_pixel: f64) {
        self.points_per_pixel = points_per_pixel;
    }

    /// Moves and resizes the overlay to cover `display_id` with `points_per_pixel`, clearing
    /// stale drawings whose coordinates belonged to the previous display.
    pub fn set_display(&mut self, mtm: MainThreadMarker, display_id: u32, points_per_pixel: f64) {
        let Some(screen) = screen_for_display(mtm, Some(display_id)) else {
            return;
        };
        let frame = screen.frame();
        self.window.setFrame_display(frame, true);
        self.points_per_pixel = points_per_pixel;
        self.height = frame.size.height;
        self.backing_scale = self.window.backingScaleFactor();
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), frame.size);
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.root.setFrame(bounds);
        // Drawings from the previous display no longer match the new coordinates.
        self.apply(&Command::Clear { id: None });
        CATransaction::commit();
    }

    /// Lets screen recordings and screen sharing see the drawings, or hides them again.
    /// Hidden is the default, so other apps never capture the overlay by accident.
    pub fn set_visible_in_recordings(&mut self, is_visible: bool) {
        let sharing = if is_visible { NSWindowSharingType::ReadOnly } else { NSWindowSharingType::None };
        self.window.setSharingType(sharing);
    }

    /// The window number, used to keep the overlay out of screen captures.
    pub fn window_number(&self) -> isize {
        self.window.windowNumber()
    }

    /// Applies a drawing command. Commands that are not annotations are ignored.
    pub fn apply(&mut self, command: &Command) {
        for change in self.scene.apply(command) {
            match change {
                SceneChange::Upsert { key, shape } => {
                    let layer = self.layer_for(&shape);
                    if let Some(previous) = self.layers.insert(key, layer.clone()) {
                        previous.removeFromSuperlayer();
                    }
                    // The cursor stays on top through its depth, not by being re-added: taking
                    // a layer out of the tree would end its running animations.
                    self.root.addSublayer(&layer);
                }
                SceneChange::Remove(key) => {
                    if let Some(layer) = self.layers.remove(&key) {
                        layer.removeFromSuperlayer();
                    }
                }
                SceneChange::RemoveAll => {
                    for (_, layer) in self.layers.drain() {
                        layer.removeFromSuperlayer();
                    }
                }
            }
        }
    }

    /// Glides the agent cursor to a picture position, showing it if it was not yet placed.
    pub fn set_cursor(&mut self, point: Point) {
        self.cursor.move_to(self.to_overlay(point));
    }

    /// Takes the agent cursor off the screen until it is next given a position.
    pub fn hide_cursor(&mut self) {
        self.cursor.hide();
    }

    /// Shows a click where the agent cursor is.
    pub fn click_cursor(&mut self) {
        self.cursor.click();
    }

    /// Shows on the agent cursor what the assistant is doing.
    pub fn set_cursor_mood(&mut self, mood: Mood) {
        self.cursor.set_mood(mood);
    }

    /// Shows how loud the voice is on the agent cursor, from 0 to 1.
    pub fn set_cursor_level(&mut self, level: f64) {
        self.cursor.set_level(level);
    }

    /// Shows `line` in a pill at the top of the screen, or takes the pill away with `None`.
    /// The pill is made once and its text changed in place without animation, so the clock
    /// ticking does not make it blink.
    pub fn set_hud(&mut self, line: Option<&str>) {
        let Some(line) = line else {
            if let Some((pill, _)) = self.hud.take() {
                pill.removeFromSuperlayer();
            }
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let (pill, text_layer) = self.hud.get_or_insert_with(|| {
            let text_layer = CATextLayer::new();
            text_layer.setFontSize(HUD_FONT_SIZE);
            text_layer.setForegroundColor(Some(&cg_color(Color { r: 255, g: 255, b: 255, a: 240 })));
            text_layer.setContentsScale(self.backing_scale);
            let pill = CALayer::new();
            pill.setBackgroundColor(Some(&cg_color(Color { r: 20, g: 20, b: 28, a: 200 })));
            pill.addSublayer(&text_layer);
            self.root.addSublayer(&pill);
            (pill, text_layer)
        });
        let string = NSString::from_str(line);
        let string_object: &AnyObject = &string;
        // SAFETY: `setString` accepts an NSString or NSAttributedString; this is an NSString.
        unsafe { text_layer.setString(Some(string_object)) };
        let text_size = text_layer.preferredFrameSize();
        let size = CGSize::new(text_size.width + HUD_PADDING * 2.0, text_size.height + HUD_PADDING * 2.0);
        pill.setCornerRadius(size.height / 2.0);
        let width = self.root.bounds().size.width;
        pill.setFrame(CGRect::new(
            CGPoint::new(((width - size.width) / 2.0).max(0.0), self.height - HUD_TOP - size.height),
            size,
        ));
        text_layer.setFrame(CGRect::new(CGPoint::new(HUD_PADDING, HUD_PADDING), text_size));
        CATransaction::commit();
    }

    /// Shows how much of a task is done around the agent cursor; `None` takes it away.
    pub fn set_cursor_progress(&mut self, done: Option<f64>) {
        self.cursor.set_progress(done);
    }

    /// Turns the agent cursor on or off. Drawings are not affected.
    pub fn set_cursor_enabled(&mut self, is_enabled: bool) {
        self.cursor.set_enabled(is_enabled);
    }

    /// Renders the overlay's current contents to a PNG file, on a dark background.
    ///
    /// This draws the layers directly, so it works without Screen Recording permission. It is
    /// meant for checking what the overlay shows. With `is_in_motion` the picture is of this
    /// very instant, animations part-way through; without it, of everything as it ends up.
    /// With `region`, only a box of that many overlay points centred on that picture
    /// position is drawn: small boxes render fast enough to be the frames of a recording.
    ///
    /// # Errors
    /// Returns a description of the step that failed.
    pub fn snapshot_region_png(
        &self,
        path: &Path,
        is_in_motion: bool,
        region: Option<(Point, CGSize)>,
    ) -> Result<(), String> {
        let bounds = match region {
            Some((centre, size)) => {
                let centre = self.to_overlay(centre);
                CGRect::new(CGPoint::new(centre.x - size.width / 2.0, centre.y - size.height / 2.0), size)
            }
            None => self.root.bounds(),
        };
        let scale = self.backing_scale;
        let width = (bounds.size.width * scale).round() as usize;
        let height = (bounds.size.height * scale).round() as usize;
        let color_space = CGColorSpace::new_device_rgb().ok_or("could not create a colour space")?;
        // SAFETY: a null data pointer asks CoreGraphics to allocate the buffer itself; the sizes
        // and pixel format describe an ordinary 8-bit RGBA bitmap.
        let context = unsafe {
            CGBitmapContextCreate(
                std::ptr::null_mut(),
                width,
                height,
                8,
                0,
                Some(&color_space),
                CGImageAlphaInfo::PremultipliedLast.0,
            )
        }
        .ok_or("could not create a bitmap")?;
        CGContext::scale_ctm(Some(&context), scale, scale);
        CGContext::translate_ctm(Some(&context), -bounds.origin.x, -bounds.origin.y);
        CGContext::set_rgb_fill_color(Some(&context), 0.16, 0.17, 0.2, 1.0);
        CGContext::fill_rect(Some(&context), bounds);
        // The presentation copy holds what is on screen at this instant, with every running
        // animation part-way through; the layers themselves hold where things end up.
        // SAFETY: called on the main thread, where the layer tree is used; the copy is only
        // read, and dropped before this function returns.
        let shown = if is_in_motion { unsafe { self.root.presentationLayer() } } else { None };
        match shown {
            Some(shown) => shown.renderInContext(&context),
            None => self.root.renderInContext(&context),
        }
        let image = CGBitmapContextCreateImage(Some(&context)).ok_or("could not read the bitmap")?;
        let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
        // SAFETY: PNG takes no properties, so an empty dictionary is valid.
        let data = unsafe {
            bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        }
        .ok_or("could not encode the PNG")?;
        std::fs::write(path, data.to_vec())
            .map_err(|error| format!("could not write {}: {error}", path.display()))
    }

    /// Converts picture pixels (origin top-left) to overlay points (origin bottom-left).
    fn to_overlay(&self, point: Point) -> CGPoint {
        CGPoint::new(point.x * self.points_per_pixel, self.height - point.y * self.points_per_pixel)
    }

    fn layer_for(&self, shape: &Shape) -> Retained<CALayer> {
        match &shape.kind {
            ShapeKind::Label { origin, text, size } => self.label_layer(*origin, text, *size, shape),
            kind => self.shape_layer(kind, shape),
        }
    }

    fn shape_layer(&self, kind: &ShapeKind, shape: &Shape) -> Retained<CALayer> {
        let path = CGMutablePath::new();
        self.add_to_path(&path, kind);
        let layer = CAShapeLayer::new();
        layer.setFrame(self.root.bounds());
        layer.setPath(Some(&path));
        layer.setFillColor(shape.style.fill.map(cg_color).as_deref());
        layer.setStrokeColor(shape.style.stroke.map(cg_color).as_deref());
        layer.setLineWidth((shape.style.width * self.points_per_pixel).max(1.0));
        // SAFETY: both are constant strings exported by QuartzCore.
        unsafe {
            layer.setLineCap(kCALineCapRound);
            layer.setLineJoin(kCALineJoinRound);
        }
        if shape.style.stroke.is_some() {
            animate_stroke(&layer);
        }
        Retained::into_super(layer)
    }

    fn add_to_path(&self, path: &CGMutablePath, kind: &ShapeKind) {
        let scale = self.points_per_pixel;
        let transform = std::ptr::null();
        // SAFETY: `path` is a valid mutable path, the transform pointer is allowed to be null,
        // and every number passed is finite because the parser rejects non-finite input.
        unsafe {
            match kind {
                ShapeKind::Rect { top_left, bottom_right } => {
                    let corner = self.to_overlay(Point::new(top_left.x, bottom_right.y));
                    let size = CGSize::new(
                        (bottom_right.x - top_left.x) * scale,
                        (bottom_right.y - top_left.y) * scale,
                    );
                    CGMutablePath::add_rect(Some(path), transform, CGRect::new(corner, size));
                }
                ShapeKind::Circle { center, radius } => {
                    let center = self.to_overlay(*center);
                    let radius = radius * scale;
                    let rect = CGRect::new(
                        CGPoint::new(center.x - radius, center.y - radius),
                        CGSize::new(radius * 2.0, radius * 2.0),
                    );
                    CGMutablePath::add_ellipse_in_rect(Some(path), transform, rect);
                }
                ShapeKind::Line { from, to } => self.add_polyline(path, &[*from, *to]),
                ShapeKind::Polyline { points } => self.add_polyline(path, points),
                ShapeKind::Arc { center, radius, start_degrees, end_degrees } => {
                    let center = self.to_overlay(*center);
                    // Picture angles grow clockwise on screen; with the y axis pointing up that
                    // is a negative angle drawn clockwise.
                    CGMutablePath::add_arc(
                        Some(path),
                        transform,
                        center.x,
                        center.y,
                        radius * scale,
                        -start_degrees.to_radians(),
                        -end_degrees.to_radians(),
                        true,
                    );
                }
                ShapeKind::Label { .. } => {}
            }
        }
    }

    fn add_polyline(&self, path: &CGMutablePath, points: &[Point]) {
        let transform = std::ptr::null();
        for (index, point) in points.iter().enumerate() {
            let position = self.to_overlay(*point);
            // SAFETY: `path` is valid, a null transform is allowed, and coordinates are finite.
            unsafe {
                if index == 0 {
                    CGMutablePath::move_to_point(Some(path), transform, position.x, position.y);
                } else {
                    CGMutablePath::add_line_to_point(Some(path), transform, position.x, position.y);
                }
            }
        }
    }

    fn label_layer(&self, origin: Point, text: &str, size: f64, shape: &Shape) -> Retained<CALayer> {
        let text_layer = CATextLayer::new();
        let string = NSString::from_str(text);
        let string_object: &AnyObject = &string;
        // SAFETY: `setString` accepts an NSString or NSAttributedString; this is an NSString.
        unsafe { text_layer.setString(Some(string_object)) };
        text_layer.setFontSize((size * self.points_per_pixel).max(9.0));
        text_layer.setForegroundColor(Some(&cg_color(shape.style.stroke.unwrap_or(Color::DEFAULT))));
        // Without this the text is rendered at 1x and looks blurry on Retina displays.
        text_layer.setContentsScale(self.backing_scale);
        let text_size = text_layer.preferredFrameSize();

        let container = CALayer::new();
        let background = shape.style.fill.unwrap_or(Color { r: 0, g: 0, b: 0, a: 150 });
        container.setBackgroundColor(Some(&cg_color(background)));
        container.setCornerRadius(LABEL_PADDING);
        let top_left = self.to_overlay(origin);
        let container_size =
            CGSize::new(text_size.width + LABEL_PADDING * 2.0, text_size.height + LABEL_PADDING * 2.0);
        // The label's origin is its top-left corner; layers are positioned from the bottom-left.
        container.setFrame(CGRect::new(
            CGPoint::new(top_left.x, top_left.y - container_size.height),
            container_size,
        ));
        text_layer.setFrame(CGRect::new(CGPoint::new(LABEL_PADDING, LABEL_PADDING), text_size));
        container.addSublayer(&text_layer);
        container
    }
}

fn cg_color(color: Color) -> CFRetained<CGColor> {
    let channel = |value: u8| CGFloat::from(value) / 255.0;
    CGColor::new_srgb(channel(color.r), channel(color.g), channel(color.b), channel(color.a))
}

/// Finds the `NSScreen` matching `display_id`, or the primary screen when `None` or missing.
pub(crate) fn screen_for_display(
    mtm: MainThreadMarker,
    display_id: Option<u32>,
) -> Option<Retained<NSScreen>> {
    let screens = NSScreen::screens(mtm);
    if let Some(wanted) = display_id {
        let key = ns_string!("NSScreenNumber");
        if let Some(found) = screens.iter().find(|screen| {
            screen
                .deviceDescription()
                .objectForKey(key)
                .and_then(|value| value.downcast::<NSNumber>().ok())
                .is_some_and(|number| number.unsignedIntValue() == wanted)
        }) {
            return Some(found);
        }
    }
    screens.firstObject()
}

/// Makes a stroke draw itself from start to end.
fn animate_stroke(layer: &CAShapeLayer) {
    let animation = CABasicAnimation::animationWithKeyPath(Some(ns_string!("strokeEnd")));
    let from = NSNumber::new_f64(0.0);
    let to = NSNumber::new_f64(1.0);
    let from_object: &AnyObject = &from;
    let to_object: &AnyObject = &to;
    // SAFETY: `strokeEnd` is a numeric property, and both values are NSNumbers.
    unsafe {
        animation.setFromValue(Some(from_object));
        animation.setToValue(Some(to_object));
    }
    animation.setDuration(STROKE_ANIMATION_SECONDS);
    layer.addAnimation_forKey(&animation, Some(ns_string!("draw-on")));
}
