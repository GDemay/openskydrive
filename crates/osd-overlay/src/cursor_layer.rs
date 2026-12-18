//! The agent cursor drawn with Core Animation: the wing mark and the signs of each mood.
//!
//! Every animation is handed to the system once and then runs in the compositor, so nothing
//! here works per frame.

use crate::cursor::{self, Mood, WING_ASPECT};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{NSNumber, NSString, ns_string};
use objc2_quartz_core::{
    CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CAMediaTimingFunctionName, CAShapeLayer,
    CATransaction, kCALineCapRound, kCAMediaTimingFunctionEaseIn, kCAMediaTimingFunctionEaseInEaseOut,
    kCAMediaTimingFunctionEaseOut, kCAMediaTimingFunctionLinear,
};
use std::f64::consts::{PI, TAU};

/// Width of the wing, in points.
const WING_WIDTH: CGFloat = 34.0;
/// Radii of the signs around the wing, in points.
const HALO_RADIUS: CGFloat = 27.0;
const ORBIT_RADIUS: CGFloat = 25.0;
const WAVE_RADII: [CGFloat; 3] = [21.0, 28.0, 35.0];
const RIPPLE_RADIUS: CGFloat = 18.0;
/// Depth of the cursor among the overlay's layers; drawings stay at zero, below it.
const CURSOR_DEPTH: CGFloat = 1000.0;
/// Seconds one voice wave takes to swell and fade.
const WAVE_SECONDS: f64 = 0.34;
/// The animation key every mood's looping animations are stored under.
const MOOD_KEY: &str = "mood";

/// The cursor's layers. Lives on the main thread with the overlay window.
pub struct CursorLayer {
    /// Positioned by its top right corner, the tip of the wing.
    container: Retained<CALayer>,
    wing: Retained<CALayer>,
    halo: Retained<CAShapeLayer>,
    orbit: Retained<CALayer>,
    radar: Retained<CAShapeLayer>,
    waves: [Retained<CAShapeLayer>; 3],
    ripple: Retained<CAShapeLayer>,
    /// The line a flight leaves behind. It belongs to the overlay's root layer.
    trail: Retained<CAShapeLayer>,
    mood: Mood,
    /// Where the tip is, in overlay points; `None` until the cursor has been placed.
    position: Option<CGPoint>,
    is_enabled: bool,
}

impl CursorLayer {
    /// Builds the cursor, hidden until it is given a place.
    pub fn new() -> Self {
        let size = CGSize::new(WING_WIDTH, WING_WIDTH * WING_ASPECT);
        let bounds = CGRect::new(CGPoint::new(0.0, 0.0), size);
        let tip = CGPoint::new(size.width, size.height);
        let (centre_x, centre_y) = cursor::wing_centre();
        let centre = CGPoint::new(centre_x * WING_WIDTH, centre_y * WING_WIDTH);

        let container = CALayer::new();
        container.setBounds(bounds);
        container.setAnchorPoint(CGPoint::new(1.0, 1.0));
        container.setHidden(true);
        // Above every drawing, whenever it is added.
        container.setZPosition(CURSOR_DEPTH);

        let halo = ring(HALO_RADIUS, centre, 2.0, WHITE);
        let radar = ring(ORBIT_RADIUS, centre, 2.5, WHITE);
        radar.setStrokeEnd(0.3);
        let orbit = CALayer::new();
        orbit.setBounds(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(ORBIT_RADIUS * 2.0, ORBIT_RADIUS * 2.0),
        ));
        orbit.setPosition(centre);
        orbit.addSublayer(&dot(CGPoint::new(ORBIT_RADIUS * 2.0, ORBIT_RADIUS), 3.0, 1.0));
        orbit.addSublayer(&dot(CGPoint::new(0.0, ORBIT_RADIUS), 2.0, 0.6));
        let waves = WAVE_RADII.map(|radius| wave(radius, centre, bounds));
        let ripple = ring(RIPPLE_RADIUS, tip, 2.5, WHITE);
        ripple.setOpacity(0.0);

