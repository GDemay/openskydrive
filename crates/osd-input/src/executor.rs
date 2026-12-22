//! Executes commands by sending low-level events to an [`EventSink`].

use crate::keymap::{self, KeyStroke};
use crate::motion::{self, CursorSpeed};
use crate::{EventSink, InputError, MouseAction, PictureGeometry, ScreenPoint};
use osd_command::{Command, HoldTarget, Key, KeyChord, Modifiers, MouseButton, MoveTarget, Point};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Gap between a button going down and coming back up.
const CLICK_HOLD: Duration = Duration::from_millis(12);
/// Gap between the clicks of a double or triple click.
const MULTI_CLICK_GAP: Duration = Duration::from_millis(40);
/// Pause after pressing and before releasing during a drag, so apps register the grab.
const DRAG_SETTLE: Duration = Duration::from_millis(40);
/// A drag segment never completes faster than this, so the target sees intermediate positions.
const MIN_DRAG_SEGMENT: Duration = Duration::from_millis(120);
/// Longest uninterrupted wait, so a cancelled session stops promptly.
const PAUSE_SLICE: Duration = Duration::from_millis(20);
/// Time left after each press in a row of keys, so the app sees every one of them.
pub const KEY_GAP: Duration = Duration::from_millis(40);

/// Tunable behaviour of the executor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExecutorConfig {
    /// Pointer speed used when a move names no speed.
    pub cursor_speed: CursorSpeed,
    /// Pause after each typed character.
    pub text_delay: Duration,
}

impl Default for ExecutorConfig {
    fn default() -> Self {
        Self { cursor_speed: CursorSpeed::default(), text_delay: Duration::from_millis(2) }
    }
}

/// Turns commands into input events and remembers what is currently held.
#[derive(Debug)]
pub struct Executor<S: EventSink> {
    sink: S,
    config: ExecutorConfig,
    geometry: PictureGeometry,
    held_button: Option<MouseButton>,
    held_modifiers: Modifiers,
    held_keys: Vec<u16>,
    cancel: Arc<AtomicBool>,
}

