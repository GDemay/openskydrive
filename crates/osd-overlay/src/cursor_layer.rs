//! The agent cursor drawn with Core Animation: the wing mark and the signs of each mood.
//!
//! Every animation is handed to the system once and then runs in the compositor, so nothing
//! here works per frame.

use crate::cursor::{self, Mood, WING_ASPECT};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGMutablePath};
use objc2_foundation::{NSArray, NSNumber, NSObjectNSKeyValueCoding, NSString, ns_string};
use objc2_quartz_core::{
    CABasicAnimation, CAKeyframeAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction,
    CAMediaTimingFunctionName, CAShapeLayer, CATransaction, kCALineCapRound, kCALineJoinRound,
    kCAMediaTimingFunctionEaseIn, kCAMediaTimingFunctionEaseInEaseOut, kCAMediaTimingFunctionEaseOut,
    kCAMediaTimingFunctionLinear,
};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Width of the wing, in points.
const WING_WIDTH: CGFloat = 34.0;
/// Radii of the signs around the wing, in points.
const HALO_RADIUS: CGFloat = 27.0;
const ORBIT_RADIUS: CGFloat = 25.0;
const WAVE_RADII: [CGFloat; 3] = [21.0, 28.0, 35.0];
const RIPPLE_RADIUS: CGFloat = 18.0;
const PROGRESS_RADIUS: CGFloat = 31.0;
/// Depth of the cursor among the overlay's layers; drawings stay at zero, below it.
const CURSOR_DEPTH: CGFloat = 1000.0;
/// Seconds one voice wave takes to swell and fade.
const WAVE_SECONDS: f64 = 0.34;
/// The animation key every mood's looping animations are stored under.
const MOOD_KEY: &str = "mood";
/// The keys for a mood's second and third looping animation on the same layer.
const MOOD_SCALE_KEY: &str = "mood-scale";
const MOOD_DRIFT_KEY: &str = "mood-drift";

/// The cursor's layers. Lives on the main thread with the overlay window.
pub struct CursorLayer {
    /// Positioned by its top right corner, the tip of the wing.
    container: Retained<CALayer>,
    wing: Retained<CALayer>,
    /// Three layers around the wing that stretch it along the direction of a flight:
    /// `aim` turns to the heading, `stretch` scales along its own x axis, `unaim` turns back.
    aim: Retained<CALayer>,
    stretch: Retained<CALayer>,
    unaim: Retained<CALayer>,
    halo: Retained<CAShapeLayer>,
    orbit: Retained<CALayer>,
    radar: Retained<CAShapeLayer>,
    waves: [Retained<CAShapeLayer>; 3],
    /// One group per mood with signs, in the order listening, thinking, looking, speaking.
    /// A change of mood fades one group out and the next in.
    sign_groups: [Retained<CALayer>; 4],
    /// The arc that fills as a task's steps are done, over a faint full ring.
    progress_group: Retained<CALayer>,
    progress: Retained<CAShapeLayer>,
    /// How loud the person or the assistant is, from 0 to 1, while listening or speaking.
    level: f64,
    ripple: Retained<CAShapeLayer>,
    /// A wider, fainter ring that follows the ripple out.
    echo: Retained<CAShapeLayer>,
    /// The line a flight leaves behind, with a soft glow under it. Both sit in
    /// `trail_group`, which belongs to the overlay's root layer.
    trail: Retained<CAShapeLayer>,
    trail_glow: Retained<CAShapeLayer>,
    /// Holds the glow and, above it, the trail.
    trail_group: Retained<CALayer>,
    /// Scales the whole wing for a click, apart from the flight's stretch inside it.
    press: Retained<CALayer>,
    /// Swells the wing with the voice, apart from the click's squash around it.
    swell: Retained<CALayer>,
    mood: Mood,
    /// The macOS setting "Reduce motion": no idle drift, no stretch, no squash, no trail.
    is_motion_reduced: bool,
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
        // A comet tail behind the leading dot, on the side it has just passed: the orbit
        // turns clockwise, so the tail lies anticlockwise of the dot.
        let orbit_centre = CGPoint::new(ORBIT_RADIUS, ORBIT_RADIUS);
        orbit.addSublayer(&arc(orbit_centre, ORBIT_RADIUS, (0.0, 0.55), 2.5, 0.55, false));
        orbit.addSublayer(&arc(orbit_centre, ORBIT_RADIUS, (0.55, 1.2), 1.8, 0.22, false));
        orbit.addSublayer(&dot(CGPoint::new(ORBIT_RADIUS * 2.0, ORBIT_RADIUS), 3.0, 1.0));
        orbit.addSublayer(&dot(CGPoint::new(0.0, ORBIT_RADIUS), 2.0, 0.6));
        let waves = WAVE_RADII.map(|radius| wave(radius, centre, bounds));
        let ripple = ring(RIPPLE_RADIUS, tip, 2.5, WHITE);
        ripple.setOpacity(0.0);
        let echo = ring(RIPPLE_RADIUS, tip, 1.5, SHORT_FACET);
        echo.setOpacity(0.0);