        let wing = CALayer::new();
        wing.setBounds(bounds);
        // Turning and tapping happen around the tip, so the hot spot never moves.
        wing.setAnchorPoint(CGPoint::new(1.0, 1.0));
        wing.setPosition(tip);
        let (long, short) = cursor::wing_facets();
        wing.addSublayer(&facet(&long, bounds, LONG_FACET));
        wing.addSublayer(&facet(&short, bounds, SHORT_FACET));
        // A soft dark edge keeps the wing readable on white pages and bright pictures.
        wing.setShadowColor(Some(&color(BLACK, 1.0)));
        wing.setShadowOpacity(0.45);
        wing.setShadowRadius(2.5);
        wing.setShadowOffset(CGSize::new(0.0, -1.0));

        for sign in [&halo, &radar] {
            sign.setHidden(true);
            container.addSublayer(sign);
        }
        orbit.setHidden(true);
        container.addSublayer(&orbit);
        for wave in &waves {
            wave.setHidden(true);
            container.addSublayer(wave);
        }
        container.addSublayer(&ripple);
        container.addSublayer(&wing);

        let trail = CAShapeLayer::new();
        trail.setFillColor(None);
        trail.setStrokeColor(Some(&color(SHORT_FACET, 1.0)));
        trail.setLineWidth(3.0);
        // SAFETY: a constant string exported by QuartzCore.
        unsafe { trail.setLineCap(kCALineCapRound) };
        trail.setOpacity(0.0);
        trail.setZPosition(CURSOR_DEPTH - 1.0);

