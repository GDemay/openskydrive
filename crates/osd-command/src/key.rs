//! Keys and key chords.

/// Modifier keys that can accompany a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// The Command key.
    pub command: bool,
    /// The Shift key.
    pub shift: bool,
    /// The Option (Alt) key.
    pub option: bool,
    /// The Control key.
    pub control: bool,
    /// The Fn key.
    pub function: bool,
}

impl Modifiers {
    /// True when no modifier is set.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Sets the modifier named by `token`. Returns false if `token` is not a modifier name.
    fn set(&mut self, token: &str) -> bool {
        match token {
            "cmd" | "command" | "meta" | "super" => self.command = true,
            "shift" => self.shift = true,
            "opt" | "option" | "alt" => self.option = true,
            "ctrl" | "control" => self.control = true,
            "fn" | "function" => self.function = true,
            _ => return false,
        }
        true
    }
}

/// A key that has a name instead of a printable character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NamedKey {
    /// Return / Enter.
    Return,
    /// Tab.
    Tab,
    /// Space bar.
    Space,
    /// Backspace (labelled Delete on Mac keyboards).
    Delete,
    /// Forward delete.
    ForwardDelete,
    /// Escape.
    Escape,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// A function key, F1 to F20.
    F(u8),
}

impl NamedKey {
    fn parse(token: &str) -> Option<Self> {
        let key = match token {
            "return" | "enter" => Self::Return,
            "tab" => Self::Tab,
            "space" => Self::Space,
            "delete" | "backspace" => Self::Delete,
            "forwarddelete" | "del" => Self::ForwardDelete,
            "escape" | "esc" => Self::Escape,
            "left" => Self::Left,
            "right" => Self::Right,
            "up" => Self::Up,
            "down" => Self::Down,
            "home" => Self::Home,
            "end" => Self::End,
            "pageup" => Self::PageUp,
            "pagedown" => Self::PageDown,
            _ => {
                let number: u8 = token.strip_prefix('f')?.parse().ok()?;
                if !(1..=20).contains(&number) {
                    return None;
                }
                Self::F(number)
            }
        };
        Some(key)
    }
}

/// The non-modifier part of a chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// A printable character, stored in lower case.
    Char(char),
    /// A named key.
    Named(NamedKey),
}

/// A key together with its modifiers, such as `cmd+shift+s`.
///
/// `key` is `None` for a chord made only of modifiers, which is valid for `hold`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyChord {
    /// The modifiers held with the key.
    pub modifiers: Modifiers,
    /// The key itself, if any.
    pub key: Option<Key>,
}

impl KeyChord {
    /// Parses a chord such as `a`, `return`, `cmd+c` or `ctrl+shift+f5`.
    ///
    /// Returns `None` when the text is not a valid chord. The plus key is written `plus`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut modifiers = Modifiers::default();
        let mut key = None;
        for raw in text.split('+') {
            let token = raw.trim().to_lowercase();
            if token.is_empty() || key.is_some() {
                // An empty part, or anything after the key, makes the chord invalid.
                return None;
            }
            if modifiers.set(&token) {
                continue;
            }
            key = Some(Self::parse_key(&token)?);
        }
        if key.is_none() && modifiers.is_empty() {
            return None;
        }
        Some(Self { modifiers, key })
    }

    fn parse_key(token: &str) -> Option<Key> {
        if token == "plus" {
            return Some(Key::Char('+'));
        }
        if let Some(named) = NamedKey::parse(token) {
            return Some(Key::Named(named));
        }
        let mut characters = token.chars();
        let first = characters.next()?;
        if characters.next().is_some() || first.is_control() {
            return None;
        }
        Some(Key::Char(first))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_named_keys() {
        assert_eq!(KeyChord::parse("a").and_then(|chord| chord.key), Some(Key::Char('a')));
        assert_eq!(KeyChord::parse("Enter").and_then(|chord| chord.key), Some(Key::Named(NamedKey::Return)));
        assert_eq!(KeyChord::parse("f12").and_then(|chord| chord.key), Some(Key::Named(NamedKey::F(12))));
        assert_eq!(KeyChord::parse("f").and_then(|chord| chord.key), Some(Key::Char('f')));
    }

    #[test]
    fn parses_chords() {
        let chord = KeyChord::parse("cmd+Shift+s").expect("valid chord");
        assert!(chord.modifiers.command && chord.modifiers.shift);
        assert!(!chord.modifiers.option && !chord.modifiers.control);
        assert_eq!(chord.key, Some(Key::Char('s')));
        assert_eq!(KeyChord::parse("cmd+plus").and_then(|chord| chord.key), Some(Key::Char('+')));
    }

    #[test]
    fn allows_modifier_only_chords() {
        let chord = KeyChord::parse("shift").expect("valid chord");
        assert!(chord.modifiers.shift);
        assert_eq!(chord.key, None);
    }

    #[test]
    fn rejects_invalid_chords() {
        assert_eq!(KeyChord::parse(""), None);
        assert_eq!(KeyChord::parse("cmd+"), None);
        assert_eq!(KeyChord::parse("a+b"), None);
        assert_eq!(KeyChord::parse("a+cmd"), None);
        assert_eq!(KeyChord::parse("f99"), None);
        assert_eq!(KeyChord::parse("hello"), None);
    }
}