        let wing = CALayer::new();
        wing.setBounds(bounds);
        // Turning and tapping happen around the tip, so the hot spot never moves.
        wing.setAnchorPoint(CGPoint::new(1.0, 1.0));
        wing.setPosition(tip);
        let (long, short) = cursor::wing_facets();
        // A dark rim round the outside, under the facets' white edge: white then dark keeps
        // the wing readable on light and dark pages alike.
        wing.addSublayer(&rim(&cursor::wing_outline(), bounds));
        wing.addSublayer(&facet(&long, bounds, LONG_FACET));
        wing.addSublayer(&facet(&short, bounds, SHORT_FACET));
        // A soft dark edge keeps the wing readable on white pages and bright pictures.
        wing.setShadowColor(Some(&color(BLACK, 1.0)));
        wing.setShadowOpacity(0.45);
        wing.setShadowRadius(2.5);
        wing.setShadowOffset(CGSize::new(0.0, -1.0));
        let around_tip = || {
            let layer = CALayer::new();
            layer.setBounds(bounds);
            layer.setAnchorPoint(CGPoint::new(1.0, 1.0));
            layer.setPosition(tip);
            layer
        };
        let (press, swell) = (around_tip(), around_tip());
        let (aim, stretch, unaim) = (around_tip(), around_tip(), around_tip());
        unaim.addSublayer(&wing);
        stretch.addSublayer(&unaim);
        aim.addSublayer(&stretch);
        swell.addSublayer(&aim);
        press.addSublayer(&swell);

        // Each group turns and grows around the middle of the wing, where its signs are
        // centred, and starts out faded away.
        let sign_group = || {
            let group = CALayer::new();
            group.setBounds(bounds);
            group.setAnchorPoint(CGPoint::new(centre.x / size.width, centre.y / size.height));
            group.setPosition(centre);
            group.setOpacity(0.0);
            container.addSublayer(&group);
            group
        };
        let sign_groups = [sign_group(), sign_group(), sign_group(), sign_group()];
        sign_groups[0].addSublayer(&halo);
        sign_groups[1].addSublayer(&orbit);
        sign_groups[2].addSublayer(&radar);
        for wave in &waves {
            sign_groups[3].addSublayer(wave);
        }
        let progress_group = sign_group();
        progress_group.addSublayer(&arc(
            centre,
            PROGRESS_RADIUS,
            (FRAC_PI_2, FRAC_PI_2 - TAU),
            2.0,
            0.22,
            true,
        ));
        let progress = arc(centre, PROGRESS_RADIUS, (FRAC_PI_2, FRAC_PI_2 - TAU), 2.5, 1.0, true);
        progress.setStrokeEnd(0.0);
        progress_group.addSublayer(&progress);
        container.addSublayer(&echo);
        container.addSublayer(&ripple);
        container.addSublayer(&press);