        Self {
            container,
            wing,
            halo,
            orbit,
            radar,
            waves,
            ripple,
            trail,
            mood: Mood::Idle,
            position: None,
            is_enabled: true,
        }
    }

    /// The cursor itself, to be kept above every drawing.
    pub fn layer(&self) -> &CALayer {
        &self.container
    }

    /// The trail of the last flight, to be kept below the cursor.
    pub fn trail(&self) -> &CALayer {
        &self.trail
    }

    /// Glides the tip to `target`, in overlay points. A long move is a flight: the wing turns
    /// to lead with its tip and leaves a fading trail.
    pub fn move_to(&mut self, target: CGPoint) {
        let Some(from) = self.position.replace(target) else {
            self.place(target);
            return;
        };
        if !self.is_enabled {
            return self.place(target);
        }
        let (dx, dy) = (target.x - from.x, target.y - from.y);
        let seconds = cursor::glide_seconds(dx.hypot(dy));
        CATransaction::begin();
        CATransaction::setAnimationDuration(seconds);
        CATransaction::setAnimationTimingFunction(Some(&timing(Ease::InOut)));
        self.container.setPosition(target);
        CATransaction::commit();
        if let Some(turn) = cursor::flight_turn(dx, dy) {
            // Most of the turn back happens at the end, as the wing arrives.
            animate(&self.wing, "transform.rotation.z", turn, 0.0, seconds * 1.4, Ease::In, Repeat::Once);
            self.leave_trail(from, target, seconds);
        }
    }

    /// Shows a click at the tip: a ring spreads out and the wing dips.
    pub fn click(&self) {
        if !self.is_enabled || self.position.is_none() {
            return;
        }
        animate(&self.ripple, "transform.scale", 0.2, 1.7, 0.42, Ease::Out, Repeat::Once);
        animate(&self.ripple, "opacity", 0.95, 0.0, 0.42, Ease::Out, Repeat::Once);
        animate(&self.wing, "transform.scale", 1.0, 0.78, 0.09, Ease::InOut, Repeat::BackOnce);
    }

    /// Shows what the assistant is doing.
    pub fn set_mood(&mut self, mood: Mood) {
        if mood == self.mood {
            return;
        }
        self.mood = mood;
        self.show_mood();
    }

    /// Shows or hides the cursor. While hidden it still follows the moves, so it comes back
    /// in the right place.
    pub fn set_enabled(&mut self, is_enabled: bool) {
        self.is_enabled = is_enabled;
        without_actions(|| self.container.setHidden(!is_enabled || self.position.is_none()));
        self.show_mood();
    }

    /// Takes the cursor off the screen until it is next given a place.
    pub fn hide(&mut self) {
        self.position = None;
        without_actions(|| self.container.setHidden(true));
    }

    fn place(&mut self, target: CGPoint) {
        without_actions(|| {
            self.container.setPosition(target);
            self.container.setHidden(!self.is_enabled);
        });
        self.show_mood();
    }

    fn leave_trail(&self, from: CGPoint, to: CGPoint, seconds: f64) {
        let path = CGMutablePath::new();
        // SAFETY: `path` is valid, a null transform is allowed, and the points are finite
        // because they come from finite picture coordinates.
        unsafe {
            CGMutablePath::move_to_point(Some(&path), std::ptr::null(), from.x, from.y);
            CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), to.x, to.y);
        }
        without_actions(|| self.trail.setPath(Some(&path)));
        let fade = seconds * 1.8 + 0.15;
        // The tail catches up with the wing while the whole line fades.
        animate(&self.trail, "strokeStart", 0.0, 1.0, fade, Ease::In, Repeat::Once);
        animate(&self.trail, "opacity", 0.8, 0.0, fade, Ease::In, Repeat::Once);
    }

    /// Replaces the signs and looping animations of the previous mood with this one's.
    fn show_mood(&self) {
        let key = NSString::from_str(MOOD_KEY);
        let scale_key = NSString::from_str(&format!("{MOOD_KEY}-scale"));
        for layer in self.signs().into_iter().chain([&*self.wing]) {
            layer.removeAnimationForKey(&key);
            layer.removeAnimationForKey(&scale_key);
        }
        let shown = if self.is_enabled { self.mood } else { Mood::Acting };
        without_actions(|| {
            self.halo.setHidden(shown != Mood::Listening);
            self.orbit.setHidden(shown != Mood::Thinking);
            self.radar.setHidden(shown != Mood::Looking);
            for wave in &self.waves {
                wave.setHidden(shown != Mood::Speaking);
            }
        });
        match shown {
            Mood::Idle => {
                looping(&self.wing, "transform.translation.y", 0.0, 2.5, 1.6, Ease::InOut, true, 0.0);
            }
            Mood::Listening => {
                // The ring closes in on the wing, like sound being taken in.
                looping(&self.halo, "transform.scale", 1.5, 0.92, 1.0, Ease::Out, false, 0.0);
                looping_as(&self.halo, &scale_key, "opacity", 0.0, 0.95, 1.0, Ease::Out, false, 0.0);
                looping(&self.wing, "transform.scale", 1.0, 0.93, 1.0, Ease::InOut, true, 0.0);
            }
            Mood::Thinking => {
                looping(&self.orbit, "transform.rotation.z", 0.0, -TAU, 1.3, Ease::Linear, false, 0.0);
            }
            Mood::Looking => {
                looping(&self.radar, "transform.rotation.z", 0.0, -TAU, 0.8, Ease::Linear, false, 0.0);
                looping(&self.wing, "transform.rotation.z", -0.12, 0.12, 0.8, Ease::InOut, true, 0.0);
            }
            Mood::Speaking => {
                // Each wave starts a little after the one inside it, so they travel outwards.
                for (index, wave) in self.waves.iter().enumerate() {
                    let behind = WAVE_SECONDS * 2.0 * (1.0 - index as f64 / 3.0);
                    looping(wave, "opacity", 0.12, 1.0, WAVE_SECONDS, Ease::InOut, true, behind);
                }
                looping(&self.wing, "transform.scale", 1.0, 1.08, WAVE_SECONDS, Ease::InOut, true, 0.0);
            }
            Mood::Acting => {}
        }
    }

    fn signs(&self) -> Vec<&CALayer> {
        let mut signs: Vec<&CALayer> = vec![&self.halo, &self.orbit, &self.radar];
        signs.extend(self.waves.iter().map(|wave| -> &CALayer { wave }));
        signs
    }
}

const LONG_FACET: (u8, u8, u8) = (47, 123, 255);
const SHORT_FACET: (u8, u8, u8) = (185, 217, 255);
const WHITE: (u8, u8, u8) = (255, 255, 255);
const BLACK: (u8, u8, u8) = (0, 0, 0);

