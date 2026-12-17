use std::cell::OnceCell;

use skia_safe::{Canvas, Color, Matrix, Paint, Rect, RuntimeEffect};

use crate::{audio_meter::{peak, visual_frequency_groups, VISUAL_BANDS}, cover_gradient::runtime_shader};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) enum Style {
    Lenses = 0,
    Ink,
    Vortex,
    Eclipse,
    Dust,
    Membrane,
    Lyrics,
    #[default]
    Bars,
}

impl Style {
    pub const ALL: [Self; 8] = [Self::Bars, Self::Lenses, Self::Ink, Self::Vortex, Self::Eclipse, Self::Dust, Self::Membrane, Self::Lyrics];

    pub fn uses_motion(self) -> bool {
        matches!(self, Self::Vortex | Self::Eclipse | Self::Dust | Self::Membrane)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bars => "Полосы",
            Self::Lenses => "Линзы",
            Self::Ink => "Чернила",
            Self::Vortex => "Вихрь",
            Self::Eclipse => "Затмение",
            Self::Dust => "Пыль",
            Self::Membrane => "Мембрана",
            Self::Lyrics => "Текст",
        }
    }

    pub fn load() -> Self {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\WindowIsland")
            .and_then(|key| key.get_value::<u32, _>("VisualizerStyle"))
            .ok().and_then(|value| Self::ALL.into_iter().find(|style| *style as u32 == value)).unwrap_or_default()
    }

    pub fn save(self) -> std::io::Result<()> {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\WindowIsland")?;
        key.set_value("VisualizerStyle", &(self as u32))
    }
}

pub(super) const REVEAL_SHIFT: f32 = 5.0;
pub(super) const SAMPLE: [f32; VISUAL_BANDS] = [
    0.26, 0.33, 0.52, 0.70, 0.62, 0.54, 0.29, 0.36, 0.59, 0.54, 0.40, 0.28, 0.40, 0.30, 0.20,
];

pub(super) fn levels(
    raw: [f32; VISUAL_BANDS], count: usize, music: f32, detail: f32, reduce: bool,
) -> [f32; VISUAL_BANDS] {
    let mut result = [0.0; VISUAL_BANDS];
    for (index, level) in result[..count].iter_mut().enumerate() {
        let first = index * VISUAL_BANDS / count;
        let end = (index + 1) * VISUAL_BANDS / count;
        let source = if reduce { &SAMPLE } else { &raw };
        let peak = peak(&source[first..end]).clamp(0.0, 1.0);
        *level = if reduce {
            peak * music
        } else {
            let emphasis = peak.powf(0.83 - 0.10 * detail);
            (peak + (emphasis - peak) * music).clamp(0.0, 1.0)
        };
    }
    result
}

#[derive(Default)]
pub(super) struct Motion {
    phase: f32,
    envelope: [f32; 3],
    baseline: [f32; 3],
    onset: f32,
    dust_burst: f32,
    eclipse_gate: EclipseGate,
}

#[derive(Default)]
struct EclipseGate {
    envelope: f32,
    split: f32,
    held: f32,
    cooldown: f32,
    open: bool,
}

impl EclipseGate {
    fn step(&mut self, dt: f32, energy: f32) {
        self.envelope += (energy - self.envelope) * (1.0 - (-18.0 * dt).exp());
        self.cooldown = (self.cooldown - dt).max(0.0);
        let above = if self.open { self.envelope < 0.30 } else { self.envelope > 0.45 && self.cooldown == 0.0 };
        self.held = if above { self.held + dt } else { 0.0 };
        let duration = if self.open { 0.28 } else { 0.16 };
        if self.held >= duration {
            self.open = !self.open;
            self.held = 0.0;
            if !self.open {
                self.cooldown = 1.15;
            }
        }
        let target = f32::from(self.open);
        self.split += (target - self.split) * (1.0 - (-4.2 * dt).exp());
        if (target - self.split).abs() < 0.001 {
            self.split = target;
        }
    }
}

impl Motion {
    pub fn step(&mut self, dt: f32, bands: [f32; VISUAL_BANDS], eclipse_level: f32) -> bool {
        let input = visual_frequency_groups(&bands).map(peak);
        self.eclipse_gate.step(dt, eclipse_level);
        let follow = |from: f32, target: f32, rate: f32| from + (target - from) * (1.0 - (-rate * dt).exp());
        let mut hit = 0.0_f32;
        for (i, target) in input.into_iter().enumerate() {
            let envelope = &mut self.envelope[i];
            *envelope = follow(*envelope, target, if target > *envelope { 52.0 } else { 14.0 });
            let baseline = &mut self.baseline[i];
            let change = ((*envelope - *baseline - 0.008) / (0.055 + 0.24 * *baseline)).clamp(0.0, 1.0);
            hit = hit.max(change * [1.0, 0.94, 0.83][i]);
            *baseline = follow(*baseline, *envelope, 5.2);
        }
        self.onset = follow(self.onset, hit, if hit > self.onset { 42.0 } else { 10.0 });
        self.dust_burst = (self.dust_burst * (-3.4 * dt).exp()).max(self.onset);
        if self.dust_burst < 0.004 { self.dust_burst = 0.0; }
        let [bass, mids, highs] = self.envelope.map(|energy| {
            let above_floor = (energy - 0.006).max(0.0);
            above_floor / (0.30 + 0.70 * above_floor)
        });
        if bass.max(mids).max(highs) < 0.005 && self.onset < 0.002 {
            self.onset = 0.0;
            return self.eclipse_gate.split > 0.0;
        }
        let speed = 0.32 * bass + 0.39 * mids + 0.19 * highs + 0.40 * self.onset;
        self.phase = (self.phase + speed * dt).fract();
        true
    }