        let trail = trail_line(3.0, SHORT_FACET, 1.0);
        // A wide, faint line under the trail makes it read as a comet rather than a stroke.
        let trail_glow = trail_line(9.0, LONG_FACET, 0.28);
        let trail_group = CALayer::new();
        trail_group.setZPosition(CURSOR_DEPTH - 1.0);
        trail_group.addSublayer(&trail_glow);
        trail_group.addSublayer(&trail);
        // SAFETY: reading a system setting has no preconditions.
        let is_motion_reduced = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();

        Self {
            container,
            wing,
            aim,
            stretch,
            unaim,
            halo,
            orbit,
            radar,
            waves,
            sign_groups,
            progress_group,
            progress,
            level: 0.0,
            ripple,
            echo,
            trail,
            trail_glow,
            trail_group,
            press,
            swell,
            mood: Mood::Idle,
            is_motion_reduced,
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
        &self.trail_group
    }

    /// Glides the tip to `target`, in overlay points. A long move is a flight: the wing turns
    /// to lead with its tip and leaves a fading trail.
    pub fn move_to(&mut self, target: CGPoint) {
        if self.position.replace(target).is_none() || !self.is_enabled {
            return self.place(target);
        }
        // Where the wing is on screen, which is not the last target while a flight runs.
        let from = self.shown_position();
        self.stop_flight();
        let trip = cursor::flight((from.x, from.y), (target.x, target.y), self.is_motion_reduced);
        let seconds = trip.seconds;
        if trip.keyframes.len() <= 2 {
            CATransaction::begin();
            CATransaction::setAnimationDuration(seconds);
            CATransaction::setAnimationTimingFunction(Some(&timing(Ease::InOut)));
            self.container.setPosition(target);
            CATransaction::commit();
        } else {
            without_actions(|| self.container.setPosition(target));
            let times: Vec<f64> = trip.keyframes.iter().map(|frame| frame.at).collect();
            // Take off, cross, overshoot, settle.
            let eases = [Ease::Out, Ease::InOut, Ease::Out, Ease::InOut];
            let xs: Vec<f64> = trip.keyframes.iter().map(|frame| frame.x).collect();
            let ys: Vec<f64> = trip.keyframes.iter().map(|frame| frame.y).collect();
            keyframes(&self.container, "position.x", &times, &xs, &eases, seconds);
            keyframes(&self.container, "position.y", &times, &ys, &eases, seconds);
        }
        if let Some(turn) = trip.turn {
            // Most of the turn back happens at the end, as the wing arrives.
            animate(&self.wing, "transform.rotation.z", turn, 0.0, seconds * 1.4, Ease::In, Repeat::Once);
            self.stretch_along(trip.heading, trip.stretch, seconds);
            self.leave_trail(from, target, seconds);
        }
    }

    /// Stretches the wing along `heading` at the middle of a flight, and back by its end.
    fn stretch_along(&self, heading: f64, stretch: f64, seconds: f64) {
        let (turn, turn_back) = (NSNumber::new_f64(heading), NSNumber::new_f64(-heading));
        let (turn, turn_back): (&AnyObject, &AnyObject) = (&turn, &turn_back);
        without_actions(|| {
            // SAFETY: `transform.rotation.z` is a numeric key path of every layer, and the
            // values are NSNumbers.
            unsafe {
                self.aim.setValue_forKeyPath(Some(turn), ns_string!("transform.rotation.z"));
                self.unaim.setValue_forKeyPath(Some(turn_back), ns_string!("transform.rotation.z"));
            }
        });
        let half = seconds / 2.0;
        animate(&self.stretch, "transform.scale.x", 1.0, stretch, half, Ease::InOut, Repeat::BackOnce);
        animate(&self.stretch, "transform.scale.y", 1.0, 1.0 / stretch, half, Ease::InOut, Repeat::BackOnce);
    }

