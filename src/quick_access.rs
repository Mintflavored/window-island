use winreg::{enums::HKEY_CURRENT_USER, RegKey};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Music,
    Volume,
    Brightness,
    Mixer,
    Windows,
    Lyrics,
    Spotify,
    Search,
    AudioDevices,
    Timer,
    Notifications,
    Codex,
    Claude,
    Clipboard,
    Files,
    ScreenText,
    ScreenTranslate,
    ScreenMirror,
}
impl Shortcut {
    pub const ALL: [Self; 18] = [
        Self::Search,
        Self::AudioDevices,
        Self::Timer,
        Self::Notifications,
        Self::Codex,
        Self::Claude,
        Self::Clipboard,
        Self::Files,
        Self::Music,
        Self::Volume,
        Self::Brightness,
        Self::Mixer,
        Self::Windows,
        Self::Lyrics,
        Self::Spotify,
        Self::ScreenText,
        Self::ScreenTranslate,
        Self::ScreenMirror,
    ];
    pub fn mask(self) -> u32 {
        1 << self as u32
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Music => "Музыка",
            Self::Volume => "Громкость",
            Self::Brightness => "Яркость",
            Self::Mixer => "Микшер",
            Self::Windows => "Окна",
            Self::Lyrics => "Текст песни",
            Self::Spotify => "Spotify",
            Self::Search => "Поиск",
            Self::AudioDevices => "Аудиоустройства",
            Self::Timer => "Таймер",
            Self::Notifications => "Уведомления",
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::Clipboard => "Буфер",
            Self::Files => "Файлы",
            Self::ScreenText => "Текст с экрана",
            Self::ScreenTranslate => "Перевод с фото",
            Self::ScreenMirror => "Экран iPhone",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Shortcuts(u32, u32);
impl Shortcuts {
    #[cfg(test)]
    pub(crate) fn benchmark(mask: u32) -> Self {
        Self(mask, 0)
    }

    pub fn load() -> Self {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\WindowIsland")
            .ok();
        let old_defaults = default_utility_mask();
        let value = key
            .as_ref()
            .and_then(|key| key.get_value::<u32, _>("QuickAccessV3").ok())
            .unwrap_or_else(|| {
                key.as_ref()
                    .and_then(|key| key.get_value::<u32, _>("QuickAccessV2").ok())
                    .unwrap_or_else(|| {
                        key.as_ref()
                            .and_then(|key| key.get_value::<u32, _>("QuickAccess").ok())
                            .unwrap_or(0)
                            | old_defaults
                    })
                    | Shortcut::Timer.mask()
            });
        let hidden = key
            .as_ref()
            .and_then(|key| key.get_value::<u32, _>("HiddenFeatures").ok())
            .unwrap_or(0);
        Self(value, hidden)
    }
    pub fn has(self, shortcut: Shortcut) -> bool {
        self.0 & shortcut.mask() != 0
    }
    pub fn hidden(self, shortcut: Shortcut) -> bool {
        self.1 & shortcut.mask() != 0
    }
    pub fn toggle_hidden(&mut self, shortcut: Shortcut) -> bool {
        let updated = self.1 ^ shortcut.mask();
        if RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\WindowIsland")
            .and_then(|(key, _)| key.set_value("HiddenFeatures", &updated))
            .is_ok()
        {
            self.1 = updated;
            true
        } else {
            false
        }
    }
    pub fn toggle(&mut self, shortcut: Shortcut) -> bool {
        let updated = self.0 ^ shortcut.mask();
        if RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\WindowIsland")
            .and_then(|(key, _)| key.set_value("QuickAccessV3", &updated))
            .is_ok()
        {
            self.0 = updated;
            true
        } else {
            false
        }
    }
}

fn parse_order(value: &str) -> Vec<Shortcut> {
    let mut order = Vec::new();
    for bit in value.split(',').filter_map(|part| part.parse::<u32>().ok()) {
        if let Some(shortcut) = Shortcut::ALL.into_iter().find(|s| s.mask() == bit) {
            if !order.contains(&shortcut) { order.push(shortcut); }
        }
    }
    for shortcut in Shortcut::ALL {
        if !order.contains(&shortcut) { order.push(shortcut); }
    }
    order
}
pub fn load_order() -> Vec<Shortcut> {
    let value = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\WindowIsland").ok()
        .and_then(|key| key.get_value::<String, _>("ShortcutOrder").ok()).unwrap_or_default();
    parse_order(&value)
}
pub fn save_order(order: &[Shortcut]) -> bool {
    let value = order.iter().map(|shortcut| shortcut.mask().to_string()).collect::<Vec<_>>().join(",");
    RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\WindowIsland")
        .and_then(|(key, _)| key.set_value("ShortcutOrder", &value)).is_ok()
}

pub fn notifications_enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\WindowIsland")
        .ok()
        .and_then(|key| key.get_value::<u32, _>("NotificationsEnabled").ok())
        .unwrap_or(1)
        != 0
}
pub fn set_notifications_enabled(enabled: bool) -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\WindowIsland")
        .and_then(|(key, _)| key.set_value("NotificationsEnabled", &(enabled as u32)))
        .is_ok()
}

fn default_utility_mask() -> u32 {
    Shortcut::Search.mask() | Shortcut::AudioDevices.mask()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_order_keeps_unique_known_items_and_appends_new_ones() {
        let order = parse_order("2048,128,2048,999999,bad");
        assert_eq!(&order[..2], &[Shortcut::Codex, Shortcut::Search]);
        assert_eq!(order.len(), Shortcut::ALL.len());
        for shortcut in Shortcut::ALL {
            assert_eq!(order.iter().filter(|&&item| item == shortcut).count(), 1);
        }
        assert_eq!(parse_order(""), Shortcut::ALL);
    }
    #[test]
    fn visibility_is_independent_of_placement() {
        let shortcuts = Shortcuts(Shortcut::Music.mask(), Shortcut::Music.mask());
        assert!(shortcuts.has(Shortcut::Music));
        assert!(shortcuts.hidden(Shortcut::Music));
        assert!(!shortcuts.hidden(Shortcut::Timer));
    }
    #[test]
    fn assistant_shortcuts_do_not_change_existing_bit_assignments() {
        assert_eq!(Shortcut::Notifications.mask(), 1 << 10);
        assert_eq!(Shortcut::Codex.mask(), 1 << 11);
        assert_eq!(Shortcut::Claude.mask(), 1 << 12);
        assert_eq!(Shortcut::Files.mask(), 1 << 14);
        assert_eq!(Shortcut::ScreenTranslate.mask(), 1 << 16);
        assert_eq!(Shortcut::ScreenMirror.mask(), 1 << 17);
        let old = Shortcuts(Shortcut::Notifications.mask(), 0);
        assert!(old.has(Shortcut::Notifications));
        assert!(!old.has(Shortcut::Codex));
        assert!(!old.has(Shortcut::Claude));
    }
    #[test]
    fn existing_shortcut_bits_survive_migration() {
        let old = Shortcut::Music.mask() | Shortcut::Mixer.mask();
        let migrated = Shortcuts(old | default_utility_mask(), 0);
        assert!(migrated.has(Shortcut::Music) && migrated.has(Shortcut::Mixer));
        assert!(migrated.has(Shortcut::Search) && migrated.has(Shortcut::AudioDevices));
        assert!(!migrated.has(Shortcut::Windows));
    }
}