    #[cfg(test)]
    pub fn dust_is_settling(&self) -> bool {
        self.dust_burst > 0.0
    }

    pub fn uniforms(&self) -> [f32; 4] {
        [self.phase * std::f32::consts::TAU, self.onset, self.eclipse_gate.split, self.dust_burst]
    }
}

fn spectrum_contrast() -> Option<skia_safe::Blender> {
    thread_local! {
        static CONTRAST: OnceCell<Option<skia_safe::Blender>> = const { OnceCell::new() };
    }
    CONTRAST.with(|cache| cache.get_or_init(|| {
        RuntimeEffect::make_for_blender(include_str!("../assets/visualizer_contrast.sksl"), None)
            .map_err(|error| crate::log_island_exit(&format!("Visualizer contrast: {error}"), None))
            .ok()?
            .make_blender(skia_safe::Data::new_copy(&[]), None)
    }).clone())
}

pub(super) struct Visualizer {
    pub style: Style,
    pub count: usize,
    pub levels: [f32; VISUAL_BANDS],
    pub accent: [f32; 3],
    pub sheen: [f32; 3],
    pub music: f32,
    pub visibility: f32,
    pub opacity: f32,
    pub motion: [f32; 4],
}

impl Visualizer {
    // The miniatures and the player use the same shader. An unshifted miniature
    // stays centered within its hit target even while the menu opens.
    pub fn draw(&self, canvas: &Canvas, bounds: Rect) {
        if bounds.is_empty() || self.visibility <= 0.001 || self.opacity <= 0.001 {
            return;
        }
        let shift = if self.visibility < 1.0 { REVEAL_SHIFT } else { 0.0 };
        if !self.draw_shader(canvas, bounds, shift) {
            self.draw_fallback(canvas, bounds, shift);
        }
    }

    fn paint(&self) -> Paint {
        let mut paint = Paint::default();
        paint.set_dither(true);
        if self.music > 0.001 {
            paint.set_blender(spectrum_contrast());
        }
        paint
    }

    fn draw_shader(&self, canvas: &Canvas, bounds: Rect, shift: f32) -> bool {
        if self.style == Style::Membrane {
            return self.draw_membrane(canvas, bounds, shift);
        }
        if self.style == Style::Vortex {
            return self.draw_vortex(canvas, bounds, shift);
        }
        thread_local! {
            static EFFECTS: [OnceCell<Option<RuntimeEffect>>; Style::ALL.len()] =
                const { [const { OnceCell::new() }; Style::ALL.len()] };
        }
        let color = |[r, g, b]: [f32; 3]| [r / 255.0, g / 255.0, b / 255.0, 0.0];
        let [bass, mids, highs] = visual_frequency_groups(&self.levels).map(peak);
        let uniforms = [
            [bounds.width(), bounds.height(), self.count as f32,
                if self.style == Style::Lyrics { Style::Lenses as u32 as f32 } else { self.style as u32 as f32 }],
            [self.visibility, self.music, shift, self.opacity],
            color(self.accent),
            color(self.sheen),
            [self.motion[0], self.motion[1], bass, mids],
            [self.motion[2], f32::from(canvas.recording_context().is_some()), self.motion[3], highs],
            self.levels[0..4].try_into().unwrap(),
            self.levels[4..8].try_into().unwrap(),
            self.levels[8..12].try_into().unwrap(),
            [self.levels[12], self.levels[13], self.levels[14], 0.0],
        ];
        let bytes: [u8; 160] = std::array::from_fn(|i| uniforms[i / 16][i / 4 % 4].to_ne_bytes()[i % 4]);
        let region = self.shader_region(bounds, shift);
        // Let SkSL eliminate other styles before the driver compiles each pipeline.
        let preset = uniforms[0][3] as usize;
        let shader = EFFECTS.with(|effects| {
            let effect = effects[preset].get_or_init(|| {
                let source = format!("const float preset = {preset}.0;\n{}", include_str!("../assets/visualizer.sksl"));
                RuntimeEffect::make_for_shader(&source, None)
                    .map_err(|error| crate::log_island_exit(&format!("Visualizer {preset}: {error}"), None)).ok()
            }).as_ref()?;
            effect.make_shader(skia_safe::Data::new_copy(&bytes), &[],
                &Matrix::translate((bounds.left, bounds.center_y())))
        });
        self.paint_shader(canvas, region, shader)
    }

