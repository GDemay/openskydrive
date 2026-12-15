//! Key → macOS virtual keycode mapping for the US ANSI layout.
//!
//! Only shortcuts go through this table; free text is typed as Unicode and does not depend on
//! the keyboard layout.

use osd_command::{Key, Modifiers, NamedKey};

/// A virtual keycode plus whether Shift is needed to produce the character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyStroke {
    pub keycode: u16,
    pub needs_shift: bool,
}

/// Keycodes of the modifier keys themselves, used when a modifier is held on its own.
pub(crate) const COMMAND: u16 = 0x37;
pub(crate) const SHIFT: u16 = 0x38;
pub(crate) const OPTION: u16 = 0x3A;
pub(crate) const CONTROL: u16 = 0x3B;
pub(crate) const FUNCTION: u16 = 0x3F;

pub(crate) const RETURN: u16 = 0x24;
pub(crate) const TAB: u16 = 0x30;

/// Unshifted characters on the US ANSI layout and their keycodes.
const PLAIN: &[(char, u16)] = &[
    ('a', 0x00),
    ('s', 0x01),
    ('d', 0x02),
    ('f', 0x03),
    ('h', 0x04),
    ('g', 0x05),
    ('z', 0x06),
    ('x', 0x07),
    ('c', 0x08),
    ('v', 0x09),
    ('b', 0x0B),
    ('q', 0x0C),
    ('w', 0x0D),
    ('e', 0x0E),
    ('r', 0x0F),
    ('y', 0x10),
    ('t', 0x11),
    ('1', 0x12),
    ('2', 0x13),
    ('3', 0x14),
    ('4', 0x15),
    ('6', 0x16),
    ('5', 0x17),
    ('=', 0x18),
    ('9', 0x19),
    ('7', 0x1A),
    ('-', 0x1B),
    ('8', 0x1C),
    ('0', 0x1D),
    (']', 0x1E),
    ('o', 0x1F),
    ('u', 0x20),
    ('[', 0x21),
    ('i', 0x22),
    ('p', 0x23),
    ('l', 0x25),
    ('j', 0x26),
    ('\'', 0x27),
    ('k', 0x28),
    (';', 0x29),
    ('\\', 0x2A),
    (',', 0x2B),
    ('/', 0x2C),
    ('n', 0x2D),
    ('m', 0x2E),
    ('.', 0x2F),
    ('`', 0x32),
    (' ', 0x31),
];

/// Shifted characters and the unshifted character on the same key.
const SHIFTED: &[(char, char)] = &[
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
    ('~', '`'),
];

fn plain_keycode(character: char) -> Option<u16> {
    PLAIN.iter().find(|(candidate, _)| *candidate == character).map(|(_, keycode)| *keycode)
}

/// Looks up the keystroke that produces `character`, if it has a key.
pub(crate) fn stroke_for_char(character: char) -> Option<KeyStroke> {
    let lower = character.to_ascii_lowercase();
    if let Some(keycode) = plain_keycode(lower) {
        return Some(KeyStroke { keycode, needs_shift: character.is_ascii_uppercase() });
    }
    let (_, base) = SHIFTED.iter().find(|(shifted, _)| *shifted == character)?;
    plain_keycode(*base).map(|keycode| KeyStroke { keycode, needs_shift: true })
}

/// Keycode for a named key.
pub(crate) fn keycode_for_named(key: NamedKey) -> Option<u16> {
    const FUNCTION_KEYS: [u16; 20] = [
        0x7A, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6D, 0x67, 0x6F, 0x69, 0x6B, 0x71, 0x6A, 0x40,
        0x4F, 0x50, 0x5A,
    ];
    let keycode = match key {
        NamedKey::Return => RETURN,
        NamedKey::Tab => TAB,
        NamedKey::Space => 0x31,
        NamedKey::Delete => 0x33,
        NamedKey::ForwardDelete => 0x75,
        NamedKey::Escape => 0x35,
        NamedKey::Left => 0x7B,
        NamedKey::Right => 0x7C,
        NamedKey::Down => 0x7D,
        NamedKey::Up => 0x7E,
        NamedKey::Home => 0x73,
        NamedKey::End => 0x77,
        NamedKey::PageUp => 0x74,
        NamedKey::PageDown => 0x79,
        NamedKey::F(number) => *FUNCTION_KEYS.get(usize::from(number).checked_sub(1)?)?,
    };
    Some(keycode)
}

/// Looks up the keystroke for a chord's key.
pub(crate) fn stroke_for_key(key: Key) -> Option<KeyStroke> {
    match key {
        Key::Char(character) => stroke_for_char(character),
        Key::Named(named) => {
            keycode_for_named(named).map(|keycode| KeyStroke { keycode, needs_shift: false })
        }
    }
}

/// Each modifier set in `modifiers`, as its keycode and a single-modifier value, in press order.
pub(crate) fn modifier_parts(modifiers: Modifiers) -> Vec<(u16, Modifiers)> {
    let none = Modifiers::default();
    [
        (modifiers.control, CONTROL, Modifiers { control: true, ..none }),
        (modifiers.option, OPTION, Modifiers { option: true, ..none }),
        (modifiers.shift, SHIFT, Modifiers { shift: true, ..none }),
        (modifiers.command, COMMAND, Modifiers { command: true, ..none }),
        (modifiers.function, FUNCTION, Modifiers { function: true, ..none }),
    ]
    .into_iter()
    .filter_map(|(is_set, keycode, single)| is_set.then_some((keycode, single)))
    .collect()
}