    /// Shows a click at the tip: a ring spreads out and the wing dips.
    pub fn click(&self) {
        let Some(target) = self.position.filter(|_| self.is_enabled) else {
            return;
        };
        // The real pointer moves faster than the drawn flight, so by the time of a click
        // the flight may still be in the air: settle it on the target at once, so the
        // ripple shows where the click really is.
        // SAFETY: looking up an animation by key has no preconditions; the result is only
        // checked for being there.
        let is_flying = unsafe { self.container.animationForKey(ns_string!("position.x")) }.is_some();
        if is_flying {
            self.stop_flight();
            without_actions(|| self.container.setPosition(target));
        }
        animate(&self.ripple, "transform.scale", 0.2, 1.7, 0.42, Ease::Out, Repeat::Once);
        animate(&self.ripple, "opacity", 0.95, 0.0, 0.42, Ease::Out, Repeat::Once);
        if self.is_motion_reduced {
            return;
        }
        // A second, fainter ring follows the first out a moment later.
        let echo_times = [0.0, 0.18, 0.35, 1.0];
        let eases = [Ease::Linear, Ease::Out, Ease::Out];
        keyframes(&self.echo, "transform.scale", &echo_times, &[0.3, 0.3, 1.2, 2.4], &eases, 0.6);
        keyframes(&self.echo, "opacity", &echo_times, &[0.0, 0.0, 0.7, 0.0], &eases, 0.6);
        // The wing is pressed flat, then springs back a little past its size.
        let (times, scales): (Vec<f64>, Vec<f64>) = cursor::CLICK_SQUASH.iter().copied().unzip();
        let eases = [Ease::In, Ease::Out, Ease::InOut, Ease::InOut];
        keyframes(&self.press, "transform.scale", &times, &scales, &eases, cursor::CLICK_SECONDS);
    }

    /// Shows what the assistant is doing.
    pub fn set_mood(&mut self, mood: Mood) {
        if mood == self.mood {
            return;
        }
        self.mood = mood;
        self.show_mood();
    }

    /// Shows how loud the person (while listening) or the assistant (while speaking) is,
    /// from 0 to 1: the signs and the wing swell with the voice. Called about 30 times a
    /// second; other moods ignore it.
    pub fn set_level(&mut self, level: f64) {
        self.level = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
        self.show_level();
    }