    fn draw_vortex(&self, canvas: &Canvas, bounds: Rect, shift: f32) -> bool {
        thread_local! {
            static VORTEX: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
            static VORTEX_LIGHT: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
        }
        let [phase, hit, _, _] = self.motion;
        let tint = |[r, g, b]: [f32; 3]| [r / 255.0, g / 255.0, b / 255.0, 0.0];
        let mut uniforms = [[0.0_f32; 4]; 31];
        uniforms[0] = [bounds.width(), bounds.height(), self.visibility, self.opacity];
        uniforms[1] = [phase, hit, shift, f32::from(canvas.recording_context().is_some())];
        uniforms[2] = tint(self.accent);
        uniforms[3] = tint(self.sheen);
        for layer in 0..9 {
            let from = layer * self.count / 9;
            let to = (layer + 1) * self.count / 9;
            let energy = self.levels[from..to].iter().copied().fold(0.0, f32::max);
            let order = layer as f32;
            let direction = if layer % 2 == 0 { 1.0 } else { -1.0 };
            let pitch = 0.48 + 0.86 * (phase * direction + 0.87 * order).sin() + 0.44 * energy;
            let yaw = phase + 1.93 * order + 0.60 * energy * direction;
            let roll = (phase * 2.0 * direction + order * 1.71).sin() * (0.32 + 0.62 * energy) + 0.26 * order;
            let (sin_x, cos_x) = pitch.sin_cos();
            let (sin_y, cos_y) = yaw.sin_cos();
            let (sin_z, cos_z) = roll.sin_cos();
            let x = cos_x * sin_y;
            let y = -sin_x;
            let z = cos_x * cos_y;
            let compression = 0.31 + 1.58 * (0.5 + 0.5 * (1.42 * order).sin()) + 0.87 * energy;
            uniforms[4 + layer] = [x * cos_z - y * sin_z, x * sin_z + y * cos_z, z, compression];
            let drift = phase * direction + 1.86 * order;
            let span = 0.018 + 0.085 * energy + 0.035 * hit;
            let radius = 0.64 + 0.021 * order + 0.117 * energy + 0.045 * hit;
            uniforms[13 + layer] = [span * drift.cos(), span * drift.sin(),
                0.12 * (2.0 * phase + 1.24 * order).sin(), radius];
            uniforms[22 + layer] = [energy, order, 0.22 * order.sin(), 1.0 / radius];
        }
        let bytes: [u8; 496] = std::array::from_fn(|i| uniforms[i / 16][i / 4 % 4].to_ne_bytes()[i % 4]);
        let region = self.shader_region(bounds, shift);
        let (effect, source) = if uniforms[1][3] > 0.5 {
            (&VORTEX, concat!("const bool gpuDetail = true;\n", include_str!("../assets/visualizer_vortex.sksl")))
        } else {
            (&VORTEX_LIGHT, concat!("const bool gpuDetail = false;\n", include_str!("../assets/visualizer_vortex.sksl")))
        };
        let shader = effect.with(|cache| runtime_shader(cache, source,
            "Vortex", &bytes, Matrix::translate((bounds.left, bounds.center_y()))));
        self.paint_shader(canvas, region, shader)
    }

    fn draw_membrane(&self, canvas: &Canvas, bounds: Rect, shift: f32) -> bool {
        thread_local! {
            static MEMBRANE: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
            static MEMBRANE_LIGHT: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
        }
        let [phase, hit, _, _] = self.motion;
        let tint = |[r, g, b]: [f32; 3]| [r / 255.0, g / 255.0, b / 255.0, 0.0];
        let [bass, mids, highs] = visual_frequency_groups(&self.levels).map(peak);
        let (sx, cx) = (0.46 + 0.59 * phase.sin() + 0.25 * bass).sin_cos();
        let (sy, cy) = (phase + 0.54 * (2.0 * phase).sin()).sin_cos();
        let (sz, cz) = (0.42 * (phase + 0.7).sin() + 0.26 * mids).sin_cos();
        let rotate = |[x, y, z]: [f32; 3]| {
            let (y, z) = (cx * y - sx * z, sx * y + cx * z);
            let (x, z) = (cy * x + sy * z, cy * z - sy * x);
            [cz * x - sz * y, sz * x + cz * y, z, 0.0]
        };
        let fold = |azimuth: f32, elevation: f32, depth: f32| {
            let (sa, ca) = azimuth.sin_cos();
            let (se, ce) = elevation.sin_cos();
            [ca * ce, se, sa * ce, depth]
        };
        let uniforms = [
            [bounds.width(), bounds.height(), self.visibility, self.opacity],
            [phase, hit, shift, f32::from(canvas.recording_context().is_some())],
            [bass, mids, highs, 0.79 + 0.102 * bass + 0.059 * hit],
            tint(self.accent),
            tint(self.sheen),
            rotate([1.0, 0.0, 0.0]),
            rotate([0.0, 1.0, 0.0]),
            rotate([0.0, 0.0, 1.0]),
            fold(phase + 0.82, 0.54 * phase.sin() - 0.35, 0.10 + 0.073 * bass + 0.047 * hit),
            fold(2.4 - phase, 0.68 * (phase + 0.97).cos(), 0.07 + 0.088 * mids + 0.036 * hit),
        ];
        let bytes: [u8; 160] = std::array::from_fn(|i| uniforms[i / 16][i / 4 % 4].to_ne_bytes()[i % 4]);
        let region = self.shader_region(bounds, shift);
        let (effect, source) = if uniforms[1][3] > 0.5 {
            (&MEMBRANE, concat!("const int steps = 21;\n", include_str!("../assets/visualizer_membrane.sksl")))
        } else {
            (&MEMBRANE_LIGHT, concat!("const int steps = 18;\n", include_str!("../assets/visualizer_membrane.sksl")))
        };
        let shader = effect.with(|cache| runtime_shader(cache, source,
            "Membrane", &bytes, Matrix::translate((bounds.left, bounds.center_y()))));
        self.paint_shader(canvas, region, shader)
    }