impl<S: EventSink> Executor<S> {
    /// Creates an executor that posts to `sink` and maps coordinates with `geometry`.
    pub fn new(sink: S, geometry: PictureGeometry, config: ExecutorConfig) -> Self {
        Self {
            sink,
            config,
            geometry,
            held_button: None,
            held_modifiers: Modifiers::default(),
            held_keys: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Replaces the picture geometry, for example after the capture size changes.
    pub fn set_geometry(&mut self, geometry: PictureGeometry) {
        self.geometry = geometry;
    }

    /// The geometry currently used to map coordinates.
    pub fn geometry(&self) -> PictureGeometry {
        self.geometry
    }

    /// The sink events are posted to.
    pub fn sink(&self) -> &S {
        &self.sink
    }

    /// A flag that stops execution when set: waits end early and further commands return
    /// [`InputError::Cancelled`]. [`Executor::release_all`] still works after cancelling.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    fn check_cancelled(&self) -> Result<(), InputError> {
        if self.cancel.load(Ordering::Relaxed) { Err(InputError::Cancelled) } else { Ok(()) }
    }

    /// Waits for `duration`, returning early if the session is cancelled.
    fn pause(&mut self, duration: Duration) {
        let mut remaining = duration;
        while !remaining.is_zero() && !self.cancel.load(Ordering::Relaxed) {
            let slice = remaining.min(PAUSE_SLICE);
            self.sink.pause(slice);
            remaining -= slice;
        }
    }

    /// True while any key, modifier or mouse button is held.
    pub fn is_holding(&self) -> bool {
        self.held_button.is_some() || !self.held_modifiers.is_empty() || !self.held_keys.is_empty()
    }

    /// The modifiers held down by `hold`, which every press is sent with.
    pub fn held_modifiers(&self) -> Modifiers {
        self.held_modifiers
    }

    /// True while a mouse button is held, so that a move is a drag.
    pub fn is_button_held(&self) -> bool {
        self.held_button.is_some()
    }

    /// Current pointer position on screen, which may be on another display than the picture.
    ///
    /// # Errors
    /// Returns [`InputError::PointerUnavailable`] if the position cannot be read.
    pub fn pointer_on_screen(&mut self) -> Result<ScreenPoint, InputError> {
        self.sink.pointer_position()
    }

    /// Current pointer position in picture pixels.
    ///
    /// # Errors
    /// Returns [`InputError::PointerUnavailable`] if the position cannot be read.
    pub fn pointer_in_picture(&mut self) -> Result<Point, InputError> {
        let position = self.sink.pointer_position()?;
        Ok(self.geometry.to_picture(position))
    }

    /// Executes one input command.
    ///
    /// # Errors
    /// Returns [`InputError::NotInput`] for commands that are not mouse or keyboard input, and
    /// other [`InputError`] values when the command cannot be carried out. A failed drag always
    /// releases its button before returning.
    pub fn execute(&mut self, command: &Command) -> Result<(), InputError> {
        self.check_cancelled()?;
        match command {
            Command::Move { target, speed } => self.move_pointer(*target, *speed),
            Command::Click { button, count, at } => self.click(*button, *count, *at),
            Command::Drag { button, path } => self.drag(*button, path),
            Command::Scroll { dy, dx } => self.sink.scroll(*dy, *dx, self.held_modifiers),
            Command::Press(chord) => self.press(*chord),
            Command::Keys { chords, times } => self.press_row(chords, *times),
            Command::Hold(target) => self.hold(target),
            Command::Release => self.release_all(),
            Command::Text(text) => self.type_text(text),
            Command::Hotkey(name) => self.hotkey(name),
            Command::Sleep { milliseconds } => {
                self.pause(Duration::from_millis(*milliseconds));
                self.check_cancelled()
            }
            Command::Open(_)
            | Command::OpenAddress(_)
            | Command::Element { .. }
            | Command::Wait { .. }
            | Command::Watch { .. }
            | Command::Window(_)
            | Command::Display(_)
            | Command::Find(_)
            | Command::Aimed { .. }
            | Command::Zoom(_)
            | Command::Inspect
            | Command::Read
            | Command::Grid { .. }
            | Command::Stop
            | Command::Draw(_)
            | Command::Clear { .. } => Err(InputError::NotInput),
        }
    }

    /// Releases every held key, modifier and mouse button.
    ///
    /// # Errors
    /// Returns the first error met, after still attempting every release.
    pub fn release_all(&mut self) -> Result<(), InputError> {
        let mut first_error = None;
        let mut remaining_keys = Vec::new();
        for keycode in std::mem::take(&mut self.held_keys).into_iter().rev() {
            if let Err(error) = self.sink.key(keycode, false, self.held_modifiers) {
                first_error.get_or_insert(error);
                remaining_keys.push(keycode);
            }
        }
        remaining_keys.reverse();
        self.held_keys = remaining_keys;

        let mut remaining_modifiers = Modifiers::default();
        for (keycode, single) in
            keymap::modifier_parts(std::mem::take(&mut self.held_modifiers)).into_iter().rev()
        {
            if let Err(error) = self.sink.key(keycode, false, Modifiers::default()) {
                first_error.get_or_insert(error);
                remaining_modifiers = union(remaining_modifiers, single);
            }
        }
        self.held_modifiers = remaining_modifiers;

        if let Some(button) = self.held_button.take() {
            let lifted = self.sink.pointer_position().and_then(|position| {
                self.sink.mouse(MouseAction::Up, button, position, 1, Modifiers::default())
            });
            if let Err(error) = lifted {
                first_error.get_or_insert(error);
                self.held_button = Some(button);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn move_pointer(&mut self, target: MoveTarget, speed: Option<f64>) -> Result<(), InputError> {
        let from = self.sink.pointer_position()?;
        let to = match target {
            MoveTarget::Absolute(point) => self.geometry.to_screen(point)?,
            MoveTarget::Relative { dx, dy } => self.geometry.offset(from, dx, dy),
        };
        let distance = from.distance_to(to);
        let duration = match speed {
            Some(points_per_second) => motion::explicit_duration(distance, points_per_second),
            None => motion::preset_duration(distance, self.config.cursor_speed),
        };
        self.glide(from, to, duration)
    }

    /// Moves the pointer from `from` to `to` over `duration`, dragging if a button is held.
    fn glide(&mut self, from: ScreenPoint, to: ScreenPoint, duration: Duration) -> Result<(), InputError> {
        let (action, button) = match self.held_button {
            Some(button) => (MouseAction::Drag, button),
            None => (MouseAction::Move, MouseButton::Left),
        };
        let path = motion::path(from, to, duration);
        let is_timed = path.len() > 1;
        for point in path {
            self.check_cancelled()?;
            self.sink.mouse(action, button, point, 1, self.held_modifiers)?;
            if is_timed {
                self.pause(motion::STEP);
            }
        }
        Ok(())
    }

    fn glide_to(&mut self, point: Point) -> Result<ScreenPoint, InputError> {
        let from = self.sink.pointer_position()?;
        let to = self.geometry.to_screen(point)?;
        let duration = motion::preset_duration(from.distance_to(to), self.config.cursor_speed);
        self.glide(from, to, duration)?;
        Ok(to)
    }

    fn click(&mut self, button: MouseButton, count: u8, at: Option<Point>) -> Result<(), InputError> {
        if self.held_button.is_some() {
            return Err(InputError::AlreadyHeld);
        }
        let position = match at {
            Some(point) => self.glide_to(point)?,
            None => self.sink.pointer_position()?,
        };
        for click in 1..=count.max(1) {
            if click > 1 {
                self.pause(MULTI_CLICK_GAP);
            }
            self.check_cancelled()?;
            self.sink.mouse(MouseAction::Down, button, position, click, self.held_modifiers)?;
            self.pause(CLICK_HOLD);
            let lifted = self.sink.mouse(MouseAction::Up, button, position, click, self.held_modifiers);
            if lifted.is_err() {
                self.held_button = Some(button);
            }
            lifted?;
        }
        Ok(())
    }

    fn drag(&mut self, button: MouseButton, path: &[Point]) -> Result<(), InputError> {
        if self.held_button.is_some() {
            return Err(InputError::AlreadyHeld);
        }
        let Some((first, rest)) = path.split_first() else {
            return Ok(());
        };
        // Validate every waypoint before pressing, so a bad point cannot leave a half-done drag.
        for point in rest {
            self.geometry.to_screen(*point)?;
        }
        let start = self.glide_to(*first)?;
        self.check_cancelled()?;
        self.sink.mouse(MouseAction::Down, button, start, 1, self.held_modifiers)?;
        self.held_button = Some(button);
        let dragged = self.drag_through(start, rest);
        let modifiers = self.held_modifiers;
        let released = self
            .sink
            .pointer_position()
            .and_then(|end| self.sink.mouse(MouseAction::Up, button, end, 1, modifiers));
        if released.is_ok() {
            self.held_button = None;
        }
        dragged.and(released)
    }

    fn drag_through(&mut self, start: ScreenPoint, waypoints: &[Point]) -> Result<(), InputError> {
        self.pause(DRAG_SETTLE);
        let mut from = start;
        for point in waypoints {
            let to = self.geometry.to_screen(*point)?;
            let preset = motion::preset_duration(from.distance_to(to), self.config.cursor_speed);
            self.glide(from, to, preset.max(MIN_DRAG_SEGMENT))?;
            from = to;
        }
        self.pause(DRAG_SETTLE);
        Ok(())
    }

    fn press(&mut self, chord: KeyChord) -> Result<(), InputError> {
        let Some(key) = chord.key else {
            return Ok(());
        };
        let stroke = stroke_or_error(key)?;
        let modifiers = self.modifiers_for(chord.modifiers, stroke);
        self.tap_with_modifiers(stroke.keycode, modifiers)
    }

    /// Presses a row of chords in order, the whole row `times` times over. A short gap after
    /// each press gives the app time to take it; without one, presses sent in a burst can be
    /// dropped. Stops at once when cancelled.
    fn press_row(&mut self, chords: &[KeyChord], times: u32) -> Result<(), InputError> {
        for _ in 0..times {
            for chord in chords {
                self.check_cancelled()?;
                self.press(*chord)?;
                self.pause(KEY_GAP);
            }
        }
        Ok(())
    }

    /// Combines held modifiers, the chord's modifiers and the Shift a character may need.
    fn modifiers_for(&self, chord: Modifiers, stroke: KeyStroke) -> Modifiers {
        let shift = Modifiers { shift: stroke.needs_shift, ..Modifiers::default() };
        union(union(self.held_modifiers, chord), shift)
    }

    fn hold(&mut self, target: &HoldTarget) -> Result<(), InputError> {
        match target {
            HoldTarget::Button(button) => {
                if self.held_button.is_some() {
                    return Err(InputError::AlreadyHeld);
                }
                let position = self.sink.pointer_position()?;
                self.sink.mouse(MouseAction::Down, *button, position, 1, self.held_modifiers)?;
                self.held_button = Some(*button);
                Ok(())
            }
            HoldTarget::Key(chord) => self.hold_chord(*chord),
        }
    }

    fn hold_chord(&mut self, chord: KeyChord) -> Result<(), InputError> {
        let stroke = chord.key.map(stroke_or_error).transpose()?;
        if stroke.is_some_and(|stroke| self.held_keys.contains(&stroke.keycode)) {
            return Err(InputError::AlreadyHeld);
        }
        let held = self.held_modifiers;
        let requested = chord.modifiers;
        let overlaps = (held.command && requested.command)
            || (held.shift && requested.shift)
            || (held.option && requested.option)
            || (held.control && requested.control)
            || (held.function && requested.function);
        if overlaps {
            return Err(InputError::AlreadyHeld);
        }
        // Each modifier is recorded as held the moment it goes down, so a failure part-way
        // still leaves `release` able to lift everything that was pressed.
        for (keycode, single) in keymap::modifier_parts(requested) {
            let combined = union(self.held_modifiers, single);
            self.sink.key(keycode, true, combined)?;
            self.held_modifiers = combined;
        }
        if let Some(stroke) = stroke {
            self.sink.key(stroke.keycode, true, self.modifiers_for(Modifiers::default(), stroke))?;
            self.held_keys.push(stroke.keycode);
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), InputError> {
        if self.is_holding() {
            return Err(InputError::ReleaseFirst("text"));
        }
        for character in text.chars() {
            self.check_cancelled()?;
            match character {
                '\n' => self.tap(keymap::RETURN)?,
                '\t' => self.tap(keymap::TAB)?,
                _ => self.sink.type_character(character)?,
            }
            self.pause(self.config.text_delay);
        }
        Ok(())
    }

    fn tap(&mut self, keycode: u16) -> Result<(), InputError> {
        self.tap_with_modifiers(keycode, Modifiers::default())
    }

    fn tap_with_modifiers(&mut self, keycode: u16, modifiers: Modifiers) -> Result<(), InputError> {
        self.sink.key(keycode, true, modifiers)?;
        let lifted = self.sink.key(keycode, false, modifiers);
        if lifted.is_err() && !self.held_keys.contains(&keycode) {
            // Remember the key so a later `release` tries again instead of leaving it down.
            self.held_keys.push(keycode);
        }
        lifted
    }

    fn hotkey(&mut self, name: &str) -> Result<(), InputError> {
        if self.is_holding() {
            return Err(InputError::ReleaseFirst("hotkey"));
        }
        let chord = keymap::hotkey_chord(name)
            .and_then(KeyChord::parse)
            .ok_or_else(|| InputError::UnknownHotkey(name.to_owned()))?;
        self.press(chord)
    }
}

fn union(first: Modifiers, second: Modifiers) -> Modifiers {
    Modifiers {
        command: first.command || second.command,
        shift: first.shift || second.shift,
        option: first.option || second.option,
        control: first.control || second.control,
        function: first.function || second.function,
    }
}

/// Finds the keystroke for `key`, or explains why there is none.
fn stroke_or_error(key: Key) -> Result<KeyStroke, InputError> {
    keymap::stroke_for_key(key).ok_or(match key {
        Key::Char(character) => InputError::UnmappedKey(character),
        Key::Named(_) => InputError::EventCreation("a keyboard event"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RecordedEvent, RecordingSink};
    use osd_command::parse_line;

    fn executor() -> Executor<RecordingSink> {
        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 0.5,
            width: 2000.0,
            height: 1200.0,
        };
        let sink = RecordingSink::starting_at(ScreenPoint { x: 10.0, y: 10.0 });
        Executor::new(sink, geometry, ExecutorConfig::default())
    }

    fn run(executor: &mut Executor<RecordingSink>, line: &str) -> Result<(), InputError> {
        executor.execute(&parse_line(line).expect("valid command"))
    }

    fn mouse_events(executor: &Executor<RecordingSink>) -> Vec<(MouseAction, ScreenPoint, u8)> {
        executor
            .sink()
            .events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Mouse { action, at, click_count, .. } => Some((*action, *at, *click_count)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn move_ends_at_the_scaled_target() {
        let mut executor = executor();
        run(&mut executor, "move 1000,600").expect("move");
        let events = mouse_events(&executor);
        assert!(events.len() > 1, "a long move is interpolated");
        assert!(events.iter().all(|(action, _, _)| *action == MouseAction::Move));
        assert_eq!(events.last().map(|event| event.1), Some(ScreenPoint { x: 500.0, y: 300.0 }));
        assert!(executor.sink().paused > Duration::ZERO);
    }

    #[test]
    fn explicit_speed_uses_distance_over_speed() {
        let mut executor = executor();
        // 800 picture pixels at 0.5 points per pixel is 400 points, at 800 points per second.
        run(&mut executor, "move 20,820 800").expect("move");
        let expected_steps = 62; // 0.5 s in 8 ms steps
        assert_eq!(mouse_events(&executor).len(), expected_steps);
    }

    #[test]
    fn move_outside_the_picture_is_rejected_without_events() {
        let mut executor = executor();
        assert!(matches!(run(&mut executor, "move 2500,10"), Err(InputError::OutsidePicture { .. })));
        assert!(executor.sink().events.is_empty());
    }

    #[test]
    fn relative_move_is_clamped() {
        let mut executor = executor();
        run(&mut executor, "move -500,+0").expect("move");
        assert_eq!(
            mouse_events(&executor).last().map(|event| event.1),
            Some(ScreenPoint { x: 0.0, y: 10.0 })
        );
    }

    #[test]
    fn double_click_numbers_its_clicks() {
        let mut executor = executor();
        run(&mut executor, "click double").expect("click");
        let events = mouse_events(&executor);
        let summary: Vec<(MouseAction, u8)> = events.iter().map(|event| (event.0, event.2)).collect();
        assert_eq!(
            summary,
            vec![(MouseAction::Down, 1), (MouseAction::Up, 1), (MouseAction::Down, 2), (MouseAction::Up, 2)]
        );
    }

    #[test]
    fn click_at_moves_first() {
        let mut executor = executor();
        run(&mut executor, "click right 100,100").expect("click");
        let events = executor.sink().events.clone();
        let target = ScreenPoint { x: 50.0, y: 50.0 };
        assert!(matches!(
            events[events.len() - 2],
            RecordedEvent::Mouse { action: MouseAction::Down, button: MouseButton::Right, at, .. } if at == target
        ));
    }

    #[test]
    fn drag_presses_drags_and_releases() {
        let mut executor = executor();
        run(&mut executor, "drag 100,100 400,100").expect("drag");
        let events = mouse_events(&executor);
        let down = events.iter().position(|event| event.0 == MouseAction::Down).expect("down");
        let up = events.iter().position(|event| event.0 == MouseAction::Up).expect("up");
        assert!(events[..down].iter().all(|event| event.0 == MouseAction::Move));
        assert!(up > down + 2, "several drag events between press and release");
        assert!(events[down + 1..up].iter().all(|event| event.0 == MouseAction::Drag));
        assert_eq!(events[up].1, ScreenPoint { x: 200.0, y: 50.0 });
        assert!(!executor.is_holding());
    }

    #[test]
    fn drag_with_a_bad_waypoint_never_presses() {
        let mut executor = executor();
        assert!(run(&mut executor, "drag 100,100 9000,100").is_err());
        assert!(mouse_events(&executor).iter().all(|event| event.0 == MouseAction::Move));
    }

    #[test]
    fn press_applies_chord_and_shift() {
        let mut executor = executor();
        run(&mut executor, "press cmd+s").expect("press");
        run(&mut executor, "press ?").expect("press");
        let keys: Vec<_> = executor.sink().events.clone();
        assert_eq!(
            keys[0],
            RecordedEvent::Key {
                keycode: 0x01,
                is_down: true,
                modifiers: Modifiers { command: true, ..Modifiers::default() }
            }
        );
        assert!(matches!(keys[1], RecordedEvent::Key { keycode: 0x01, is_down: false, .. }));
        assert!(matches!(
            keys[2],
            RecordedEvent::Key { keycode: 0x2C, is_down: true, modifiers } if modifiers.shift
        ));
    }

    #[test]
    fn a_row_of_keys_is_pressed_in_order_the_given_number_of_times() {
        let mut executor = executor();
        run(&mut executor, "press down left x3").expect("row");
        let downs: Vec<u16> = executor
            .sink()
            .events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Key { keycode, is_down: true, .. } => Some(*keycode),
                _ => None,
            })
            .collect();
        assert_eq!(downs.len(), 6);
        assert_eq!(downs[0], downs[2]);
        assert_eq!(downs[1], downs[3]);
        assert_ne!(downs[0], downs[1]);
        // Every press is followed by a gap, so the app sees each one.
        assert_eq!(executor.sink().paused, KEY_GAP * 6);
        assert!(!executor.is_holding());
    }

    #[test]
    fn a_cancelled_row_of_keys_stops_before_the_next_press() {
        let mut executor = executor();
        executor.cancel_flag().store(true, Ordering::Relaxed);
        assert!(matches!(run(&mut executor, "press down x50"), Err(InputError::Cancelled)));
        assert!(executor.sink().events.is_empty());
    }

    #[test]
    fn press_reports_unmapped_characters() {
        let mut executor = executor();
        assert_eq!(run(&mut executor, "press é"), Err(InputError::UnmappedKey('é')));
    }

    #[test]
    fn held_modifier_applies_to_clicks_until_release() {
        let mut executor = executor();
        run(&mut executor, "hold shift").expect("hold");
        assert!(executor.is_holding());
        run(&mut executor, "click").expect("click");
        run(&mut executor, "release").expect("release");
        run(&mut executor, "click").expect("click");
        let shift_states: Vec<bool> = executor
            .sink()
            .events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Mouse { action: MouseAction::Down, modifiers, .. } => Some(modifiers.shift),
                _ => None,
            })
            .collect();
        assert_eq!(shift_states, vec![true, false]);
        assert!(!executor.is_holding());
    }

    #[test]
    fn holding_twice_is_an_error() {
        let mut executor = executor();
        run(&mut executor, "hold left").expect("hold");
        assert_eq!(run(&mut executor, "hold left"), Err(InputError::AlreadyHeld));
        assert_eq!(run(&mut executor, "click"), Err(InputError::AlreadyHeld));
        run(&mut executor, "hold cmd").expect("hold");
        assert_eq!(run(&mut executor, "hold cmd+a"), Err(InputError::AlreadyHeld));
    }

    #[test]
    fn held_button_turns_moves_into_drags_and_release_lifts_it() {
        let mut executor = executor();
        run(&mut executor, "hold left").expect("hold");
        run(&mut executor, "move 300,300").expect("move");
        run(&mut executor, "release").expect("release");
        let events = mouse_events(&executor);
        assert_eq!(events.first().map(|event| event.0), Some(MouseAction::Down));
        assert_eq!(events.last().map(|event| event.0), Some(MouseAction::Up));
        assert!(events[1..events.len() - 1].iter().all(|event| event.0 == MouseAction::Drag));
    }

    #[test]
    fn text_types_characters_and_maps_newlines() {
        let mut executor = executor();
        run(&mut executor, "text hé").expect("text");
        executor.execute(&Command::Text("a\nb".to_owned())).expect("text");
        let events = &executor.sink().events;
        assert_eq!(events[0], RecordedEvent::Character('h'));
        assert_eq!(events[1], RecordedEvent::Character('é'));
        assert_eq!(events[2], RecordedEvent::Character('a'));
        assert!(matches!(events[3], RecordedEvent::Key { keycode: 0x24, is_down: true, .. }));
        assert_eq!(events[5], RecordedEvent::Character('b'));
    }

    #[test]
    fn text_and_hotkey_require_release_first() {
        let mut executor = executor();
        run(&mut executor, "hold shift").expect("hold");
        assert_eq!(run(&mut executor, "text hi"), Err(InputError::ReleaseFirst("text")));
        assert_eq!(run(&mut executor, "hotkey spotlight"), Err(InputError::ReleaseFirst("hotkey")));
    }

    #[test]
    fn hotkey_sends_its_chord() {
        let mut executor = executor();
        run(&mut executor, "hotkey spotlight").expect("hotkey");
        assert!(matches!(
            executor.sink().events[0],
            RecordedEvent::Key { keycode: 0x31, is_down: true, modifiers } if modifiers.command
        ));
        assert_eq!(
            run(&mut executor, "hotkey teleport"),
            Err(InputError::UnknownHotkey("teleport".to_owned()))
        );
    }

    #[test]
    fn scroll_and_sleep_pass_through() {
        let mut executor = executor();
        run(&mut executor, "scroll 120,-4").expect("scroll");
        run(&mut executor, "sleep 30").expect("sleep");
        assert_eq!(executor.sink().events, vec![RecordedEvent::Scroll { dy: 120, dx: -4 }]);
        assert_eq!(executor.sink().paused, Duration::from_millis(30));
    }

    #[test]
    fn non_input_commands_are_refused() {
        let mut executor = executor();
        for line in ["inspect", "stop", "clear", "circle 5,5,5"] {
            assert_eq!(run(&mut executor, line), Err(InputError::NotInput), "{line}");
        }
    }

    #[test]
    fn window_commands_are_refused_without_sending_input() {
        let mut executor = executor();
        for line in [
            "window left",
            "window right",
            "window maximize",
            "window maximise",
            "window minimize",
            "window minimise",
            "window close",
        ] {
            assert_eq!(run(&mut executor, line), Err(InputError::NotInput), "{line}");
        }
        assert!(executor.sink().events.is_empty());
    }

    #[test]
    fn commands_aimed_by_description_are_refused_without_input() {
        let mut executor = executor();
        for line in ["click on the button", "move on the list", "drag on a; b"] {
            assert_eq!(run(&mut executor, line), Err(InputError::NotInput), "{line}");
        }
        assert!(executor.sink().events.is_empty());
    }

    /// A sink whose `n`-th key event (zero based) fails once, then recovers.
    #[derive(Debug)]
    struct FlakyKeySink {
        inner: RecordingSink,
        failing_key_call: usize,
        key_calls: usize,
    }

    impl FlakyKeySink {
        fn failing_on(failing_key_call: usize) -> Self {
            Self {
                inner: RecordingSink::starting_at(ScreenPoint { x: 10.0, y: 10.0 }),
                failing_key_call,
                key_calls: 0,
            }
        }
    }

    impl EventSink for FlakyKeySink {
        fn pointer_position(&mut self) -> Result<ScreenPoint, InputError> {
            self.inner.pointer_position()
        }

        fn mouse(
            &mut self,
            action: MouseAction,
            button: MouseButton,
            at: ScreenPoint,
            click_count: u8,
            modifiers: Modifiers,
        ) -> Result<(), InputError> {
            self.inner.mouse(action, button, at, click_count, modifiers)
        }

        fn key(&mut self, keycode: u16, is_down: bool, modifiers: Modifiers) -> Result<(), InputError> {
            let call = self.key_calls;
            self.key_calls += 1;
            if call == self.failing_key_call {
                return Err(InputError::EventCreation("a keyboard event"));
            }
            self.inner.key(keycode, is_down, modifiers)
        }

        fn type_character(&mut self, character: char) -> Result<(), InputError> {
            self.inner.type_character(character)
        }

        fn scroll(&mut self, dy: i32, dx: i32, modifiers: Modifiers) -> Result<(), InputError> {
            self.inner.scroll(dy, dx, modifiers)
        }

        fn pause(&mut self, duration: Duration) {
            self.inner.pause(duration);
        }
    }

    fn flaky_executor(failing_key_call: usize) -> Executor<FlakyKeySink> {
        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 0.5,
            width: 2000.0,
            height: 1200.0,
        };
        Executor::new(FlakyKeySink::failing_on(failing_key_call), geometry, ExecutorConfig::default())
    }

    fn key_events(events: &[RecordedEvent]) -> Vec<(u16, bool)> {
        events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Key { keycode, is_down, .. } => Some((*keycode, *is_down)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn failed_hold_part_way_keeps_the_pressed_modifier_for_release() {
        let mut executor = flaky_executor(1);
        let result = executor.execute(&parse_line("hold ctrl+shift").expect("valid command"));
        assert_eq!(result, Err(InputError::EventCreation("a keyboard event")));
        assert!(executor.is_holding(), "the first modifier went down and must be remembered");
        let pressed = key_events(&executor.sink().inner.events);
        assert_eq!(pressed.len(), 1);
        assert!(pressed[0].1);

        executor.release_all().expect("release recovers");
        assert!(!executor.is_holding());
        let all = key_events(&executor.sink().inner.events);
        assert_eq!(all, vec![(pressed[0].0, true), (pressed[0].0, false)]);
    }

    #[test]
    fn failed_key_up_in_press_is_retried_by_release() {
        let mut executor = flaky_executor(1);
        let result = executor.execute(&parse_line("press a").expect("valid command"));
        assert_eq!(result, Err(InputError::EventCreation("a keyboard event")));
        assert!(executor.is_holding());
        run_flaky_release(&mut executor);
        let events = key_events(&executor.sink().inner.events);
        assert_eq!(events, vec![(0x00, true), (0x00, false)]);
        assert!(!executor.is_holding());
    }

    fn run_flaky_release(executor: &mut Executor<FlakyKeySink>) {
        executor.execute(&Command::Release).expect("release");
    }

    #[test]
    fn failed_key_down_in_press_leaves_nothing_held() {
        let mut executor = flaky_executor(0);
        assert!(executor.execute(&parse_line("press a").expect("valid command")).is_err());
        assert!(!executor.is_holding());
    }

    #[test]
    fn cancelled_execute_refuses_commands_but_release_all_still_lifts() {
        let mut executor = executor();
        run(&mut executor, "hold shift").expect("hold");
        run(&mut executor, "hold left").expect("hold");
        executor.cancel_flag().store(true, Ordering::Relaxed);
        assert_eq!(run(&mut executor, "click"), Err(InputError::Cancelled));
        assert_eq!(run(&mut executor, "sleep 100"), Err(InputError::Cancelled));
        assert_eq!(run(&mut executor, "release"), Err(InputError::Cancelled));
        assert!(executor.is_holding(), "cancelled commands must not change what is held");

        executor.release_all().expect("release_all ignores the cancel flag");
        assert!(!executor.is_holding());
        let released_button = executor
            .sink()
            .events
            .iter()
            .any(|event| matches!(event, RecordedEvent::Mouse { action: MouseAction::Up, .. }));
        assert!(released_button);
        assert!(key_events(&executor.sink().events).iter().any(|(_, is_down)| !is_down));
    }

    #[test]
    fn cancel_during_a_move_stops_it_without_hanging() {
        let mut executor = executor();
        executor.cancel_flag().store(true, Ordering::Relaxed);
        assert_eq!(run(&mut executor, "move 1000,600"), Err(InputError::Cancelled));
        assert!(executor.sink().events.is_empty());
        assert_eq!(executor.sink().paused, Duration::ZERO);
    }

    #[test]
    fn pointer_unavailable_propagates_without_events() {
        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 0.5,
            width: 2000.0,
            height: 1200.0,
        };
        let mut executor = Executor::new(RecordingSink::default(), geometry, ExecutorConfig::default());
        for line in ["click", "click double", "move +5,+5", "hold left"] {
            assert_eq!(run(&mut executor, line), Err(InputError::PointerUnavailable), "{line}");
        }
        assert_eq!(executor.pointer_in_picture(), Err(InputError::PointerUnavailable));
        assert!(executor.sink().events.is_empty());
        assert!(!executor.is_holding());
    }

    #[test]
    fn release_with_nothing_held_sends_nothing() {
        let mut executor = executor();
        run(&mut executor, "release").expect("release");
        assert!(executor.sink().events.is_empty());
    }

    #[test]
    fn hold_then_release_lifts_modifiers_in_reverse_order() {
        let mut executor = executor();
        run(&mut executor, "hold cmd+shift").expect("hold");
        run(&mut executor, "release").expect("release");
        let events = key_events(&executor.sink().events);
        let downs: Vec<u16> = events.iter().filter(|(_, down)| *down).map(|(code, _)| *code).collect();
        let ups: Vec<u16> = events.iter().filter(|(_, down)| !*down).map(|(code, _)| *code).collect();
        let mut reversed = downs.clone();
        reversed.reverse();
        assert_eq!(downs.len(), 2);
        assert_eq!(ups, reversed);
    }

    #[test]
    fn a_row_of_keys_applies_the_chord_modifiers_on_every_press() {
        let mut executor = executor();
        run(&mut executor, "press cmd+z tab x2").expect("row");
        let downs: Vec<Modifiers> = executor
            .sink()
            .events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Key { is_down: true, modifiers, .. } => Some(*modifiers),
                _ => None,
            })
            .collect();
        // The modifier key itself is pressed too, so look at the presses that carry it.
        let with_command = downs.iter().filter(|modifiers| modifiers.command).count();
        let without_command = downs.iter().filter(|modifiers| !modifiers.command).count();
        assert!(with_command >= 2, "cmd+z lost its modifier: {downs:?}");
        assert!(without_command >= 2, "tab picked up a modifier: {downs:?}");
    }

    #[test]
    fn a_row_of_keys_keeps_a_held_modifier_on_every_press() {
        let mut executor = executor();
        run(&mut executor, "hold shift").expect("hold");
        let before = executor.sink().events.len();
        run(&mut executor, "press down left x3").expect("row");
        let presses: Vec<&RecordedEvent> = executor.sink().events[before..].iter().collect();
        assert_eq!(presses.len(), 12);
        assert!(
            presses
                .iter()
                .all(|event| matches!(event, RecordedEvent::Key { modifiers, .. } if modifiers.shift))
        );
        assert!(executor.is_holding());
        run(&mut executor, "release").expect("release");
        assert!(!executor.is_holding());
    }

    #[test]
    fn a_row_of_keys_stops_at_the_first_press_that_fails() {
        // Each press is a key down and a key up, so key call 4 is the third press.
        let mut executor = flaky_executor(4);
        let command = parse_line("press down left x5").expect("valid command");
        assert!(matches!(executor.execute(&command), Err(InputError::EventCreation(_))));
        assert_eq!(key_events(&executor.sink().inner.events).len(), 4);
        assert_eq!(executor.sink().inner.paused, KEY_GAP * 2);
    }

    #[test]
    fn a_row_of_keys_with_an_unmapped_character_sends_nothing_before_it() {
        let mut executor = executor();
        assert_eq!(run(&mut executor, "press down é x2"), Err(InputError::UnmappedKey('é')));
        assert_eq!(key_events(&executor.sink().events).len(), 2);
    }

    #[test]
    fn empty_drag_path_is_a_no_op() {
        let mut executor = executor();
        let command = Command::Drag { button: MouseButton::Left, path: Vec::new() };
        executor.execute(&command).expect("drag");
        assert!(executor.sink().events.is_empty());
    }

    /// A sink that can fail individual mouse, key or pointer-position calls by zero-based index.
    #[derive(Debug)]
    struct FaultySink {
        inner: RecordingSink,
        mouse_calls: usize,
        fail_mouse_at: Option<usize>,
        key_calls: usize,
        fail_key_at: Option<usize>,
        pointer_calls: usize,
        fail_pointer_at: Option<usize>,
    }

    impl FaultySink {
        fn new() -> Self {
            Self {
                inner: RecordingSink::starting_at(ScreenPoint { x: 10.0, y: 10.0 }),
                mouse_calls: 0,
                fail_mouse_at: None,
                key_calls: 0,
                fail_key_at: None,
                pointer_calls: 0,
                fail_pointer_at: None,
            }
        }
    }

    impl EventSink for FaultySink {
        fn pointer_position(&mut self) -> Result<ScreenPoint, InputError> {
            let call = self.pointer_calls;
            self.pointer_calls += 1;
            if self.fail_pointer_at == Some(call) {
                return Err(InputError::PointerUnavailable);
            }
            self.inner.pointer_position()
        }

        fn mouse(
            &mut self,
            action: MouseAction,
            button: MouseButton,
            at: ScreenPoint,
            click_count: u8,
            modifiers: Modifiers,
        ) -> Result<(), InputError> {
            let call = self.mouse_calls;
            self.mouse_calls += 1;
            if self.fail_mouse_at == Some(call) {
                return Err(InputError::EventCreation("a mouse event"));
            }
            self.inner.mouse(action, button, at, click_count, modifiers)
        }

        fn key(&mut self, keycode: u16, is_down: bool, modifiers: Modifiers) -> Result<(), InputError> {
            let call = self.key_calls;
            self.key_calls += 1;
            if self.fail_key_at == Some(call) {
                return Err(InputError::EventCreation("a keyboard event"));
            }
            self.inner.key(keycode, is_down, modifiers)
        }

        fn type_character(&mut self, character: char) -> Result<(), InputError> {
            self.inner.type_character(character)
        }

        fn scroll(&mut self, dy: i32, dx: i32, modifiers: Modifiers) -> Result<(), InputError> {
            self.inner.scroll(dy, dx, modifiers)
        }

        fn pause(&mut self, duration: Duration) {
            self.inner.pause(duration);
        }
    }

    fn faulty_executor(sink: FaultySink) -> Executor<FaultySink> {
        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 0.5,
            width: 2000.0,
            height: 1200.0,
        };
        Executor::new(sink, geometry, ExecutorConfig::default())
    }

    #[test]
    fn failed_button_up_in_click_is_retried_by_release() {
        let mut sink = FaultySink::new();
        sink.fail_mouse_at = Some(1);
        let mut executor = faulty_executor(sink);
        let result = executor.execute(&parse_line("click right double").expect("valid"));
        assert_eq!(result, Err(InputError::EventCreation("a mouse event")));
        assert!(executor.is_button_held());
        assert!(executor.is_holding());
        assert_eq!(executor.sink().inner.events.len(), 1, "second click must not start while held");

        executor.release_all().expect("release recovers");
        assert!(!executor.is_button_held());
        assert!(!executor.is_holding());
        assert_eq!(
            executor.sink().inner.events,
            vec![
                RecordedEvent::Mouse {
                    action: MouseAction::Down,
                    button: MouseButton::Right,
                    at: ScreenPoint { x: 10.0, y: 10.0 },
                    click_count: 1,
                    modifiers: Modifiers::default(),
                },
                RecordedEvent::Mouse {
                    action: MouseAction::Up,
                    button: MouseButton::Right,
                    at: ScreenPoint { x: 10.0, y: 10.0 },
                    click_count: 1,
                    modifiers: Modifiers::default(),
                },
            ]
        );

        // A failed button-down must not mark the button held.
        let mut down_fail = FaultySink::new();
        down_fail.fail_mouse_at = Some(0);
        let mut executor = faulty_executor(down_fail);
        assert!(executor.execute(&parse_line("click").expect("valid")).is_err());
        assert!(!executor.is_holding());
    }

    #[test]
    fn failed_release_at_end_of_drag_is_retried_by_release_all() {
        // pointer_position call 0 is glide_to(start); call 1 is reading the end point for release.
        let mut sink = FaultySink::new();
        sink.fail_pointer_at = Some(1);
        let mut executor = faulty_executor(sink);
        assert_eq!(
            executor.execute(&parse_line("drag 20,20 20,20").expect("valid")),
            Err(InputError::PointerUnavailable)
        );
        assert!(executor.is_button_held());
        executor.release_all().expect("release recovers");
        assert!(!executor.is_button_held());
        assert_eq!(
            executor
                .sink()
                .inner
                .events
                .iter()
                .filter(|event| matches!(event, RecordedEvent::Mouse { action: MouseAction::Up, .. }))
                .count(),
            1
        );

        // MouseAction::Up failing directly also leaves the button tracked.
        let mut probe = FaultySink::new();
        probe.inner = RecordingSink::starting_at(ScreenPoint { x: 10.0, y: 10.0 });
        let mut baseline = faulty_executor(probe);
        baseline.execute(&parse_line("drag 20,20 20,20").expect("valid")).expect("baseline");
        let up_index = baseline.sink().mouse_calls - 1;

        let mut up_fail = FaultySink::new();
        up_fail.fail_mouse_at = Some(up_index);
        let mut executor = faulty_executor(up_fail);
        assert_eq!(
            executor.execute(&parse_line("drag 20,20 20,20").expect("valid")),
            Err(InputError::EventCreation("a mouse event"))
        );
        assert!(executor.is_button_held());
        executor.release_all().expect("release recovers");
        assert!(!executor.is_button_held());
        assert_eq!(
            executor
                .sink()
                .inner
                .events
                .iter()
                .filter(|event| matches!(event, RecordedEvent::Mouse { action: MouseAction::Up, .. }))
                .count(),
            1
        );
    }

    #[test]
    fn failed_key_up_while_typing_newline_or_tab_is_retried_by_release() {
        for (text, keycode) in [("\n", keymap::RETURN), ("\t", keymap::TAB)] {
            let mut executor = flaky_executor(1);
            assert_eq!(
                executor.execute(&Command::Text(text.to_owned())),
                Err(InputError::EventCreation("a keyboard event"))
            );
            assert!(executor.is_holding());
            executor.release_all().expect("release recovers");
            assert!(!executor.is_holding());
            assert_eq!(key_events(&executor.sink().inner.events), vec![(keycode, true), (keycode, false)]);
        }

        // Key-down failure leaves nothing held.
        let mut executor = flaky_executor(0);
        assert!(executor.execute(&Command::Text("\n".to_owned())).is_err());
        assert!(!executor.is_holding());
    }

    #[test]
    fn release_all_keeps_only_the_inputs_that_failed_to_release() {
        // Hold two keys (a, b), two modifiers (shift, cmd) and a button.
        let mut sink = FaultySink::new();
        // Press calls: 0=a down, 1=b down, 2=shift down, 3=cmd down.
        // First release_all calls (reverse order): 4=b up (FAIL), 5=a up, 6=cmd up, 7=shift up.
        sink.fail_key_at = Some(4);
        // Pointer calls: 0=hold left, 1=first release_all (FAIL).
        sink.fail_pointer_at = Some(1);
        let mut executor = faulty_executor(sink);
        executor.execute(&parse_line("hold a").expect("valid")).expect("hold a");
        executor.execute(&parse_line("hold b").expect("valid")).expect("hold b");
        executor.execute(&parse_line("hold cmd+shift").expect("valid")).expect("hold mods");
        executor.execute(&parse_line("hold left").expect("valid")).expect("hold left");

        assert_eq!(executor.release_all(), Err(InputError::EventCreation("a keyboard event")));
        assert!(executor.is_holding());
        assert!(executor.is_button_held());

        let before_retry = executor.sink().inner.events.len();
        executor.release_all().expect("retry lifts remaining inputs");
        assert!(!executor.is_holding());
        assert!(!executor.is_button_held());
        let retry_events = &executor.sink().inner.events[before_retry..];
        assert_eq!(
            retry_events,
            &[
                RecordedEvent::Key { keycode: 0x0B, is_down: false, modifiers: Modifiers::default() },
                RecordedEvent::Mouse {
                    action: MouseAction::Up,
                    button: MouseButton::Left,
                    at: ScreenPoint { x: 10.0, y: 10.0 },
                    click_count: 1,
                    modifiers: Modifiers::default(),
                },
            ]
        );
    }

    #[test]
    fn release_all_keeps_a_modifier_that_failed_to_release_and_retries_it_alone() {
        // 0=shift down, 1=cmd down; release_all: 2=cmd up (FAIL), 3=shift up.
        let mut executor = flaky_executor(2);
        executor.execute(&parse_line("hold cmd+shift").expect("valid")).expect("hold");
        assert_eq!(executor.release_all(), Err(InputError::EventCreation("a keyboard event")));
        assert!(executor.is_holding());

        let before_retry = executor.sink().inner.events.len();
        executor.release_all().expect("retry lifts command");
        assert!(!executor.is_holding());
        assert_eq!(key_events(&executor.sink().inner.events[before_retry..]), vec![(keymap::COMMAND, false)]);
    }

    #[test]
    fn release_all_retries_multiple_failed_keys_in_reverse_press_order() {
        struct FailKeyRange {
            inner: RecordingSink,
            calls: usize,
            fail: std::ops::Range<usize>,
        }

        impl EventSink for FailKeyRange {
            fn pointer_position(&mut self) -> Result<ScreenPoint, InputError> {
                self.inner.pointer_position()
            }

            fn mouse(
                &mut self,
                action: MouseAction,
                button: MouseButton,
                at: ScreenPoint,
                click_count: u8,
                modifiers: Modifiers,
            ) -> Result<(), InputError> {
                self.inner.mouse(action, button, at, click_count, modifiers)
            }

            fn key(&mut self, keycode: u16, is_down: bool, modifiers: Modifiers) -> Result<(), InputError> {
                let call = self.calls;
                self.calls += 1;
                if self.fail.contains(&call) {
                    return Err(InputError::EventCreation("a keyboard event"));
                }
                self.inner.key(keycode, is_down, modifiers)
            }

            fn type_character(&mut self, character: char) -> Result<(), InputError> {
                self.inner.type_character(character)
            }

            fn scroll(&mut self, dy: i32, dx: i32, modifiers: Modifiers) -> Result<(), InputError> {
                self.inner.scroll(dy, dx, modifiers)
            }

            fn pause(&mut self, duration: Duration) {
                self.inner.pause(duration);
            }
        }

        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 1.0,
            width: 100.0,
            height: 100.0,
        };
        // 0=a down, 1=b down; 2=b up (FAIL), 3=a up (FAIL).
        let sink = FailKeyRange {
            inner: RecordingSink::starting_at(ScreenPoint { x: 0.0, y: 0.0 }),
            calls: 0,
            fail: 2..4,
        };
        let mut executor = Executor::new(sink, geometry, ExecutorConfig::default());
        executor.execute(&parse_line("hold a").expect("valid")).expect("hold a");
        executor.execute(&parse_line("hold b").expect("valid")).expect("hold b");
        assert_eq!(executor.release_all(), Err(InputError::EventCreation("a keyboard event")));
        assert!(executor.is_holding());

        let before_retry = executor.sink().inner.events.len();
        executor.release_all().expect("retry succeeds");
        assert!(!executor.is_holding());
        assert_eq!(
            key_events(&executor.sink().inner.events[before_retry..]),
            vec![(0x0B, false), (0x00, false)]
        );
    }

