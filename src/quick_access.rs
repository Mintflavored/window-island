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
    Discord,
    Assistants,
}
impl Shortcut {
    pub const ALL: [Self; 18] = [
        Self::Search,
        Self::AudioDevices,
        Self::Timer,
        Self::Notifications,
        Self::Assistants,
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
        Self::Discord,
    ];
    pub const DEFAULT_QUICK: [Self; 11] = [
        Self::Search,
        Self::AudioDevices,
        Self::Timer,
        Self::Notifications,
        Self::Assistants,
        Self::Clipboard,
        Self::Files,
        Self::ScreenMirror,
        Self::Discord,
        Self::ScreenText,
        Self::ScreenTranslate,
    ];

    pub const fn mask(self) -> u32 {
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
            Self::ScreenMirror => "AirPlay",
            Self::Discord => "Discord",
            Self::Assistants => "ИИ",
        }
    }
}
const LEGACY_ASSISTANTS: u32 = Shortcut::Codex.mask() | Shortcut::Claude.mask();

#[derive(Clone, Copy, Debug)]
pub struct Shortcuts(u32, u32, u32);
impl Shortcuts {
    #[cfg(test)]
    pub(crate) fn benchmark(mask: u32) -> Self {
        Self(mask, 0, 0)
    }

    #[cfg(test)]
    pub(crate) fn benchmark_hide_quick(&mut self, shortcut: Shortcut) {
        self.2 |= shortcut.mask();
    }

    #[cfg(test)]
    pub(crate) fn benchmark_hide_feature(&mut self, shortcut: Shortcut) {
        self.1 |= shortcut.mask();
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
        let quick_hidden = key
            .as_ref()
            .and_then(|key| key.get_value::<u32, _>("HiddenQuickAccess").ok())
            .unwrap_or(0);
        Self(value, hidden, quick_hidden)
    }
    pub fn has(self, shortcut: Shortcut) -> bool {
        let mask = if shortcut == Shortcut::Assistants {
            shortcut.mask() | LEGACY_ASSISTANTS
        } else {
            shortcut.mask()
        };
        self.0 & mask != 0
    }
    pub fn in_quick_access(self, shortcut: Shortcut) -> bool {
        self.2 & shortcut.mask() == 0
            && (shortcut != Shortcut::Assistants || self.2 & LEGACY_ASSISTANTS != LEGACY_ASSISTANTS)
            && (self.has(shortcut) || Shortcut::DEFAULT_QUICK.contains(&shortcut))
    }

    pub fn assistants(self) -> impl Iterator<Item = Shortcut> {
        [Shortcut::Codex, Shortcut::Claude]
            .into_iter()
            .filter(move |_| !self.hidden(Shortcut::Assistants))
    }

    pub fn toggle_quick_access(&mut self, shortcut: Shortcut) -> bool {
        if !Shortcut::DEFAULT_QUICK.contains(&shortcut) {
            return self.toggle(shortcut);
        }
        let updated = if shortcut == Shortcut::Assistants && !self.in_quick_access(shortcut) {
            self.2 & !(shortcut.mask() | LEGACY_ASSISTANTS)
        } else {
            self.2 ^ shortcut.mask()
        };
        if RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\WindowIsland")
            .and_then(|(key, _)| key.set_value("HiddenQuickAccess", &updated))
            .is_ok()
        {
            self.2 = updated;
            true
        } else {
            false
        }
    }