    fn paint_shader(&self, canvas: &Canvas, region: Rect, shader: Option<skia_safe::Shader>) -> bool {
        let Some(shader) = shader else { return false };
        let mut paint = self.paint();
        paint.set_shader(shader);
        canvas.draw_rect(region, &paint);
        true
    }

    fn shader_region(&self, bounds: Rect, shift: f32) -> Rect {
        let half = if self.style.uses_motion() {
            (0.64 * bounds.height()).min(bounds.width() / 2.0)
        } else {
            bounds.width() / 2.0
        };
        Rect::from_ltrb(bounds.center_x() - half - shift, bounds.top, bounds.center_x() + half, bounds.bottom)
    }

    fn draw_fallback(&self, canvas: &Canvas, bounds: Rect, shift: f32) {
        let pitch = bounds.width() / (self.count as f32 - 0.45);
        let width = pitch * 0.55;
        let mut bar = self.paint();
        bar.set_anti_alias(true);
        for (i, &level) in self.levels[..self.count].iter().enumerate() {
            let delay = 0.20 * i as f32 / (self.count - 1) as f32;
            let show = ((self.visibility - delay) / (1.0 - delay)).clamp(0.0, 1.0);
            let show = show * show * (3.0 - 2.0 * show);
            let height = (2.5 + (bounds.height() - 2.5) * level) * show;
            let tone = 0.81 + 0.17 * i as f32 / (self.count - 1) as f32;
            let [r, g, b] = self.accent.map(|channel| (channel * tone) as u8);
            bar.set_color(Color::from_argb((255.0 * show * self.opacity) as u8, r, g, b));
            canvas.draw_round_rect(Rect::from_xywh(bounds.left + pitch * i as f32 - shift * (1.0 - show),
                bounds.center_y() - height / 2.0, width, height), width / 2.0, width / 2.0, &bar);
        }
    }
}

const LYRIC_BEAT_SECONDS: f32 = 0.27;

#[derive(Default)]
pub(super) struct LyricMotion {
    age: f32,
    strength: f32,
    snap: f32,
}

impl LyricMotion {
    pub fn step(&mut self, dt: f32, bass_onset: Option<f32>, bands: &[f32; VISUAL_BANDS]) -> bool {
        if let Some(strength) = bass_onset {
            self.age = 0.0;
            self.strength = strength;
            let deep = peak(&bands[..2]);
            let upper = peak(&bands[2..4]);
            let balance = upper / (deep + upper).max(0.001);
            self.snap = ((balance - 0.36) / 0.37).clamp(0.0, 1.0);
        } else if self.strength > 0.0 {
            self.age += dt;
            if self.age >= LYRIC_BEAT_SECONDS {
                self.strength = 0.0;
            }
        }
        self.strength > 0.0
    }

    pub fn audio(&self, bands: &[f32; VISUAL_BANDS]) -> LyricAudio {
        LyricAudio {
            levels: visual_frequency_groups(bands).map(peak),
            beat: (self.age / LYRIC_BEAT_SECONDS).clamp(0.0, 1.0),
            strength: self.strength,
            snap: self.snap,
            mid_shape: lyric_mid_shape(bands),
        }
    }
}

fn lyric_mid_shape(bands: &[f32; VISUAL_BANDS]) -> f32 {
    let lower = peak(&bands[4..7]);
    let upper = peak(&bands[7..10]);
    (upper - lower) / (upper + lower + 0.001)
}

#[derive(Default)]
pub(super) struct LyricAudio {
    levels: [f32; 3],
    beat: f32,
    strength: f32,
    snap: f32,
    mid_shape: f32,
}

#[derive(Clone, Copy)]
pub(super) enum LyricShift {
    Still,
    Incoming(f32),
    Outgoing(f32),
}

impl LyricShift {
    fn uniforms(self) -> [f32; 4] {
        match self {
            Self::Still => [0.0; 4],
            Self::Incoming(progress) => [progress, 1.0, 0.0, 0.0],
            Self::Outgoing(progress) => [progress, -1.0, 0.0, 0.0],
        }
    }
}

#[derive(Default)]
pub(super) struct LyricMask {
    text: String,
    glyphs: Option<skia_safe::Shader>,
    ink_width: f32,
    height: f32,
}

