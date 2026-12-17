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
    Performance,
}
impl Shortcut {
    pub const ALL: [Self; 19] = [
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
        Self::Performance,
    ];
    pub const DEFAULT_QUICK: [Self; 12] = [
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
        Self::Performance,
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
            Self::Performance => "Нагрузка",
        }
    }
}
const LEGACY_ASSISTANTS: u32 = Shortcut::Codex.mask() | Shortcut::Claude.mask();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Hidden,
    Bar,
    More,
    Inline,
}

impl Placement {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "Скрыть",
            Self::Bar => "Сверху",
            Self::More => "Ещё",
            Self::Inline => "Внутри",
        }
    }
}

impl Shortcut {
    pub fn supports_inline(self) -> bool {
        matches!(self, Self::Music | Self::Volume | Self::Brightness | Self::Mixer | Self::Windows)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Shortcuts {
    placements: u64,
    disabled: u32,
}

impl Shortcuts {
    fn from_legacy(pinned: u32, disabled: u32, more: u32, hidden: u32) -> Self {
        let mut layout = Self { placements: 0, disabled };
        for shortcut in Shortcut::ALL {
            let mask = shortcut.mask();
            let legacy = if shortcut == Shortcut::Assistants { LEGACY_ASSISTANTS } else { 0 };
            let place = if hidden & mask != 0 {
                Placement::Hidden
            } else if pinned & (mask | legacy) != 0 {
                Placement::Bar
            } else if Shortcut::DEFAULT_QUICK.contains(&shortcut) {
                if more & mask != 0 || (legacy != 0 && more & legacy == legacy) {
                    Placement::More
                } else {
                    Placement::Bar
                }
            } else if shortcut.supports_inline() {
                Placement::Inline
            } else {
                Placement::Hidden
            };
            layout = layout.with_placement(shortcut, place);
        }
        layout
    }

    #[cfg(test)]
    pub(crate) fn benchmark(mask: u32) -> Self {
        Self::from_legacy(mask, 0, 0, 0)
    }

    #[cfg(test)]
    pub(crate) fn benchmark_hide_quick(&mut self, shortcut: Shortcut) {
        *self = self.with_placement(shortcut, Placement::More);
    }

    #[cfg(test)]
    pub(crate) fn benchmark_hide_feature(&mut self, shortcut: Shortcut) {
        self.disabled |= shortcut.mask();
    }

    pub fn load() -> Self {
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\WindowIsland").ok();
        let value = |name| key.as_ref().and_then(|key| key.get_value::<u32, _>(name).ok());
        let disabled = value("HiddenFeatures").unwrap_or(0);
        if let Some((placements, _)) = saved_layout(key.as_ref()) {
            Self { placements, disabled }
        } else {
            Self::from_legacy(
                legacy_pins(key.as_ref()), disabled,
                value("HiddenQuickAccess").unwrap_or(0),
                value("HiddenInterface").unwrap_or(0),
            )
        }
    }

    pub fn reset_placement(self) -> Self {
        Self::from_legacy(0, self.disabled, 0, 0)
    }

    pub fn placement(self, shortcut: Shortcut) -> Placement {
        let shortcut = match shortcut {
            Shortcut::Codex | Shortcut::Claude => Shortcut::Assistants,
            other => other,
        };
        match (self.placements >> (shortcut as u32 * 2)) & 3 {
            1 => Placement::Bar,
            2 => Placement::More,
            3 if shortcut.supports_inline() => Placement::Inline,
            _ => Placement::Hidden,
        }
    }

    pub fn with_placement(self, shortcut: Shortcut, placement: Placement) -> Self {
        let shift = shortcut as u32 * 2;
        Self { placements: (self.placements & !(3 << shift)) | ((placement as u64) << shift), ..self }
    }

    pub fn inline(self, shortcut: Shortcut) -> bool {
        !self.hidden(shortcut) && self.placement(shortcut) == Placement::Inline
    }

    pub fn assistants(self) -> impl Iterator<Item = Shortcut> {
        [Shortcut::Codex, Shortcut::Claude]
            .into_iter()
            .filter(move |_| !self.hidden(Shortcut::Assistants))
    }

    pub fn hidden(self, shortcut: Shortcut) -> bool {
        match shortcut {
            Shortcut::Assistants | Shortcut::Codex | Shortcut::Claude => {
                self.disabled & Shortcut::Assistants.mask() != 0
                    || self.disabled & LEGACY_ASSISTANTS == LEGACY_ASSISTANTS
            }
            _ => self.disabled & shortcut.mask() != 0,
        }
    }

    pub fn toggle_enabled(&mut self, shortcut: Shortcut) -> bool {
        let updated = if shortcut == Shortcut::Assistants && self.hidden(shortcut) {
            let legacy = if self.disabled & LEGACY_ASSISTANTS == LEGACY_ASSISTANTS {
                LEGACY_ASSISTANTS
            } else {
                0
            };
            self.disabled & !(shortcut.mask() | legacy)
        } else {
            self.disabled ^ shortcut.mask()
        };
        if RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\WindowIsland")
            .and_then(|(key, _)| key.set_value("HiddenFeatures", &updated))
            .is_ok()
        {
            self.disabled = updated;
            true
        } else {
            false
        }
    }

    pub fn save_layout(self, order: &[Shortcut]) -> bool {
        let order = order.iter().map(|shortcut| shortcut.mask().to_string()).collect::<Vec<_>>().join(",");
        let value = format!("{:x}:{order}", self.placements);
        RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\WindowIsland")
            .and_then(|(key, _)| key.set_value("ShortcutLayoutV1", &value))
            .is_ok()
    }
}

fn saved_layout(key: Option<&RegKey>) -> Option<(u64, Vec<Shortcut>)> {
    let value = key?.get_value::<String, _>("ShortcutLayoutV1").ok()?;
    let (placements, order) = value.split_once(':')?;
    Some((u64::from_str_radix(placements, 16).ok()?, parse_order(order)))
}

fn legacy_pins(key: Option<&RegKey>) -> u32 {
    let value = |name| key.and_then(|key| key.get_value::<u32, _>(name).ok());
    value("QuickAccessV3").unwrap_or_else(|| {
        value("QuickAccessV2").unwrap_or_else(|| value("QuickAccess").unwrap_or(0) | default_utility_mask())
            | Shortcut::Timer.mask()
    })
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
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\WindowIsland").ok();
    if let Some((_, order)) = saved_layout(key.as_ref()) { return order; }
    let pins = legacy_pins(key.as_ref());
    let value = key.as_ref().and_then(|key| key.get_value::<String, _>("ShortcutOrder").ok())
        .unwrap_or_default();
    let pinned = |shortcut: &Shortcut| {
        let legacy = if *shortcut == Shortcut::Assistants { LEGACY_ASSISTANTS } else { 0 };
        pins & (shortcut.mask() | legacy) != 0
    };
    let legacy_order = parse_order(&value);
    legacy_order.iter().copied().filter(pinned)
        .chain(Shortcut::DEFAULT_QUICK.into_iter().filter(|shortcut| !pinned(shortcut)))
        .chain(legacy_order.iter().copied().filter(|shortcut|
            !pinned(shortcut) && !Shortcut::DEFAULT_QUICK.contains(shortcut)))
        .collect()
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
    !Shortcuts { placements: 0, disabled: hidden }.hidden(Shortcut::Codex)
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
        let shortcuts = Shortcuts::from_legacy(Shortcut::Music.mask(), Shortcut::Music.mask(), 0, 0);
        assert_eq!(shortcuts.placement(Shortcut::Music), Placement::Bar);
        assert!(shortcuts.hidden(Shortcut::Music));
        assert!(!shortcuts.hidden(Shortcut::Timer));
    }

    #[test]
    fn hiding_volume_controls_does_not_disable_volume() {
        let volume = Shortcut::Volume;
        let hidden = Shortcuts::from_legacy(volume.mask(), 0, 0, volume.mask());
        assert_eq!(hidden.placement(volume), Placement::Hidden);
        assert!(!hidden.hidden(volume));

        let disabled = Shortcuts::from_legacy(volume.mask(), volume.mask(), 0, 0);
        assert_eq!(disabled.placement(volume), Placement::Bar);
        assert!(disabled.hidden(volume));
        assert!(disabled.reset_placement().hidden(volume));
    }
    #[test]
    fn assistant_shortcuts_do_not_change_existing_bit_assignments() {
        assert_eq!(Shortcut::Notifications.mask(), 1 << 10);
        assert_eq!(Shortcut::Codex.mask(), 1 << 11);
        assert_eq!(Shortcut::Claude.mask(), 1 << 12);
        assert_eq!(Shortcut::Files.mask(), 1 << 14);
        assert_eq!(Shortcut::ScreenTranslate.mask(), 1 << 16);
        assert_eq!(Shortcut::ScreenMirror.mask(), 1 << 17);
        let old = Shortcuts::from_legacy(Shortcut::Notifications.mask(), 0, 0, 0);
        assert_eq!(old.placement(Shortcut::Notifications), Placement::Bar);
        assert_eq!(Shortcut::Assistants.mask(), 1 << 19);
        let pinned = Shortcuts::from_legacy(Shortcut::Claude.mask(), Shortcut::Codex.mask(), 0, 0);
        assert_eq!(pinned.placement(Shortcut::Assistants), Placement::Bar);
        assert!(!pinned.hidden(Shortcut::Codex));
        assert!(!pinned.hidden(Shortcut::Claude));
        let both_legacy_hidden = Shortcuts::from_legacy(0, LEGACY_ASSISTANTS, 0, 0);
        for shortcut in [Shortcut::Assistants, Shortcut::Codex, Shortcut::Claude] {
            assert!(both_legacy_hidden.hidden(shortcut));
        }
        assert_eq!(
            pinned.assistants().collect::<Vec<_>>(),
            [Shortcut::Codex, Shortcut::Claude]
        );
        let hidden = Shortcuts::from_legacy(0, Shortcut::Assistants.mask(), LEGACY_ASSISTANTS, 0);
        assert!(hidden.assistants().next().is_none());
        assert_eq!(hidden.placement(Shortcut::Assistants), Placement::More);
    }
    #[test]
    fn existing_shortcut_bits_survive_migration() {
        let old = Shortcut::Music.mask() | Shortcut::Mixer.mask();
        let migrated = Shortcuts::from_legacy(old | default_utility_mask(), 0, 0, 0);
        for item in [Shortcut::Music, Shortcut::Mixer, Shortcut::Search, Shortcut::AudioDevices] {
            assert_eq!(migrated.placement(item), Placement::Bar);
        }
        assert_eq!(migrated.placement(Shortcut::Windows), Placement::Inline);
    }

    #[test]
    fn migration_prefers_pinned_discord_and_can_move_it_explicitly() {
        let discord = Shortcut::Discord;
        let layout = Shortcuts::from_legacy(discord.mask(), 0, discord.mask(), 0);
        assert_eq!(layout.placement(discord), Placement::Bar);
        let layout = layout.with_placement(discord, Placement::More);
        assert_eq!(layout.placement(discord), Placement::More);
        assert!(!layout.hidden(discord));
    }
}