    pub fn hidden(self, shortcut: Shortcut) -> bool {
        match shortcut {
            Shortcut::Assistants | Shortcut::Codex | Shortcut::Claude => {
                self.1 & Shortcut::Assistants.mask() != 0
                    || self.1 & LEGACY_ASSISTANTS == LEGACY_ASSISTANTS
            }
            _ => self.1 & shortcut.mask() != 0,
        }
    }
    pub fn toggle_hidden(&mut self, shortcut: Shortcut) -> bool {
        let updated = if shortcut == Shortcut::Assistants && self.hidden(shortcut) {
            let legacy = if self.1 & LEGACY_ASSISTANTS == LEGACY_ASSISTANTS {
                LEGACY_ASSISTANTS
            } else {
                0
            };
            self.1 & !(shortcut.mask() | legacy)
        } else {
            self.1 ^ shortcut.mask()
        };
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
        let updated = if shortcut == Shortcut::Assistants {
            let pinned = if self.has(shortcut) {
                0
            } else {
                shortcut.mask()
            };
            (self.0 & !(shortcut.mask() | LEGACY_ASSISTANTS)) | pinned
        } else {
            self.0 ^ shortcut.mask()
        };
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
        let bit = if bit == Shortcut::Codex.mask() || bit == Shortcut::Claude.mask() {
            Shortcut::Assistants.mask()
        } else {
            bit
        };
        if let Some(shortcut) = Shortcut::ALL.into_iter().find(|s| s.mask() == bit) {
            if !order.contains(&shortcut) {
                order.push(shortcut);
            }
        }
    }
    for shortcut in Shortcut::ALL {
        if !order.contains(&shortcut) {
            order.push(shortcut);
        }
    }
    order
}
pub fn load_order() -> Vec<Shortcut> {
    let value = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\WindowIsland")
        .ok()
        .and_then(|key| key.get_value::<String, _>("ShortcutOrder").ok())
        .unwrap_or_default();
    parse_order(&value)
}
pub fn save_order(order: &[Shortcut]) -> bool {
    let value = order
        .iter()
        .map(|shortcut| shortcut.mask().to_string())
        .collect::<Vec<_>>()
        .join(",");
    RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\WindowIsland")
        .and_then(|(key, _)| key.set_value("ShortcutOrder", &value))
        .is_ok()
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

pub(crate) fn codex_observation_enabled() -> bool {
    let hidden = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\WindowIsland")
        .and_then(|key| key.get_value::<u32, _>("HiddenFeatures"))
        .unwrap_or(0);
    !Shortcuts(0, hidden, 0).hidden(Shortcut::Codex)
}

fn default_utility_mask() -> u32 {
    Shortcut::Search.mask() | Shortcut::AudioDevices.mask()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_order_keeps_unique_known_items_and_appends_new_ones() {
        let order = parse_order("2048,128,4096,524288,999999,bad");
        assert_eq!(&order[..2], &[Shortcut::Assistants, Shortcut::Search]);
        assert_eq!(order.len(), Shortcut::ALL.len());
        for shortcut in Shortcut::ALL {
            assert_eq!(order.iter().filter(|&&item| item == shortcut).count(), 1);
        }
        assert_eq!(parse_order(""), Shortcut::ALL);
    }
    #[test]
    fn visibility_is_independent_of_placement() {
        let shortcuts = Shortcuts(Shortcut::Music.mask(), Shortcut::Music.mask(), 0);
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
        let old = Shortcuts(Shortcut::Notifications.mask(), 0, 0);
        assert!(old.has(Shortcut::Notifications));
        assert!(!old.has(Shortcut::Codex));
        assert!(!old.has(Shortcut::Claude));
        assert_eq!(Shortcut::Assistants.mask(), 1 << 19);
        let pinned = Shortcuts(Shortcut::Claude.mask(), Shortcut::Codex.mask(), 0);
        assert!(pinned.has(Shortcut::Assistants));
        assert!(!pinned.hidden(Shortcut::Codex));
        assert!(!pinned.hidden(Shortcut::Claude));
        let both_legacy_hidden = Shortcuts(0, LEGACY_ASSISTANTS, 0);
        for shortcut in [Shortcut::Assistants, Shortcut::Codex, Shortcut::Claude] {
            assert!(both_legacy_hidden.hidden(shortcut));
        }
        assert_eq!(
            pinned.assistants().collect::<Vec<_>>(),
            [Shortcut::Codex, Shortcut::Claude]
        );
        let hidden = Shortcuts(0, Shortcut::Assistants.mask(), LEGACY_ASSISTANTS);
        assert!(hidden.assistants().next().is_none());
        assert!(!hidden.in_quick_access(Shortcut::Assistants));
    }
    #[test]
    fn existing_shortcut_bits_survive_migration() {
        let old = Shortcut::Music.mask() | Shortcut::Mixer.mask();
        let migrated = Shortcuts(old | default_utility_mask(), 0, 0);
        assert!(migrated.has(Shortcut::Music) && migrated.has(Shortcut::Mixer));
        assert!(migrated.has(Shortcut::Search) && migrated.has(Shortcut::AudioDevices));
        assert!(!migrated.has(Shortcut::Windows));
    }
}