/// Keycodes of the modifier keys set in `modifiers`, in press order.
pub(crate) fn modifier_keycodes(modifiers: Modifiers) -> Vec<u16> {
    modifier_parts(modifiers).into_iter().map(|(keycode, _)| keycode).collect()
}

/// Named system shortcuts and their default macOS key chords.
///
/// These are the factory defaults. A user who rebinds one in System Settings will get the
/// wrong key until the live bindings are read from the system.
const HOTKEYS: &[(&str, &str)] = &[
    ("spotlight", "cmd+space"),
    ("spotlight_window", "opt+cmd+space"),
    ("app_switcher", "cmd+tab"),
    ("mission_control", "ctrl+up"),
    ("application_windows", "ctrl+down"),
    ("show_desktop", "f11"),
    ("space_left", "ctrl+left"),
    ("space_right", "ctrl+right"),
    ("character_viewer", "ctrl+cmd+space"),
    ("look_up_word", "ctrl+cmd+d"),
    ("next_input_source", "ctrl+opt+space"),
    ("previous_input_source", "ctrl+space"),
    ("screenshot", "shift+cmd+3"),
    ("screenshot_to_clipboard", "ctrl+shift+cmd+3"),
    ("screenshot_region", "shift+cmd+4"),
    ("screenshot_region_to_clipboard", "ctrl+shift+cmd+4"),
    ("focus_menu_bar", "ctrl+f2"),
    ("focus_dock", "ctrl+f3"),
    ("focus_application_window", "ctrl+f4"),
    ("focus_toolbar", "ctrl+f5"),
    ("focus_floating_window", "ctrl+f6"),
    ("focus_status_items", "ctrl+f8"),
    ("focus_next_window", "cmd+`"),
    ("toggle_dock_autohide", "opt+cmd+d"),
    ("help", "shift+cmd+/"),
];

/// The default key chord for a named system shortcut.
pub(crate) fn hotkey_chord(name: &str) -> Option<&'static str> {
    HOTKEYS.iter().find(|(known, _)| *known == name).map(|(_, chord)| *chord)
}

#[cfg(test)]
mod tests {
    use super::*;
    use osd_command::KeyChord;

    #[test]
    fn maps_letters_digits_and_symbols() {
        assert_eq!(stroke_for_char('a'), Some(KeyStroke { keycode: 0x00, needs_shift: false }));
        assert_eq!(stroke_for_char('A'), Some(KeyStroke { keycode: 0x00, needs_shift: true }));
        assert_eq!(stroke_for_char('5'), Some(KeyStroke { keycode: 0x17, needs_shift: false }));
        assert_eq!(stroke_for_char('?'), Some(KeyStroke { keycode: 0x2C, needs_shift: true }));
        assert_eq!(stroke_for_char('é'), None);
    }

    #[test]
    fn table_has_no_duplicate_keycodes() {
        let mut keycodes: Vec<u16> = PLAIN.iter().map(|(_, keycode)| *keycode).collect();
        keycodes.sort_unstable();
        let before = keycodes.len();
        keycodes.dedup();
        assert_eq!(before, keycodes.len());
    }

    #[test]
    fn maps_named_keys() {
        assert_eq!(keycode_for_named(NamedKey::Return), Some(0x24));
        assert_eq!(keycode_for_named(NamedKey::F(1)), Some(0x7A));
        assert_eq!(keycode_for_named(NamedKey::F(20)), Some(0x5A));
        assert_eq!(keycode_for_named(NamedKey::F(0)), None);
        assert_eq!(keycode_for_named(NamedKey::F(21)), None);
    }

    #[test]
    fn every_hotkey_is_a_valid_chord() {
        for name in [
            "spotlight",
            "mission_control",
            "application_windows",
            "show_desktop",
            "character_viewer",
            "screenshot_region_to_clipboard",
            "app_switcher",
        ] {
            let chord = hotkey_chord(name).and_then(KeyChord::parse).expect(name);
            assert!(chord.key.and_then(stroke_for_key).is_some(), "{name}");
        }
        assert_eq!(hotkey_chord("teleport"), None);
    }

    #[test]
    fn orders_modifier_keycodes() {
        let modifiers = Modifiers { command: true, shift: true, ..Modifiers::default() };
        assert_eq!(modifier_keycodes(modifiers), vec![SHIFT, COMMAND]);
    }

    #[test]
    fn every_hotkey_chord_parses_and_maps_to_a_key() {
        for (name, chord) in HOTKEYS {
            let parsed = KeyChord::parse(chord).unwrap_or_else(|| panic!("{name}: {chord} does not parse"));
            let key = parsed.key.unwrap_or_else(|| panic!("{name}: {chord} has no key"));
            assert!(stroke_for_key(key).is_some(), "{name}: {chord} has no keycode");
        }
    }
}