    /// Shows how much of a task is done, from 0 to 1, as an arc around the wing; `None`
    /// takes the arc away.
    pub fn set_progress(&self, done: Option<f64>) {
        let Some(done) = done.filter(|done| done.is_finite()).map(|done| done.clamp(0.0, 1.0)) else {
            fade(&self.progress_group, 0.0);
            return;
        };
        fade(&self.progress_group, 1.0);
        // Steps are seconds apart, so the arc has reached its last value by the next one.
        let shown = self.progress.strokeEnd();
        without_actions(|| self.progress.setStrokeEnd(done));
        if !self.is_motion_reduced {
            animate(&self.progress, "strokeEnd", shown, done, 0.35, Ease::Out, Repeat::Once);
        }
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

    /// Where the tip is drawn right now, part way through any move.
    fn shown_position(&self) -> CGPoint {
        // SAFETY: asking a layer in the window's tree for its presentation copy has no
        // preconditions; it is `None` before the layer is first drawn.
        let shown = unsafe { self.container.presentationLayer() };
        shown.map_or_else(|| self.container.position(), |layer| layer.position())
    }

    /// Ends any move under way, leaving the wing where it is drawn now.
    fn stop_flight(&self) {
        for key in [ns_string!("position"), ns_string!("position.x"), ns_string!("position.y")] {
            self.container.removeAnimationForKey(key);
        }
    }

    fn place(&mut self, target: CGPoint) {
        self.stop_flight();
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
        without_actions(|| {
            self.trail.setPath(Some(&path));
            self.trail_glow.setPath(Some(&path));
        });
        let fade = seconds * 1.8 + 0.15;
        // The tail catches up with the wing while the whole line fades. The glow's tail is
        // a little slower, so the comet has a soft end.
        animate(&self.trail, "strokeStart", 0.0, 1.0, fade, Ease::In, Repeat::Once);
        animate(&self.trail, "opacity", 0.8, 0.0, fade, Ease::In, Repeat::Once);
        animate(&self.trail_glow, "strokeStart", 0.0, 1.0, fade * 1.15, Ease::In, Repeat::Once);
        animate(&self.trail_glow, "opacity", 1.0, 0.0, fade * 1.15, Ease::In, Repeat::Once);
    }

    /// Replaces the signs and looping animations of the previous mood with this one's.
    fn show_mood(&self) {
        let key = NSString::from_str(MOOD_KEY);
        let scale_key = NSString::from_str(MOOD_SCALE_KEY);
        let drift_key = NSString::from_str(MOOD_DRIFT_KEY);
        for layer in self.signs().into_iter().chain([&*self.wing]) {
            layer.removeAnimationForKey(&key);
            layer.removeAnimationForKey(&scale_key);
            layer.removeAnimationForKey(&drift_key);
        }
        let shown = if self.is_enabled { self.mood } else { Mood::Acting };
        let group_moods = [Mood::Listening, Mood::Thinking, Mood::Looking, Mood::Speaking];
        for (group, mood) in self.sign_groups.iter().zip(group_moods) {
            fade(group, if shown == mood { 1.0 } else { 0.0 });
        }
        self.show_level();
        match shown {
            Mood::Idle if self.is_motion_reduced => {}
            Mood::Idle => {
                // Hovering, breathing and drifting at three different paces, so the wing
                // looks alive without ever repeating the same small loop.
                let (rise, rise_seconds) = cursor::HOVER;
                let (growth, breath_seconds) = cursor::BREATH;
                let (drift, drift_seconds) = cursor::DRIFT;
                looping(
                    &self.wing,
                    "transform.translation.y",
                    0.0,
                    rise,
                    rise_seconds,
                    Ease::InOut,
                    true,
                    0.0,
                );
                let scale = 1.0 + growth;
                looping_as(
                    &self.wing,
                    &scale_key,
                    "transform.scale",
                    1.0,
                    scale,
                    breath_seconds,
                    Ease::InOut,
                    true,
                    0.4,
                );
                looping_as(
                    &self.wing,
                    &drift_key,
                    "transform.translation.x",
                    -drift,
                    drift,
                    drift_seconds,
                    Ease::InOut,
                    true,
                    0.0,
                );
            }
            Mood::Listening => {
                // The ring closes in on the wing, like sound being taken in.
                looping(&self.halo, "transform.scale", 1.5, 0.92, 1.0, Ease::Out, false, 0.0);
                looping_as(&self.halo, &scale_key, "opacity", 0.0, 0.95, 1.0, Ease::Out, false, 0.0);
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
            }
            Mood::Acting => {}
        }
    }

    /// Swells the signs and the wing with the voice while listening or speaking, and lets
    /// them rest otherwise.
    fn show_level(&self) {
        let is_voiced = self.is_enabled && matches!(self.mood, Mood::Listening | Mood::Speaking);
        let level = if is_voiced && !self.is_motion_reduced { self.level } else { 0.0 };
        let scale = |layer: &CALayer, value: f64| {
            let value = NSNumber::new_f64(value);
            let value: &AnyObject = &value;
            // SAFETY: `transform.scale` is a numeric key path of every layer, and the value
            // is an NSNumber.
            unsafe { layer.setValue_forKeyPath(Some(value), ns_string!("transform.scale")) };
        };
        // A short glide between updates, so 30 levels a second look like one movement.
        CATransaction::begin();
        CATransaction::setAnimationDuration(0.05);
        CATransaction::setAnimationTimingFunction(Some(&timing(Ease::Linear)));
        scale(&self.sign_groups[0], 1.0 + 0.3 * level);
        scale(&self.sign_groups[3], 0.9 + 0.4 * level);
        scale(&self.swell, 1.0 + 0.07 * level);
        CATransaction::commit();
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
/// A deep navy for the rim: darker than the long facet, softer than black.
const DEEP_RIM: (u8, u8, u8) = (10, 24, 64);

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

/// A dark line round the wing's outer edge, half of it hidden under the facets.
fn rim(corners: &[cursor::WingPoint; 4], bounds: CGRect) -> Retained<CAShapeLayer> {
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
    layer.setFillColor(None);
    layer.setStrokeColor(Some(&color(DEEP_RIM, 0.75)));
    layer.setLineWidth(2.4);
    // SAFETY: a constant string exported by QuartzCore.
    unsafe { layer.setLineJoin(kCALineJoinRound) };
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

/// A line for the trail, faded out until a flight draws it.
fn trail_line(width: CGFloat, stroke: (u8, u8, u8), alpha: CGFloat) -> Retained<CAShapeLayer> {
    let line = CAShapeLayer::new();
    line.setFillColor(None);
    line.setStrokeColor(Some(&color(stroke, alpha)));
    line.setLineWidth(width);
    // SAFETY: a constant string exported by QuartzCore.
    unsafe { line.setLineCap(kCALineCapRound) };
    line.setOpacity(0.0);
    line
}

/// A piece of a circle of `radius` around `centre`, from one angle to the other (radians,
/// anticlockwise from east), drawn the short way unless `is_clockwise`.
fn arc(
    centre: CGPoint,
    radius: CGFloat,
    (from, to): (f64, f64),
    width: CGFloat,
    alpha: CGFloat,
    is_clockwise: bool,
) -> Retained<CAShapeLayer> {
    let path = CGMutablePath::new();
    // SAFETY: `path` is valid, a null transform is allowed, and every number is a constant.
    unsafe {
        CGMutablePath::add_arc(
            Some(&path),
            std::ptr::null(),
            centre.x,
            centre.y,
            radius,
            from,
            to,
            is_clockwise,
        );
    }
    let layer = CAShapeLayer::new();
    layer.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(centre.x * 2.0, centre.y * 2.0)));
    layer.setPath(Some(&path));
    layer.setFillColor(None);
    layer.setStrokeColor(Some(&color(WHITE, alpha)));
    layer.setLineWidth(width);
    // SAFETY: a constant string exported by QuartzCore.
    unsafe { layer.setLineCap(kCALineCapRound) };
    glow(&layer);
    layer
}

/// Fades `layer` to `opacity` from wherever it is now, over a mood's fade time.
fn fade(layer: &CALayer, opacity: f32) {
    // SAFETY: asking a layer for its presentation copy has no preconditions.
    let shown = unsafe { layer.presentationLayer() }.map_or(layer.opacity(), |shown| shown.opacity());
    if (shown - opacity).abs() < f32::EPSILON && (layer.opacity() - opacity).abs() < f32::EPSILON {
        return;
    }
    without_actions(|| layer.setOpacity(opacity));
    animate(
        layer,
        "opacity",
        f64::from(shown),
        f64::from(opacity),
        cursor::MOOD_FADE_SECONDS,
        Ease::InOut,
        Repeat::Once,
    );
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

/// Plays a one-off animation through several values: `values[i]` at moment `times[i]`
/// (from 0 to 1 over `seconds`), eased between neighbours by `eases[i]`.
fn keyframes(layer: &CALayer, key_path: &str, times: &[f64], values: &[f64], eases: &[Ease], seconds: f64) {
    let animation = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str(key_path)));
    let numbers: Vec<Retained<NSNumber>> = values.iter().map(|value| NSNumber::new_f64(*value)).collect();
    let objects: Vec<&AnyObject> = numbers.iter().map(|number| -> &AnyObject { number }).collect();
    let times: Vec<Retained<NSNumber>> = times.iter().map(|time| NSNumber::new_f64(*time)).collect();
    let functions: Vec<Retained<CAMediaTimingFunction>> = eases.iter().map(|ease| timing(*ease)).collect();
    // SAFETY: every key path used with this function names a numeric property, and every
    // value is an NSNumber.
    unsafe { animation.setValues(Some(&NSArray::from_slice(&objects))) };
    animation.setKeyTimes(Some(&NSArray::from_retained_slice(&times)));
    animation.setTimingFunctions(Some(&NSArray::from_retained_slice(&functions)));
    animation.setDuration(seconds);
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