impl LyricMask {
    pub fn draw(
        &mut self, canvas: &Canvas, bounds: Rect, font: &skia_safe::Font, text: &str,
        audio: &LyricAudio, tint: [f32; 3], opacity: u8, cue: f32, music: bool, shift: LyricShift,
    ) -> bool {
        if opacity == 0 || bounds.is_empty() || text.is_empty() { return false; }
        const MASK_SCALE: f32 = 2.0;
        if self.text != text || self.height != bounds.height() || self.glyphs.is_none() {
            let visible = text.char_indices().nth(230).map_or(text, |(end, _)| &text[..end]);
            let ink_width = crate::text_fallback::width(font, visible).ceil().clamp(1.0, 1536.0);
            let size = (((ink_width + 6.0) * MASK_SCALE) as i32, (bounds.height() * MASK_SCALE).ceil() as i32);
            let info = skia_safe::ImageInfo::new(size, skia_safe::ColorType::Alpha8, skia_safe::AlphaType::Premul, None);
            let Some(mut surface) = skia_safe::surfaces::raster(&info, None, None) else { return false };
            let mask = surface.canvas();
            mask.clear(Color::TRANSPARENT);
            mask.scale((MASK_SCALE, MASK_SCALE));
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            paint.set_color(Color::WHITE);
            crate::text_fallback::draw(mask, font, visible, (3.0, bounds.height() * 0.5 + font.size() * 0.32), &paint);
            self.glyphs = surface.image_snapshot().to_shader(
                (skia_safe::TileMode::Decal, skia_safe::TileMode::Decal),
                skia_safe::SamplingOptions::new(skia_safe::FilterMode::Linear, skia_safe::MipmapMode::None),
                &Matrix::scale((MASK_SCALE.recip(), MASK_SCALE.recip())),
            );
            self.text.clear();
            self.text.push_str(text);
            self.ink_width = ink_width;
            self.height = bounds.height();
        }
        let Some(glyphs) = self.glyphs.as_ref() else { return false };

        thread_local! {
            static EFFECT: OnceCell<Option<RuntimeEffect>> = const { OnceCell::new() };
        }
        let [bass, mids, highs] = audio.levels;
        let [r, g, b] = tint.map(|channel| channel / 255.0);
        let values = [
            [bass, mids, highs, f32::from(opacity) / 255.0],
            [r, g, b, 0.0],
            [bounds.width(), bounds.height(), self.ink_width, cue],
            [audio.beat, audio.strength, audio.snap, audio.mid_shape],
            shift.uniforms(),
        ];
        let bytes: [u8; 80] = std::array::from_fn(|i| values[i / 16][i / 4 % 4].to_ne_bytes()[i % 4]);
        let matrix = Matrix::translate((bounds.left, bounds.top));
        let shader = EFFECT.with(|cache| {
            let effect = cache.get_or_init(|| RuntimeEffect::make_for_shader(
                include_str!("../assets/lyric_visualizer.sksl"), None,
            ).map_err(|error| crate::log_island_exit(&format!("Lyric visualizer shader: {error}"), None)).ok())
                .as_ref()?;
            effect.make_shader(skia_safe::Data::new_copy(&bytes), &[glyphs.clone().into()], &matrix)
        });
        let Some(shader) = shader else { return false };
        let mut paint = Paint::default();
        paint.set_shader(shader);
        if music {
            paint.set_blender(spectrum_contrast());
        }
        canvas.draw_rect(bounds, &paint);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skia_safe::{surfaces, EncodedImageFormat, Font, ImageInfo, RRect};

    fn visualizer(style: Style, bands: [f32; VISUAL_BANDS], count: usize) -> Visualizer {
        Visualizer {
            style, count, levels: levels(bands, count, 1.0, 0.9, false),
            accent: [77.0, 214.0, 242.0], sheen: [141.0, 228.0, 241.0],
            music: 1.0, visibility: 1.0, opacity: 1.0, motion: [0.0; 4],
        }
    }

    #[test]
    fn lyric_handoff_interleaves_lines_and_reaches_the_resting_frame() {
        let size = (176, 54);
        let mut surface = surfaces::raster_n32_premul(size).unwrap();
        let mut outgoing = LyricMask::default();
        let mut incoming = LyricMask::default();
        let font = Font::new(skia_safe::FontMgr::default()
            .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(), 14.0);
        let viewport = Rect::from_xywh(18.0, 11.0, 140.0, 32.0);
        let audio = LyricAudio::default();
        let capture = |surface: &mut skia_safe::Surface| {
            surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap()
        };
        let mut draw = |surface: &mut skia_safe::Surface, progress: f32| {
            let canvas = surface.canvas();
            canvas.clear(Color::from_rgb(12, 9, 17));
            let tint = [195.0, 127.0, 253.0];
            assert!(outgoing.draw(canvas, viewport, &font, "Ночь за окном", &audio, tint, 255, 1.0,
                true, LyricShift::Outgoing(progress)));
            assert!(incoming.draw(canvas, viewport, &font, "И город оживает", &audio, tint, 255, 0.0,
                true, LyricShift::Incoming(progress)));
            capture(surface)
        };
        let first = draw(&mut surface, 0.0);
        let middle = draw(&mut surface, 0.50);
        let last = draw(&mut surface, 1.0);
        assert_ne!(first.as_bytes(), middle.as_bytes());
        assert_ne!(middle.as_bytes(), last.as_bytes());
        if let Some(directory) = std::env::var_os("WINDOW_ISLAND_LYRIC_HANDOFF_PREVIEW") {
            let directory = std::path::PathBuf::from(directory);
            for frame in 0..=18 {
                let image = draw(&mut surface, frame as f32 / 18.0);
                std::fs::write(directory.join(format!("frame-{frame:02}.png")), image.as_bytes()).unwrap();
            }
        }
        surface.canvas().clear(Color::from_rgb(12, 9, 17));
        assert!(incoming.draw(surface.canvas(), viewport, &font, "И город оживает", &audio,
            [195.0, 127.0, 253.0], 255, 0.0, true, LyricShift::Still));
        assert_eq!(last.as_bytes(), capture(&mut surface).as_bytes());
    }

    #[test]
    fn lyric_kick_is_immediate_and_rests_without_another_onset() {
        let mut motion = LyricMotion::default();
        let bands = [0.40; VISUAL_BANDS];
        let deep = std::array::from_fn(|i| if i == 1 { 0.7 } else { 0.0 });
        let upper = std::array::from_fn(|i| if i == 3 { 0.7 } else { 0.0 });
        assert!(!motion.step(0.016, None, &bands));
        assert!(motion.step(0.016, Some(0.75), &deep));
        assert_eq!(motion.audio(&bands).beat, 0.0);
        assert_eq!(motion.audio(&bands).snap, 0.0);
        assert!(motion.step(0.135, None, &upper));
        assert!((0.49..=0.51).contains(&motion.audio(&bands).beat));
        assert_eq!(motion.audio(&bands).snap, 0.0);
        assert!(!motion.step(0.135, None, &upper));
        assert_eq!(motion.audio(&bands).strength, 0.0);
        assert!(motion.step(0.016, Some(0.42), &upper));
        assert_eq!(motion.audio(&bands).beat, 0.0);
        assert_eq!(motion.audio(&bands).snap, 1.0);
    }

    #[test]
    fn spectrum_contrast_separates_matching_colors_and_keeps_empty_pixels() {
        let blender = spectrum_contrast().expect("contrast blender compiles");
        let info = ImageInfo::new((2, 1), skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
        let mut surface = surfaces::raster_n32_premul((2, 1)).unwrap();
        let mut paint = Paint::default();
        paint.set_blender(blender);
        for [r, g, b] in [[180, 36, 36], [198, 180, 44], [45, 59, 172], [249, 246, 238]] {
            let color = Color::from_rgb(r, g, b);
            surface.canvas().clear(color);
            paint.set_color(color);
            surface.canvas().draw_rect(Rect::from_wh(1.0, 1.0), &paint);
            paint.set_alpha(0);
            surface.canvas().draw_rect(Rect::from_xywh(1.0, 0.0, 1.0, 1.0), &paint);
            let mut pixels = [0; 8];
            assert!(surface.read_pixels(&info, &mut pixels, 8, (0, 0)));
            let luma = |c: &[u8]| 0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2]);
            assert!((luma(&pixels[..3]) - luma(&[r, g, b])).abs() > 65.0, "{pixels:?}");
            assert_eq!(pixels[4..], [r, g, b, 255]);
        }
    }

