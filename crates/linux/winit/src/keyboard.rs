use smithay_client_toolkit::seat::keyboard::Keysym;
use smol_str::SmolStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct ModifiersState(u8);

impl ModifiersState {
    pub const SHIFT: ModifiersState = ModifiersState(1);
    pub const CONTROL: ModifiersState = ModifiersState(2);
    pub const ALT: ModifiersState = ModifiersState(4);
    pub const SUPER: ModifiersState = ModifiersState(8);

    pub fn contains(self, o: ModifiersState) -> bool {
        self.0 & o.0 == o.0
    }
    pub fn shift_key(self) -> bool {
        self.contains(Self::SHIFT)
    }
    pub fn control_key(self) -> bool {
        self.contains(Self::CONTROL)
    }
    pub fn alt_key(self) -> bool {
        self.contains(Self::ALT)
    }
    pub fn super_key(self) -> bool {
        self.contains(Self::SUPER)
    }
    pub(crate) fn of(shift: bool, ctrl: bool, alt: bool, sup: bool) -> ModifiersState {
        ModifiersState(shift as u8 | (ctrl as u8) << 1 | (alt as u8) << 2 | (sup as u8) << 3)
    }
}

impl std::ops::BitOr for ModifiersState {
    type Output = ModifiersState;
    fn bitor(self, o: ModifiersState) -> ModifiersState {
        ModifiersState(self.0 | o.0)
    }
}

/// The named keys Lucent reads; any other is `Unidentified`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NamedKey {
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    Backspace,
    Delete,
    End,
    Enter,
    Escape,
    Home,
    PageDown,
    PageUp,
    Space,
    Tab,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Named(NamedKey),
    Character(SmolStr),
    Unidentified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyCode {
    ArrowLeft,
    ArrowRight,
    Backspace,
    Delete,
    KeyA,
    KeyC,
    KeyV,
    KeyX,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhysicalKey {
    Code(KeyCode),
    Unidentified(u32),
}

pub(crate) fn logical(sym: Keysym, utf8: Option<&str>) -> Key {
    let named = match sym {
        Keysym::Down | Keysym::KP_Down => NamedKey::ArrowDown,
        Keysym::Left | Keysym::KP_Left => NamedKey::ArrowLeft,
        Keysym::Right | Keysym::KP_Right => NamedKey::ArrowRight,
        Keysym::Up | Keysym::KP_Up => NamedKey::ArrowUp,
        Keysym::BackSpace => NamedKey::Backspace,
        Keysym::Delete | Keysym::KP_Delete => NamedKey::Delete,
        Keysym::End | Keysym::KP_End => NamedKey::End,
        Keysym::Return | Keysym::KP_Enter => NamedKey::Enter,
        Keysym::Escape => NamedKey::Escape,
        Keysym::Home | Keysym::KP_Home => NamedKey::Home,
        Keysym::Page_Down | Keysym::KP_Page_Down => NamedKey::PageDown,
        Keysym::Page_Up | Keysym::KP_Page_Up => NamedKey::PageUp,
        Keysym::space => return Key::Character(" ".into()),
        Keysym::Tab | Keysym::ISO_Left_Tab => NamedKey::Tab,
        _ => {
            // Ctrl turns « a » into a control character: the letter itself is what the callers compare.
            let c = utf8.filter(|t| !t.chars().any(char::is_control)).map(SmolStr::from).or_else(|| sym.key_char().map(|c| SmolStr::from(c.to_string())));
            return c.map_or(Key::Unidentified, Key::Character);
        }
    };
    Key::Named(named)
}

/// The key a Ctrl shortcut means: the letter it types on a Latin layout (AZERTY's A is where QWERTY has Q), its place on
/// the others.
pub(crate) fn physical(sym: Keysym, raw: u32) -> PhysicalKey {
    let letter = match sym.key_char().map(|c| c.to_ascii_lowercase()) {
        Some('a') => Some(KeyCode::KeyA),
        Some('c') => Some(KeyCode::KeyC),
        Some('v') => Some(KeyCode::KeyV),
        Some('x') => Some(KeyCode::KeyX),
        Some(c) if c.is_ascii_alphanumeric() => return PhysicalKey::Unidentified(raw),
        _ => None,
    };
    let code = letter.or(match raw {
        30 => Some(KeyCode::KeyA),
        46 => Some(KeyCode::KeyC),
        47 => Some(KeyCode::KeyV),
        45 => Some(KeyCode::KeyX),
        105 => Some(KeyCode::ArrowLeft),
        106 => Some(KeyCode::ArrowRight),
        14 => Some(KeyCode::Backspace),
        111 => Some(KeyCode::Delete),
        _ => None,
    });
    code.map_or(PhysicalKey::Unidentified(raw), PhysicalKey::Code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_a_follows_the_letter_on_azerty_and_the_place_on_cyrillic() {
        // AZERTY: the key at QWERTY's Q (16) types « a », the one at A (30) types « q ».
        assert_eq!(physical(Keysym::a, 16), PhysicalKey::Code(KeyCode::KeyA));
        assert_eq!(physical(Keysym::q, 30), PhysicalKey::Unidentified(30));
        assert_eq!(physical(Keysym::Cyrillic_ef, 30), PhysicalKey::Code(KeyCode::KeyA));
        assert_eq!(logical(Keysym::a, Some("\u{1}")), Key::Character("a".into()));
        assert_eq!(logical(Keysym::ISO_Left_Tab, None), Key::Named(NamedKey::Tab));
    }
}