    /// A sink that sets the executor's cancel flag on a chosen zero-based `pause` call.
    struct CancellingSink {
        inner: RecordingSink,
        cancel: Option<Arc<AtomicBool>>,
        cancel_on_pause: usize,
        pauses: usize,
    }

    impl CancellingSink {
        fn on_pause(cancel_on_pause: usize) -> Self {
            Self {
                inner: RecordingSink::starting_at(ScreenPoint { x: 10.0, y: 10.0 }),
                cancel: None,
                cancel_on_pause,
                pauses: 0,
            }
        }
    }

    impl EventSink for CancellingSink {
        fn pointer_position(&mut self) -> Result<ScreenPoint, InputError> {
            self.inner.pointer_position()
        }

        fn mouse(
            &mut self,
            action: MouseAction,
            button: MouseButton,
            at: ScreenPoint,
            click_count: u8,
            modifiers: Modifiers,
        ) -> Result<(), InputError> {
            self.inner.mouse(action, button, at, click_count, modifiers)
        }

        fn key(&mut self, keycode: u16, is_down: bool, modifiers: Modifiers) -> Result<(), InputError> {
            self.inner.key(keycode, is_down, modifiers)
        }

        fn type_character(&mut self, character: char) -> Result<(), InputError> {
            self.inner.type_character(character)
        }