fn color((red, green, blue): (u8, u8, u8), alpha: CGFloat) -> CFRetained<CGColor> {
    let channel = |value: u8| CGFloat::from(value) / 255.0;
    CGColor::new_srgb(channel(red), channel(green), channel(blue), alpha)
}

/// Runs `change` without the half-second fade Core Animation adds to property changes.
fn without_actions(change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    change();
    CATransaction::commit();
}

/// One facet of the wing, from corners in the unit box.
fn facet(corners: &[cursor::WingPoint; 3], bounds: CGRect, fill: (u8, u8, u8)) -> Retained<CAShapeLayer> {
    let path = CGMutablePath::new();
    for (index, (x, y)) in corners.iter().enumerate() {
        let (x, y) = (x * WING_WIDTH, y * WING_WIDTH);
        // SAFETY: `path` is valid, a null transform is allowed, and the corners are constants.
        unsafe {
            if index == 0 {
                CGMutablePath::move_to_point(Some(&path), std::ptr::null(), x, y);
            } else {
                CGMutablePath::add_line_to_point(Some(&path), std::ptr::null(), x, y);
            }
        }
    }
    CGMutablePath::close_subpath(Some(&path));
    let layer = CAShapeLayer::new();
    layer.setFrame(bounds);
    layer.setPath(Some(&path));
    layer.setFillColor(Some(&color(fill, 1.0)));
    layer.setStrokeColor(Some(&color(WHITE, 0.9)));
    layer.setLineWidth(0.75);
    layer
}

/// A circle outline of `radius` centred on `centre`, which turns and grows around its middle.
fn ring(radius: CGFloat, centre: CGPoint, width: CGFloat, stroke: (u8, u8, u8)) -> Retained<CAShapeLayer> {
    let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(radius * 2.0, radius * 2.0));
    let path = CGMutablePath::new();
    // SAFETY: `path` is valid, a null transform is allowed, and the rectangle is finite.
    unsafe { CGMutablePath::add_ellipse_in_rect(Some(&path), std::ptr::null(), bounds) };
    let layer = CAShapeLayer::new();
    layer.setBounds(bounds);
    layer.setPosition(centre);
    layer.setPath(Some(&path));
    layer.setFillColor(None);
    layer.setStrokeColor(Some(&color(stroke, 1.0)));
    layer.setLineWidth(width);
    // SAFETY: a constant string exported by QuartzCore.
    unsafe { layer.setLineCap(kCALineCapRound) };
    glow(&layer);
    layer
}

/// A filled dot centred on `centre`.
fn dot(centre: CGPoint, radius: CGFloat, alpha: CGFloat) -> Retained<CAShapeLayer> {
    let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(radius * 2.0, radius * 2.0));
    let path = CGMutablePath::new();
    // SAFETY: `path` is valid, a null transform is allowed, and the rectangle is finite.
    unsafe { CGMutablePath::add_ellipse_in_rect(Some(&path), std::ptr::null(), bounds) };
    let layer = CAShapeLayer::new();
    layer.setBounds(bounds);
    layer.setPosition(centre);
    layer.setPath(Some(&path));
    layer.setFillColor(Some(&color(WHITE, alpha)));
    glow(&layer);
    layer
}

/// One voice wave: a piece of a circle behind the wing's tail, opposite the tip.
fn wave(radius: CGFloat, centre: CGPoint, bounds: CGRect) -> Retained<CAShapeLayer> {
    let behind = cursor::REST_HEADING + PI;
    let half_width = PI / 5.0;
    let path = CGMutablePath::new();
    // SAFETY: `path` is valid, a null transform is allowed, and every number is a constant.
    unsafe {
        CGMutablePath::add_arc(
            Some(&path),
            std::ptr::null(),
            centre.x,
            centre.y,
            radius,
            behind - half_width,
            behind + half_width,
            false,
        );
    }
    let layer = CAShapeLayer::new();
    layer.setFrame(bounds);
    layer.setPath(Some(&path));
    layer.setFillColor(None);
    layer.setStrokeColor(Some(&color(WHITE, 1.0)));
    layer.setLineWidth(2.5);
    // SAFETY: a constant string exported by QuartzCore.
    unsafe { layer.setLineCap(kCALineCapRound) };
    glow(&layer);
    layer
}