    #[test]
    fn musical_gain_preserves_empty_frequency_ranges_at_all_widths() {
        for count in [9, 11, 13, 15] {
            for source in [0, VISUAL_BANDS - 1] {
                let mut bands = [0.0; VISUAL_BANDS];
                bands[source] = 0.4;
                let output = levels(bands, count, 1.0, 1.0, false);
                let destination = if source == 0 { 0 } else { count - 1 };
                assert!(output[destination] > bands[source]);
                assert!(output.iter().enumerate().all(|(index, level)| index == destination || *level == 0.0));
            }
        }
    }

    #[test]
    fn eclipse_splits_only_during_a_sustained_accent_in_its_band() {
        let mut motion = Motion::default();
        let dt = 1.0 / 60.0;
        let bands = [0.75; VISUAL_BANDS];
        let mut eclipse_level = 0.0;
        for _ in 0..60 { motion.step(dt, bands, eclipse_level); }
        assert_eq!(motion.eclipse_gate.split, 0.0);
        eclipse_level = 0.80;
        for _ in 0..6 { motion.step(dt, bands, eclipse_level); }
        assert_eq!(motion.eclipse_gate.split, 0.0);
        for _ in 0..35 { motion.step(dt, bands, eclipse_level); }
        assert!(motion.eclipse_gate.split > 0.85);
        eclipse_level = 0.0;
        for _ in 0..42 { motion.step(dt, bands, eclipse_level); }
        assert!(!motion.eclipse_gate.open);
        let closing = motion.eclipse_gate.split;
        eclipse_level = 0.80;
        for _ in 0..35 { motion.step(dt, bands, eclipse_level); }
        assert!(motion.eclipse_gate.split < closing);
    }

    #[test]
    fn dust_settles_after_the_onset() {
        let mut motion = Motion::default();
        for _ in 0..5 { motion.step(1.0 / 60.0, [0.82; VISUAL_BANDS], 0.0); }
        for _ in 0..38 { motion.step(1.0 / 60.0, [0.0; VISUAL_BANDS], 0.0); }
        assert!(motion.dust_is_settling());
        assert!(motion.dust_burst > motion.onset);
        for _ in 0..120 { motion.step(1.0 / 60.0, [0.0; VISUAL_BANDS], 0.0); }
        assert!(!motion.dust_is_settling());
    }

    #[test]
    fn circular_motion_detects_quiet_treble_over_a_sustained_bass() {
        let mut motion = Motion::default();
        let mut bands = [0.004; VISUAL_BANDS];
        bands[1] = 0.60;
        for _ in 0..180 {
            motion.step(1.0 / 60.0, bands, 0.0);
        }
        assert!(motion.onset < 0.015);
        bands[12] = 0.054;
        for _ in 0..4 {
            motion.step(1.0 / 60.0, bands, 0.0);
        }
        assert!(motion.onset > 0.24, "treble onset {}", motion.onset);
        for _ in 0..120 {
            motion.step(1.0 / 60.0, [0.0; VISUAL_BANDS], 0.0);
        }
        let phase = motion.phase;
        assert!(!motion.step(1.0 / 60.0, [0.0; VISUAL_BANDS], 0.0));
        assert_eq!(motion.phase, phase);
    }