        fn scroll(&mut self, dy: i32, dx: i32, modifiers: Modifiers) -> Result<(), InputError> {
            self.inner.scroll(dy, dx, modifiers)
        }

        fn pause(&mut self, duration: Duration) {
            if self.pauses == self.cancel_on_pause
                && let Some(cancel) = &self.cancel
            {
                cancel.store(true, Ordering::Relaxed);
            }
            self.pauses += 1;
            self.inner.pause(duration);
        }
    }

    fn cancelling_executor(cancel_on_pause: usize) -> Executor<CancellingSink> {
        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 0.5,
            width: 2000.0,
            height: 1200.0,
        };
        let mut executor =
            Executor::new(CancellingSink::on_pause(cancel_on_pause), geometry, ExecutorConfig::default());
        let flag = executor.cancel_flag();
        executor.sink.cancel = Some(flag);
        executor
    }

    fn mouse_actions(events: &[RecordedEvent]) -> Vec<(MouseAction, u8)> {
        events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Mouse { action, click_count, .. } => Some((*action, *click_count)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn cancelling_during_click_hold_lifts_the_button_and_skips_later_clicks() {
        // Pause 0 is CLICK_HOLD inside the first click.
        let mut executor = cancelling_executor(0);
        let result = executor.execute(&parse_line("click triple").expect("valid"));
        assert_eq!(result, Err(InputError::Cancelled));
        assert!(!executor.is_holding(), "the pressed button must still be lifted");
        assert_eq!(
            mouse_actions(&executor.sink().inner.events),
            vec![(MouseAction::Down, 1), (MouseAction::Up, 1)]
        );
    }

    #[test]
    fn cancelling_between_clicks_stops_before_the_next_press() {
        // Pause 0 is CLICK_HOLD; pause 1 is the first slice of MULTI_CLICK_GAP.
        let mut executor = cancelling_executor(1);
        let result = executor.execute(&parse_line("click double").expect("valid"));
        assert_eq!(result, Err(InputError::Cancelled));
        assert!(!executor.is_holding());
        assert_eq!(
            mouse_actions(&executor.sink().inner.events),
            vec![(MouseAction::Down, 1), (MouseAction::Up, 1)]
        );
    }

    #[test]
    fn cancelling_during_the_final_glide_pause_never_presses_the_button() {
        for command in ["click 1000,600", "drag 1000,600 1200,600"] {
            let mut probe = executor();
            run(&mut probe, "move 1000,600").expect("move");
            let glide_pauses = mouse_events(&probe).len();
            assert!(glide_pauses > 1, "expected a multi-step glide");

            let mut executor = cancelling_executor(glide_pauses - 1);
            let result = executor.execute(&parse_line(command).expect("valid"));
            assert_eq!(result, Err(InputError::Cancelled), "{command}");
            assert!(!executor.is_holding(), "{command}");
            assert!(
                mouse_actions(&executor.sink().inner.events)
                    .iter()
                    .all(|(action, _)| *action == MouseAction::Move),
                "{command}: unexpected button press after cancel"
            );
        }
    }

    #[test]
    fn cancelling_during_sleep_returns_cancelled_early() {
        let mut executor = cancelling_executor(0);
        let result = executor.execute(&parse_line("sleep 200").expect("valid"));
        assert_eq!(result, Err(InputError::Cancelled));
        assert_eq!(executor.sink().inner.paused, PAUSE_SLICE);
    }
}