/// A blue glow, so white signs stay visible on a white page.
fn glow(layer: &CALayer) {
    layer.setShadowColor(Some(&color(LONG_FACET, 1.0)));
    layer.setShadowOpacity(1.0);
    layer.setShadowRadius(3.0);
    layer.setShadowOffset(CGSize::new(0.0, 0.0));
}

/// How an animation speeds up and slows down.
#[derive(Clone, Copy)]
enum Ease {
    Linear,
    In,
    Out,
    InOut,
}

/// How often an animation plays.
#[derive(Clone, Copy)]
enum Repeat {
    /// From the first value to the second, then gone.
    Once,
    /// There and back, then gone.
    BackOnce,
    /// For as long as the mood lasts; `true` plays there and back.
    Forever(bool),
}

fn timing(ease: Ease) -> Retained<CAMediaTimingFunction> {
    // SAFETY: constant names exported by QuartzCore.
    let name: &CAMediaTimingFunctionName = unsafe {
        match ease {
            Ease::Linear => kCAMediaTimingFunctionLinear,
            Ease::In => kCAMediaTimingFunctionEaseIn,
            Ease::Out => kCAMediaTimingFunctionEaseOut,
            Ease::InOut => kCAMediaTimingFunctionEaseInEaseOut,
        }
    };
    CAMediaTimingFunction::functionWithName(name)
}

fn animation(
    key_path: &str,
    from: f64,
    to: f64,
    seconds: f64,
    ease: Ease,
    repeat: Repeat,
) -> Retained<CABasicAnimation> {
    let animation = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key_path)));
    let (from, to) = (NSNumber::new_f64(from), NSNumber::new_f64(to));
    let (from_object, to_object): (&AnyObject, &AnyObject) = (&from, &to);
    // SAFETY: every key path used in this file names a numeric property, and both values
    // are NSNumbers.
    unsafe {
        animation.setFromValue(Some(from_object));
        animation.setToValue(Some(to_object));
    }
    animation.setDuration(seconds);
    animation.setTimingFunction(Some(&timing(ease)));
    match repeat {
        Repeat::Once => {}
        Repeat::BackOnce => animation.setAutoreverses(true),
        Repeat::Forever(is_there_and_back) => {
            animation.setAutoreverses(is_there_and_back);
            animation.setRepeatCount(f32::INFINITY);
        }
    }
    animation
}

/// Plays a one-off animation. The layer's own value is what shows once it ends.
fn animate(layer: &CALayer, key_path: &str, from: f64, to: f64, seconds: f64, ease: Ease, repeat: Repeat) {
    let animation = animation(key_path, from, to, seconds, ease, repeat);
    layer.addAnimation_forKey(&animation, Some(&NSString::from_str(key_path)));
}

/// Starts a mood's looping animation, `behind` seconds into its cycle.
#[allow(clippy::too_many_arguments)]
fn looping(
    layer: &CALayer,
    key_path: &str,
    from: f64,
    to: f64,
    seconds: f64,
    ease: Ease,
    is_there_and_back: bool,
    behind: f64,
) {
    looping_as(layer, ns_string!(MOOD_KEY), key_path, from, to, seconds, ease, is_there_and_back, behind);
}

/// As [`looping`], stored under `key` so a layer can loop two properties at once.
#[allow(clippy::too_many_arguments)]
fn looping_as(
    layer: &CALayer,
    key: &NSString,
    key_path: &str,
    from: f64,
    to: f64,
    seconds: f64,
    ease: Ease,
    is_there_and_back: bool,
    behind: f64,
) {
    let animation = animation(key_path, from, to, seconds, ease, Repeat::Forever(is_there_and_back));
    animation.setTimeOffset(behind);
    layer.addAnimation_forKey(&animation, Some(key));
}