    #[test]
    fn styles_render_distinct_shapes_and_follow_the_bands_at_both_widths() {
        let size = (180, 68);
        let info = ImageInfo::new_n32_premul(size, None);
        let render = |style: Style, width, count, bands| {
            let mut surface = surfaces::raster_n32_premul(size).unwrap();
            let bounds = Rect::from_xywh(18.0, 8.0, width, 48.0);
            surface.canvas().clear(Color::TRANSPARENT);
            let count = if style.uses_motion() { VISUAL_BANDS } else { count };
            assert!(visualizer(style, bands, count).draw_shader(surface.canvas(), bounds, 0.0));
            let mut pixels = vec![0; (size.0 * size.1 * 4) as usize];
            assert!(surface.read_pixels(&info, &mut pixels, size.0 as usize * 4, (0, 0)));
            assert!(pixels.chunks_exact(4).enumerate().all(|(i, pixel)| {
                let x = i % size.0 as usize;
                let y = i / size.0 as usize;
                (x >= 18 && x < 18 + width as usize && (8..56).contains(&y)) || pixel[3] == 0
            }));
            pixels
        };
        let bass = std::array::from_fn(|i| if i < 4 { 1.0 } else { 0.12 });
        let treble = std::array::from_fn(|i| if i >= 11 { 1.0 } else { 0.12 });
        for (width, count) in [(45.0, 9), (130.0, 15)] {
            let mut designs = Vec::new();
            for style in Style::ALL.into_iter().filter(|style| *style != Style::Lyrics) {
                let low = render(style, width, count, bass);
                let high = render(style, width, count, treble);
                assert!(low.chunks_exact(4).filter(|pixel| pixel[3] > 28).count() > 25, "{style:?}");
                assert!(low.chunks_exact(4).zip(high.chunks_exact(4))
                    .filter(|(a, b)| a[3].abs_diff(b[3]) > 25).count() > 35, "{style:?}");
                assert!(!designs.contains(&low), "{style:?}");
                designs.push(low);
            }
        }

        let mut surface = surfaces::raster_n32_premul(size).unwrap();
        let bounds = Rect::from_xywh(18.0, 8.0, 130.0, 48.0);
        let mut red = visualizer(Style::Lenses, [0.6; VISUAL_BANDS], 15);
        red.accent = [242.0, 17.0, 36.0];
        red.sheen = [255.0, 193.0, 198.0];
        assert!(red.draw_shader(surface.canvas(), bounds, 0.0));
        let rgba = ImageInfo::new(size, skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None);
        let pixel = |surface: &mut skia_safe::Surface, x, y| {
            let rgba = rgba.with_dimensions((1, 1));
            let mut pixel = [0; 4];
            assert!(surface.read_pixels(&rgba, &mut pixel, 4, (x, y)));
            pixel
        };
        let left = pixel(&mut surface, 22, 32);
        let right = pixel(&mut surface, 143, 32);
        let top = pixel(&mut surface, 22, 27);
        assert!(right[0] > left[0] + 20 && top[0] > left[0] + 5, "{left:?} {right:?} {top:?}");
        for [r, g, b, a] in [left, right, top] {
            assert!(a > 150 && r > 165 && g < r / 3 && b < r / 3, "{r}, {g}, {b}, {a}");
        }

        let glyph_bounds = Rect::from_wh(180.0, 44.0);
        let render_lyric = |audio: &LyricAudio, cue| {
            let mut surface = surfaces::raster_n32_premul((180, 44)).unwrap();
            let mut mask = LyricMask::default();
            let font = Font::new(skia_safe::FontMgr::default()
                .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(), 16.0);
            assert!(mask.draw(surface.canvas(), glyph_bounds, &font, "Feel the sound beyond the window", audio,
                [242.0, 40.0, 120.0], 255, cue, false, LyricShift::Still));
            surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap()
        };
        let quiet = LyricAudio::default();
        let silent = render_lyric(&quiet, 0.35);
        let bass = LyricAudio { levels: [0.85, 0.0, 0.0], beat: 0.18, strength: 0.7, ..LyricAudio::default() };
        let mids = LyricAudio { levels: [0.0, 0.85, 0.0], ..LyricAudio::default() };
        let highs = LyricAudio { levels: [0.0, 0.0, 0.85], ..LyricAudio::default() };
        let rendered = [&bass, &mids, &highs].map(|audio| render_lyric(audio, 0.35));
        for (index, frame) in rendered.iter().enumerate() {
            assert_ne!(silent.as_bytes(), frame.as_bytes());
            assert!(rendered[..index].iter().all(|other| other.as_bytes() != frame.as_bytes()));
        }
        let snap = LyricAudio { snap: 1.0, ..bass };
        let lower_mid = LyricAudio { mid_shape: -1.0, ..mids };
        let upper_mid = LyricAudio { mid_shape: 1.0, ..mids };
        assert_ne!(render_lyric(&snap, 0.35).as_bytes(), rendered[0].as_bytes());
        assert_ne!(render_lyric(&lower_mid, 0.35).as_bytes(), render_lyric(&upper_mid, 0.35).as_bytes());
        let after_hit = LyricAudio { beat: 1.0, strength: 0.0, ..bass };
        assert_ne!(render_lyric(&after_hit, 0.35).as_bytes(), rendered[0].as_bytes());
        assert_ne!(render_lyric(&quiet, 0.15).as_bytes(), render_lyric(&quiet, 0.85).as_bytes());

        if let Some(directory) = std::env::var_os("WINDOW_ISLAND_MOTION_PREVIEW") {
            let directory = std::path::PathBuf::from(directory);
            let mut surface = surfaces::raster_n32_premul((580, 152)).unwrap();
            let font = Font::new(skia_safe::FontMgr::default()
                .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(), 15.0);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            let mut motion = Motion::default();
            for frame in 0..96 {
                let t = frame as f32 / 24.0;
                let pulse = (-8.4 * (t % 0.53)).exp();
                let bands = std::array::from_fn(|i| {
                    let p = i as f32 / 14.0;
                    let level = 0.24 + 0.38 * pulse * (1.0 - p) + 0.19 * (4.4 * t + p * 13.0).sin();
                    let level = if i == 2 { if (0.78..2.1).contains(&t) { 0.77 } else { 0.14 } } else { level };
                    level.clamp(0.0, 1.0)
                });
                motion.step(1.0 / 24.0, bands, bands[2]);
                let canvas = surface.canvas();
                canvas.clear(Color::from_rgb(19, 20, 25));
                for (column, style) in [Style::Vortex, Style::Eclipse, Style::Dust, Style::Membrane].into_iter().enumerate() {
                    let x = 10.0 + column as f32 * 143.0;
                    let pill = Rect::from_xywh(x, 14.0, 130.0, 100.0);
                    paint.set_color(Color::from_rgb(5, 6, 9));
                    canvas.draw_rrect(RRect::new_rect_xy(pill, 21.0, 21.0), &paint);
                    let mut meter = visualizer(style, bands, 15);
                    meter.motion = motion.uniforms();
                    meter.draw(canvas, Rect::from_xywh(x + 5.0, 19.0, 120.0, 90.0));
                    paint.set_color(Color::WHITE);
                    let width = font.measure_str(style.label(), None).0;
                    canvas.draw_str(style.label(), (pill.center_x() - width / 2.0, 136.0), &font, &paint);
                }
                let png = surface.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
                std::fs::write(directory.join(format!("frame-{frame:03}.png")), png.as_bytes()).unwrap();
            }
        }

        if let Some(path) = std::env::var_os("WINDOW_ISLAND_VISUALIZER_PREVIEW") {
            let track: Vec<_> = (0..24_000).map(|i| {
                let t = i as f32 / 48_000.0;
                let s = |frequency: f32| (t * frequency * std::f32::consts::TAU).sin();
                0.65 * s(70.0) * (-t * 13.0).exp()
                    + 0.32 * s(930.0) * (1.0 - (-t * 8.0).exp())
                    + 0.34 * s(5900.0) * (0.5 + 0.5 * (21.0 * t).cos())
            }).collect();
            let mut frames = Vec::new();
            crate::audio_meter::preview_spectrum(&track, |_, bands, _| frames.push(bands));
            let mut sheet = surfaces::raster_n32_premul((704, 726)).unwrap();
            let canvas = sheet.canvas();
            canvas.clear(Color::from_rgb(19, 20, 25));
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            let font = Font::new(skia_safe::FontMgr::default()
                .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(), 16.0);
            for (row, style) in Style::ALL.into_iter().enumerate() {
                let top = 21.0 + row as f32 * 88.0;
                paint.set_color(Color::WHITE);
                canvas.draw_str(style.label(), (22.0, top + 33.0), &font, &paint);
                for (column, index) in [1, 5, 11].into_iter().enumerate() {
                    let x = 138.0 + column as f32 * 182.0;
                    let pill = Rect::from_xywh(x, top, 157.0, 62.0);
                    paint.set_color(Color::from_rgb(3, 5, 8));
                    canvas.draw_rrect(RRect::new_rect_xy(pill, 23.0, 23.0), &paint);
                    let mut meter = visualizer(style, frames[index], 15);
                    if column < 2 {
                        meter.accent = [248.0, 19.0, 40.0];
                        meter.sheen = [255.0, 192.0, 198.0];
                    }
                    let bounds = Rect::from_xywh(x + 13.5, top + 5.0, 130.0, if style == Style::Lyrics { 42.0 } else { 52.0 });
                    if style == Style::Lyrics {
                        let text = "Feel the sound as it moves";
                        let mut mask = LyricMask::default();
                        let audio = LyricAudio {
                            levels: visual_frequency_groups(&frames[index]).map(peak),
                            beat: [0.02, 0.34, 0.80][column],
                            strength: [0.92, 0.72, 0.19][column],
                            snap: [0.05, 0.95, 0.25][column],
                            mid_shape: lyric_mid_shape(&frames[index]),
                        };
                        assert!(mask.draw(canvas, bounds, &font, text, &audio, meter.accent, 255, [0.05, 0.48, 0.94][column], false, LyricShift::Still));
                        paint.set_color(Color::from_rgb(210, 216, 226));
                        let mut caption = font.clone();
                        caption.set_size(10.0);
                        canvas.draw_str(text, (bounds.left + 5.0, bounds.bottom + 5.0), &caption, &paint);
                    } else {
                        meter.draw(canvas, bounds);
                    }
                }
            }
            let png = sheet.image_snapshot().encode(None, EncodedImageFormat::PNG, None).unwrap();
            std::fs::write(path, png.as_bytes()).unwrap();
        }
    }
}
