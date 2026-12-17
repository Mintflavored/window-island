use skia_safe::{gradient_shader, Canvas, Color, FilterMode, Matrix, MipmapMode, Paint, Rect, SamplingOptions, Surface, TileMode};
use std::time::{Duration, Instant};

type Accent = [f32; 3];
const RIPPLE_LIFE: f32 = 0.50;
const BEAT_BEAM_LIFE: f32 = 0.155;
const BEAT_BEAM_ECHO_DELAY: f32 = 0.034;
const BEAT_BEAM_SITES: [(f32, f32, f32); 6] = [
    (0.17, -0.57, 0.82),
    (0.84, 0.86, 0.51),
    (0.43, -0.13, 0.99),
    (0.04, -0.91, 0.42),
    (0.68, 0.40, 0.91),
    (0.96, 0.71, 0.70),
];

#[derive(Clone, Copy, Default)]
struct BeatBeam {
    age: f32,
    strength: f32,
    site: usize,
    highs: f32,
}

#[derive(Clone, Copy, Default)]
struct Ripple {
    age: f32,
    strength: f32,
    energy: MusicEnergy,
}

#[derive(Clone, Copy, Default)]
struct MusicEnergy {
    bass: f32,
    mids: f32,
    highs: f32,
}

impl MusicEnergy {
    fn update(&mut self, bands: [f32; 9], dt: f32) {
        let group = |levels: &[f32]| {
            let peak = levels.iter().copied().fold(0.0f32, f32::max);
            let average = levels.iter().sum::<f32>() / levels.len() as f32;
            let level = (0.67 * peak + 0.33 * average - 0.025).max(0.0);
            (1.9 * level / (1.0 + 0.65 * level)).min(1.0)
        };
        let follow = |value: &mut f32, target: f32, rise: f32, fall: f32| {
            let speed = if target > *value { rise } else { fall };
            *value += (target - *value) * (1.0 - (-speed * dt).exp());
            if *value < 0.001 {
                *value = 0.0;
            }
        };
        let [bass, mids, highs] = crate::audio_meter::motion_frequency_groups(&bands).map(group);
        follow(&mut self.bass, bass, 23.0, 6.0);
        follow(&mut self.mids, mids, 13.0, 4.7);
        follow(&mut self.highs, highs, 27.0, 7.0);
    }

    fn drive(&self) -> f32 {
        (0.50 * self.bass + 0.73 * self.mids + 0.33 * self.highs).clamp(0.0, 1.0)
    }
}

#[derive(Default)]
struct ShaderRhythm {
    phase: f32,
    level: [f32; 3],
    reference: [f32; 3],
    hit: f32,
    echo: f32,
}

impl ShaderRhythm {
    fn step(&mut self, bands: [f32; 9], dt: f32) {
        let group = |levels: &[f32]| {
            let peak = levels.iter().copied().fold(0.0, f32::max);
            let mean = levels.iter().sum::<f32>() / levels.len() as f32;
            (peak * 0.67 + mean * 0.33 - 0.016).max(0.0)
        };
        let targets = crate::audio_meter::motion_frequency_groups(&bands).map(group);
        let follow = |current: &mut f32, target: f32, attack: f32, release: f32| {
            let rate = if target > *current { attack } else { release };
            *current += (target - *current) * (1.0 - (-rate * dt).exp());
            if *current < 0.001 {
                *current = 0.0;
            }
        };
        let mut accents = [0.0; 3];
        for (index, target) in targets.into_iter().enumerate() {
            follow(&mut self.level[index], target, 59.0, 15.0 + index as f32 * 4.0);
            let reference = self.reference[index];
            accents[index] = ((self.level[index] - reference - 0.013)
                / (0.067 + 0.25 * reference)).clamp(0.0, 1.0);
            follow(&mut self.reference[index], self.level[index], 5.2, 4.5);
        }
        let [bass_hit, mid_hit, high_hit] = accents;
        follow(&mut self.hit, bass_hit.max(mid_hit * 0.86).max(high_hit * 0.76), 72.0, 18.0);
        follow(&mut self.echo, self.hit, 11.0, 7.0);
        let [bass, mids, highs] = self.strengths();
        self.phase = (self.phase + dt * (0.28 * bass + 0.30 * mids + 0.11 * highs
            + 0.56 * self.hit)).fract();
    }

    fn strengths(&self) -> [f32; 3] {
        self.level.map(|level| level / (0.34 + 0.66 * level))
    }
}

#[derive(Default)]
pub(super) struct GradientMotion {
    phase: f32,
    ripples: [Ripple; 2],
    next_ripple: usize,
    energy: MusicEnergy,
    shader_rhythm: ShaderRhythm,
    beat_beams: [BeatBeam; 4],
    next_beat_beam: usize,
    beat_beam_site: usize,
}

impl GradientMotion {
    fn fade_ripples(&mut self, dt: f32) {
        for ripple in &mut self.ripples {
            ripple.age += dt;
            if ripple.age >= RIPPLE_LIFE {
                *ripple = Ripple::default();
            }
        }
    }


    fn advance_beat_beams(&mut self, dt: f32) {
        for flash in &mut self.beat_beams {
            if flash.strength > 0.0 {
                flash.age += dt;
                if flash.age >= BEAT_BEAM_LIFE + BEAT_BEAM_ECHO_DELAY {
                    *flash = BeatBeam::default();
                }
            }
        }
    }

    pub fn start_beat_beam(&mut self, strength: f32) {
        self.beat_beams[self.next_beat_beam] = BeatBeam {
            age: 0.0,
            strength,
            site: self.beat_beam_site,
            highs: self.energy.highs,
        };
        self.next_beat_beam = (self.next_beat_beam + 1) % self.beat_beams.len();
        self.beat_beam_site = (self.beat_beam_site + 1) % BEAT_BEAM_SITES.len();
    }

    pub fn settle(&mut self, dt: f32) {
        self.energy.update([0.0; 9], dt);
        self.shader_rhythm.step([0.0; 9], dt);
        self.fade_ripples(dt);
        self.advance_beat_beams(dt);
    }

    pub fn spotlight_visibility(&self, pulse: f32) -> f32 {
        smooth(0.0, 0.24, self.energy.drive() + 0.33 * pulse)
    }

    pub fn step(&mut self, dt: f32, onset: Option<f32>, intensity: f32, bands: [f32; 9]) {
        self.energy.update(bands, dt);
        self.shader_rhythm.step(bands, dt);
        self.phase = (self.phase + dt / 11.0 * (1.0 + 1.15 * intensity)
            * (2.20 * self.energy.drive() + 0.12 * self.energy.bass)).fract();
        self.fade_ripples(dt);
        self.advance_beat_beams(dt);
        if let Some(strength) = onset {
            self.ripples[self.next_ripple] = Ripple { age: 0.0, strength, energy: self.energy };
            self.next_ripple ^= 1;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Palette {
    background: Accent,
    accents: [Accent; 2],
    spectrum: Accent,
    detail: Option<(Accent, f32)>,
}

const BACKDROP_FRAME: Duration = Duration::from_nanos(33_333_333);
const BACKDROP_TOLERANCE: Duration = Duration::from_micros(450);

#[derive(Clone, Copy, PartialEq)]
struct BackdropKey {
    bounds: (f32, f32),
    scale: f32,
    radius: f32,
    style: Option<super::MusicStyle>,
    tint_scene: bool,
    palette: Palette,
    intensity: f32,
}

#[derive(Default)]
pub(super) struct MusicBackdrop {
    key: Option<BackdropKey>,
    surface: Option<Surface>,
    next_frame: Option<Instant>,
}

impl MusicBackdrop {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn draw(
        &mut self, canvas: &Canvas, bounds: Rect, radius: f32, scale: f32, now: Instant,
        palette: Palette, motion: &GradientMotion, pulse: f32, opacity: f32, intensity: f32,
        style: Option<super::MusicStyle>, tint_scene: bool, cacheable: bool,
    ) {
        let direct = || palette.draw_music(canvas, bounds, radius, motion, pulse, opacity, intensity, style, tint_scene);
        let width = bounds.width();
        let height = bounds.height();
        if !cacheable || bounds.is_empty() || width * scale * height * scale > 350_000.0 {
            self.clear();
            direct();
            return;
        }
        // The soft Classic background is composited below full-resolution
        // content and clipped to the capsule on the destination canvas.
        let scale = if style == Some(super::MusicStyle::Classic) { scale * 0.5 } else { scale };
        let key = BackdropKey { bounds: (width, height), scale, radius, style, tint_scene, palette, intensity };
        if self.key != Some(key) {
            // Animated dimensions and palette are drawn directly until they settle.
            self.clear();
            self.key = Some(key);
            direct();
            return;
        }
        if self.surface.is_none() {
            let pixels = ((width * scale).ceil() as i32, (height * scale).ceil() as i32);
            self.surface = canvas.new_surface(&canvas.image_info().with_dimensions(pixels), None);
        }
        let Some(surface) = self.surface.as_mut() else {
            direct();
            return;
        };
        if self.next_frame.is_none_or(|due| now + BACKDROP_TOLERANCE >= due) {
            let layer = surface.canvas();
            layer.clear(Color::TRANSPARENT);
            layer.save();
            layer.scale((scale, scale));
            palette.draw_music(layer, Rect::from_wh(width, height), radius, motion, pulse, 1.0, intensity, style, tint_scene);
            layer.restore();
            self.next_frame = Some(self.next_frame.map_or(now, |due| {
                if now >= due + BACKDROP_FRAME { now } else { due }
            }) + BACKDROP_FRAME);
        }
        let mut paint = Paint::default();
        paint.set_alpha_f(opacity);
        canvas.save();
        canvas.clip_rect(bounds, None, false);
        canvas.translate((bounds.left, bounds.top));
        canvas.scale((scale.recip(), scale.recip()));
        surface.draw(canvas, (0.0, 0.0), SamplingOptions::new(FilterMode::Linear, MipmapMode::None), Some(&paint));
        canvas.restore();
    }
}

impl Palette {
    pub const NEUTRAL: Self = Self {
        background: [76.0; 3],
        accents: [[190.0; 3], [122.0; 3]],
        spectrum: [202.0; 3],
        detail: None,
    };

    pub fn from_cover(image: Option<&skia_safe::Image>) -> Self {
        const SIDE: usize = 24;
        let Some(image) = image else { return Self::NEUTRAL };
        let Some(mut sample) = skia_safe::surfaces::raster_n32_premul((SIDE as i32, SIDE as i32)) else {
            return Self::NEUTRAL;
        };
        let canvas = sample.canvas();
        canvas.clear(Color::TRANSPARENT);
        canvas.draw_image_rect_with_sampling_options(
            image,
            None,
            Rect::from_wh(SIDE as f32, SIDE as f32),
            super::image_sampling(),
            &Paint::default(),
        );
        let info = skia_safe::ImageInfo::new(
            (SIDE as i32, SIDE as i32),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Unpremul,
            None,
        );
        let mut pixels = [0; SIDE * SIDE * 4];
        if !sample.read_pixels(&info, &mut pixels, SIDE * 4, (0, 0)) {
            return Self::NEUTRAL;
        }
        Self::from_pixels(&pixels)
    }

    fn from_pixels(pixels: &[u8]) -> Self {
        #[derive(Clone, Copy, Default)]
        struct Bucket {
            weight: f32,
            sum: Accent,
        }
        let mut buckets = [Bucket::default(); 216];
        let mut visible = 0.0;
        let mut shadows = 0.0;
        for pixel in pixels.chunks_exact(4).filter(|pixel| pixel[3] >= 128) {
            let rgb = [pixel[0] as f32, pixel[1] as f32, pixel[2] as f32];
            let weight = f32::from(pixel[3]) / 255.0;
            visible += weight;
            if peak(rgb) < 36.0 {
                shadows += weight;
                continue;
            }
            let bucket = |value: u8| usize::from(value / 43).min(5);
            let bin = &mut buckets[bucket(pixel[0]) * 36 + bucket(pixel[1]) * 6 + bucket(pixel[2])];
            bin.weight += weight;
            for (sum, channel) in bin.sum.iter_mut().zip(rgb) {
                *sum += channel * weight;
            }
        }

        let candidates: Vec<_> = buckets.into_iter().filter(|bin| bin.weight > 0.0)
            .map(|bin| (bin.sum.map(|sum| sum / bin.weight), bin.weight))
            .collect();
        // Nearby shades support the same color even when they fall into different bins.
        let supported: Vec<_> = candidates.iter().map(|&(color, _)| {
            let mut coverage = 0.0;
            let mut sum = [0.0; 3];
            for &(neighbor, area) in &candidates {
                let weight = area * (1.0 - smooth(18.0, 60.0, distance(color, neighbor)));
                coverage += weight;
                for (sum, channel) in sum.iter_mut().zip(neighbor) {
                    *sum += channel * weight;
                }
            }
            (sum.map(|channel| channel / coverage), coverage)
        }).collect();
        let base_score = |color: Accent, area: f32| area * (0.74 + 0.26 * chroma(color));
        let Some(&(dominant, coverage)) = supported.iter().max_by(|a, b| {
            base_score(a.0, a.1).total_cmp(&base_score(b.0, b.1))
        }) else {
            return Self::NEUTRAL;
        };
        let dark_base = shadows >= visible * 0.34 && shadows >= coverage * 1.15;
        let background = if dark_base { [0.0; 3] } else { dominant };

        let min_coverage = (coverage * 0.065).max(1.0);
        let choose_accent = |references: &[Accent], minimum: f32| supported.iter()
            .filter_map(|&(source, area)| {
                let color = brighten(source);
                let separation = references.iter().map(|other| tint_distance(color, *other))
                    .fold(f32::INFINITY, f32::min);
                if area < minimum || separation < 52.0
                    || references.iter().any(|&other| similar_hue(color, other))
                {
                    return None;
                }
                let score = area.sqrt() * (0.32 + 0.68 * smooth(0.06, 0.55, chroma(color)))
                    * (0.82 + 0.18 * smooth(52.0, 160.0, separation));
                Some((color, score))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(color, _)| color);

        let base_tone = brighten(background);
        let first = choose_accent(&[base_tone], min_coverage);
        let second = first.and_then(|color| choose_accent(&[base_tone, color], min_coverage));
        let detail = first.zip(second).filter(|_| dark_base).and_then(|(first, second)| {
            choose_accent(&[base_tone, first, second], min_coverage.max(visible * 0.025))
                .map(|color| (color, 1.0))
        });
        let accents = match (first, second) {
            (Some(first), Some(second)) => [first, second],
            (Some(first), None) => [first, base_tone.map(|channel| channel * 0.82)],
            (None, _) => {
                let soft = base_tone.map(|channel| channel * 0.82 + luma(base_tone) * 0.18);
                [base_tone, soft.map(|channel| channel * 0.68)]
            }
        };
        let spectrum = supported.iter().copied()
            .filter(|(_, area)| *area >= min_coverage)
            .max_by(|a, b| {
                let score = |(color, area): (Accent, f32)| {
                    area.sqrt() * (0.08 + 0.92 * smooth(0.06, 0.65, chroma(color)))
                };
                score(*a).total_cmp(&score(*b))
            })
            .map_or(background, |(color, _)| color);
        Self { background, accents, spectrum, detail }
    }

    pub fn blend(self, to: Self, amount: f32) -> Self {
        Self {
            background: mix(self.background, to.background, amount),
            accents: std::array::from_fn(|i| mix(self.accents[i], to.accents[i], amount)),
            spectrum: mix(self.spectrum, to.spectrum, amount),
            detail: match (self.detail, to.detail) {
                (Some((from, a)), Some((to, b))) => {
                    Some((mix(from, to, amount), a + (b - a) * amount))
                }
                (Some((color, alpha)), None) if amount < 1.0 => Some((color, alpha * (1.0 - amount))),
                (None, Some((color, alpha))) if amount > 0.0 => Some((color, alpha * amount)),
                _ => None,
            },
        }
    }

    pub fn primary(self) -> Accent {
        self.accents[0]
    }

    pub fn spectrum_accent(self) -> Accent {
        let gain = (242.0 / peak(self.spectrum).max(1.0)).max(1.0);
        self.spectrum.map(|channel| (channel * gain).min(255.0))
    }

    pub fn spectrum_tint(self) -> Accent {
        // Use the available headroom in the cover hue before adding any neutral light.
        let gain = (204.0 / luma(self.spectrum).max(1.0))
            .min(255.0 / peak(self.spectrum).max(1.0))
            .max(1.0);
        lift_luma(self.spectrum.map(|channel| channel * gain), 204.0)
    }

    fn highlight_accents(self) -> [Accent; 2] {
        [lift_luma(self.accents[0], 193.0), lift_luma(self.accents[1], 176.0)]
    }

    pub fn draw_music(
        self, canvas: &Canvas, bounds: Rect, radius: f32, motion: &GradientMotion,
        pulse: f32, opacity: f32, intensity: f32, style: Option<super::MusicStyle>, cover_color: bool,
    ) {
        if bounds.is_empty() || opacity <= 0.001 {
            return;
        }
        let mut paint = Paint::default();
        if let Some(style) = style.filter(|style| style.has_scene()) {
            let tint = cover_color.then(|| {
                let peak = peak(self.spectrum).max(1.0);
                lift_luma(self.spectrum.map(|channel| channel * 255.0 / peak), 140.0)
            });
            Self::draw_scene_shader(canvas, bounds, motion, pulse, opacity, style, tint, &mut paint);
        } else if !self.draw_capsule_shader(canvas, bounds, radius, motion, pulse, opacity, intensity,
                style.unwrap_or(super::MusicStyle::Classic), true) {
            paint.set_color(effect_color(background_tone(self.background), opacity));
            canvas.draw_rect(bounds, &paint);
        }
    }

    fn draw_capsule_shader(
        self, canvas: &Canvas, bounds: Rect, radius: f32, motion: &GradientMotion,
        pulse: f32, opacity: f32, intensity: f32, style: super::MusicStyle, background: bool,
    ) -> bool {
        thread_local! {
            static CAPSULE: std::cell::OnceCell<Option<skia_safe::RuntimeEffect>> = const { std::cell::OnceCell::new() };
        }
        let MusicEnergy { bass, mids, highs } = motion.energy;
        let ground = background_tone(self.background).map(|channel| channel * (1.0 + 0.26 * intensity));
        let [first, second]: [Accent; 2] = std::array::from_fn(|index| {
            let color = self.accents[index];
            let vivid = smooth(0.10, 0.66, chroma(color));
            let target = [144.0, 97.0][index] + [24.0, 17.0][index] * intensity
                + [11.0, 3.0][index] * vivid;
            glow_tone(color, target, 230.0 + 25.0 * vivid)
        });
        let (detail, weight) = self.detail.unwrap_or(([0.0; 3], 0.0));
        let detail = glow_tone(detail, 122.0 + 12.0 * intensity, 255.0);
        let [ink_a, ink_b] = self.highlight_accents();
        let beat = |index: usize| {
            let ripple = motion.ripples[index];
            [(ripple.age / RIPPLE_LIFE).clamp(0.0, 1.0), ripple.strength, ripple.energy.bass, ripple.energy.mids]
        };
        let values = [
            [motion.phase, pulse, opacity, f32::from(background)],
            [bass, mids, highs, intensity],
            [bounds.width(), bounds.height(), radius, style as u32 as f32],
            rgb_uniform(ground, weight, 1.0),
            rgb_uniform(first, 0.0, 0.82),
            rgb_uniform(second, 0.0, 0.82),
            rgb_uniform(detail, 0.0, 0.82),
            rgb_uniform(ink_a, 0.0, 1.0),
            rgb_uniform(ink_b, 0.0, 1.0),
            beat(0),
            beat(1),
        ];
        let bytes: [u8; 176] = std::array::from_fn(|index| values[index / 16][index / 4 % 4].to_ne_bytes()[index % 4]);
        CAPSULE.with(|cache| paint_runtime_shader(cache, include_str!("../assets/music_capsule.sksl"),
            "Music capsule", canvas, bounds, &bytes, Matrix::translate((bounds.left, bounds.top))))
    }

    #[cfg(test)]
    fn draw(self, canvas: &Canvas, bounds: Rect, motion: &GradientMotion, pulse: f32, opacity: f32, intensity: f32) {
        assert!(self.draw_capsule_shader(canvas, bounds, 0.0, motion, pulse, opacity, intensity,
            super::MusicStyle::Classic, true));
    }

    #[cfg(test)]
    fn draw_effect(
        self, canvas: &Canvas, bounds: Rect, radius: f32, motion: &GradientMotion,
        pulse: f32, opacity: f32, style: super::MusicStyle,
    ) {
        if style.has_scene() {
            assert!(Self::draw_runtime_scene(canvas, bounds, motion, pulse, opacity, false, style, None, &mut Paint::default()));
        } else {
            assert!(self.draw_capsule_shader(canvas, bounds, radius, motion, pulse, opacity,
                style.intensity(), style, false));
        }
    }

    fn draw_scene_shader(
        canvas: &Canvas, bounds: Rect, motion: &GradientMotion, pulse: f32, alpha: f32,
        style: super::MusicStyle, tint: Option<Accent>, paint: &mut Paint,
    ) {
        let gpu_detail = canvas.recording_context().is_some();
        if Self::draw_runtime_scene(canvas, bounds, motion, pulse, alpha, gpu_detail, style, tint, paint) {
            return;
        }

        let tint = match style {
            super::MusicStyle::RedNoise => [225.0, 19.0, 39.0],
            _ => [198.0, 205.0, 214.0],
        };
        scene_sky(canvas, bounds, paint, [12.0, 12.0, 23.0], [5.0, 7.0, 14.0], alpha);
        let phase = motion.phase * std::f32::consts::TAU;
        glow(canvas, bounds, paint, (0.28 + 0.08 * phase.sin(), 0.52),
            (0.35, 0.65), tint, alpha * (0.24 + 0.30 * pulse));
        paint.set_shader(None);
    }

    fn draw_runtime_scene(
        canvas: &Canvas, bounds: Rect, motion: &GradientMotion, pulse: f32,
        alpha: f32, gpu_detail: bool, style: super::MusicStyle, tint: Option<Accent>, paint: &mut Paint,
    ) -> bool {
        use skia_safe::RuntimeEffect;
        use std::cell::OnceCell;
        use super::MusicStyle;
        thread_local! {
            static SCENES: [OnceCell<Option<RuntimeEffect>>; 3] = [const { OnceCell::new() }; 3];
        }
        let (index, source) = match style {
            MusicStyle::Trajectories => (0, include_str!("../assets/trajectory.sksl")),
            MusicStyle::RedNoise => (1, include_str!("../assets/red_noise.sksl")),
            MusicStyle::Crt => (2, include_str!("../assets/crt.sksl")),
            _ => unreachable!("only shader scenes use draw_runtime_scene"),
        };

        let rhythm = &motion.shader_rhythm;
        let [bass, mids, highs] = rhythm.strengths();
        let kick = rhythm.hit.max(pulse * 0.92);
        let afterglow = motion.ripples.iter().map(|ripple| {
            let time = (ripple.age / RIPPLE_LIFE).clamp(0.0, 1.0);
            ripple.strength * smooth(0.0, 0.16, time) * (1.0 - time).powi(2)
        }).fold(rhythm.echo * 0.75, f32::max);
        let [r, g, b, weight] = tint.map_or([0.0; 4], |tint| rgb_uniform(tint, 1.0, 1.0));
        let values = [
            rhythm.phase * std::f32::consts::TAU, kick, afterglow, alpha,
            bass, mids, highs, if gpu_detail { 1.0 } else { 0.0 },
            bounds.width(), bounds.height(),
            r, g, b, weight,
        ];
        let bytes: [u8; 56] = std::array::from_fn(|index| values[index / 4].to_ne_bytes()[index % 4]);
        let matrix = Matrix::scale_translate((bounds.width(), bounds.height()), (bounds.left, bounds.top));
        let shader = SCENES.with(|effects| {
            let effect = effects[index].get_or_init(|| RuntimeEffect::make_for_shader(source, None)
                .map_err(|error| super::log_island_exit(&format!("{style:?} shader: {error}"), None))
                .ok()).as_ref()?;
            effect.make_shader(skia_safe::Data::new_copy(&bytes), &[], &matrix)
        });
        let Some(shader) = shader else { return false };
        paint.set_color(Color::WHITE);
        paint.set_shader(shader);
        canvas.draw_rect(bounds, paint);
        paint.set_shader(None);
        true
    }

    fn draw_beat_beams(self, canvas: &Canvas, capsule: Rect, radius: f32, motion: &GradientMotion, opacity: f32) {
        for flash in motion.beat_beams {
            if flash.strength <= 0.0 {
                continue;
            }
            let tint = self.accents[flash.site % 2];
            draw_beat_beam(canvas, capsule, radius, flash, tint, opacity);
            if flash.strength >= 0.65 {
                let echo = BeatBeam {
                    age: flash.age - BEAT_BEAM_ECHO_DELAY,
                    strength: flash.strength * 0.55,
                    site: (flash.site + 3) % BEAT_BEAM_SITES.len(),
                    ..flash
                };
                draw_beat_beam(canvas, capsule, radius, echo, self.accents[1 - flash.site % 2], opacity);
            }
        }
    }

    pub fn draw_spotlights(self, canvas: &Canvas, capsule: Rect, radius: f32, motion: &GradientMotion, pulse: f32, opacity: f32) {
        let phase = motion.phase * std::f32::consts::TAU;
        let MusicEnergy { bass, mids, highs } = motion.energy;
        let highlights = Self { accents: self.highlight_accents(), ..self };
        for (index, accent) in highlights.accents.into_iter().enumerate() {
            let side = if index == 0 { -1.0 } else { 1.0 };
            let origin = (capsule.center_x() + side * capsule.width() * 0.23, capsule.bottom - 9.0);
            let angle = beam_angle(side, phase, mids);
            let length = 150.0 + 30.0 * pulse + 47.0 * bass + 14.0 * (phase + side).cos();
            draw_beam(canvas, origin, angle, length, Beam {
                color: accent,
                edge: highlights.accents[1 - index],
                strength: opacity * (0.34 + 0.23 * pulse + 0.38 * highs),
                aperture: 42.0 + 18.0 * mids + 22.0 * bass,
                shimmer: highs,
                front: motion.ripples[index],
            });
        }
        highlights.draw_beat_beams(canvas, capsule, radius, motion, opacity);
    }
}

fn scene_sky(canvas: &Canvas, bounds: Rect, paint: &mut Paint, top: Accent, bottom: Accent, alpha: f32) {
    let colors = [effect_color(top, alpha), effect_color(bottom, alpha)];
    if let Some(shader) = gradient_shader::linear(
        ((bounds.left, bounds.top), (bounds.left, bounds.bottom)), colors.as_slice(),
        None, TileMode::Clamp, None, None,
    ) {
        paint.set_color(Color::WHITE);
        paint.set_shader(shader);
        canvas.draw_rect(bounds, paint);
        paint.set_shader(None);
    }
}

fn effect_color(accent: Accent, strength: f32) -> Color {
    let [r, g, b] = accent.map(|channel| channel.clamp(0.0, 255.0) as u8);
    Color::from_argb((255.0 * strength.clamp(0.0, 1.0)).round() as u8, r, g, b)
}

fn smooth(start: f32, end: f32, value: f32) -> f32 {
    let t = ((value - start) / (end - start)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}



pub(super) fn music_light_bounds(capsule: Rect) -> Rect {
    // The main cones reach 241 px with up to 86 px of lateral spread.
    // Beat beams start closer to the edges and reach 181 px with a 23 px fringe.
    let side = (258.0 - capsule.width() * 0.27).max(186.0) + 4.0;
    Rect::from_ltrb(
        capsule.left - side, capsule.bottom - 52.0,
        capsule.right + side, capsule.bottom + 262.0,
    )
}

fn beat_beam_origin(capsule: Rect, radius: f32, position: f32) -> (f32, f32) {
    let inset = (radius + 4.0).min(capsule.width() / 2.0);
    (capsule.left + inset + (capsule.width() - 2.0 * inset) * position, capsule.bottom - 1.0)
}

fn draw_beat_beam(canvas: &Canvas, capsule: Rect, radius: f32, beam: BeatBeam, tint: Accent, opacity: f32) {
    if !(0.0..BEAT_BEAM_LIFE).contains(&beam.age) {
        return;
    }
    let attack = smooth(0.0, 0.012, beam.age);
    let fade = 1.0 - smooth(0.022, BEAT_BEAM_LIFE, beam.age);
    let gain = opacity * attack * fade * fade * (0.74 + beam.strength * 0.26);
    if gain < 0.006 {
        return;
    }
    let (position, dx, dy) = BEAT_BEAM_SITES[beam.site];
    let origin = beat_beam_origin(capsule, radius, position);
    let length = (100.0 + beam.strength * 81.0) * (0.73 + 0.27 * smooth(0.0, 0.045, beam.age));
    let core = mix(tint, [255.0, 251.0, 255.0], 0.78 + 0.19 * beam.highs);

    let angle = dy.atan2(dx).to_degrees() - 90.0;
    let uniforms = [
        [length, 23.0, gain, beam.highs],
        [0.0, 0.0, 1.0, beam.strength],
        rgb_uniform(tint, 0.0, 1.0),
        rgb_uniform(core, 0.0, 1.0),
    ];
    draw_light_shader(canvas, origin, angle, uniforms);
}

fn beam_angle(side: f32, phase: f32, mids: f32) -> f32 {
    let sweep = phase + 0.8 * side;
    -side * (14.0 + (21.0 + 29.0 * mids) * sweep.sin() + 8.0 * (2.0 * sweep - 0.3).cos())
}

struct Beam {
    color: Accent,
    edge: Accent,
    strength: f32,
    aperture: f32,
    shimmer: f32,
    front: Ripple,
}

fn draw_beam(canvas: &Canvas, origin: (f32, f32), angle: f32, length: f32, beam: Beam) {
    let time = (beam.front.age / RIPPLE_LIFE).clamp(0.0, 1.0);
    let sweep = 0.03 + time * 0.93;
    let crest = beam.front.strength * smooth(0.0, 0.09, time) * (1.0 - smooth(0.40, 0.98, time));
    let uniforms = [
        [length, beam.aperture, beam.strength, beam.shimmer],
        [sweep, crest, 0.0, 0.0],
        rgb_uniform(beam.color, 0.0, 1.0),
        rgb_uniform(beam.edge, 0.0, 1.0),
    ];
    draw_light_shader(canvas, origin, angle, uniforms);
}

fn draw_light_shader(canvas: &Canvas, origin: (f32, f32), angle: f32, values: [[f32; 4]; 4]) {
    thread_local! {
        static BEAM: std::cell::OnceCell<Option<skia_safe::RuntimeEffect>> = const { std::cell::OnceCell::new() };
    }
    let [length, aperture, ..] = values[0];
    let edge = aperture + 4.0;
    let bounds = Rect::from_ltrb(-edge, 0.0, edge, length);
    let bytes: [u8; 64] = std::array::from_fn(|index| values[index / 16][index / 4 % 4].to_ne_bytes()[index % 4]);
    canvas.save();
    canvas.translate(origin);
    canvas.rotate(angle, None);
    BEAM.with(|cache| paint_runtime_shader(cache, include_str!("../assets/music_beam.sksl"),
        "Music beam", canvas, bounds, &bytes, Matrix::default()));
    canvas.restore();
}

fn rgb_uniform([r, g, b]: Accent, weight: f32, scale: f32) -> [f32; 4] {
    [r * scale / 255.0, g * scale / 255.0, b * scale / 255.0, weight]
}

pub(super) fn paint_runtime_shader(
    cache: &std::cell::OnceCell<Option<skia_safe::RuntimeEffect>>, source: &str, name: &str,
    canvas: &Canvas, bounds: Rect, bytes: &[u8], matrix: Matrix,
) -> bool {
    let Some(shader) = runtime_shader(cache, source, name, bytes, matrix) else { return false };
    let mut paint = Paint::default();
    paint.set_dither(true);
    paint.set_shader(shader);
    canvas.draw_rect(bounds, &paint);
    true
}

pub(super) fn runtime_shader(
    cache: &std::cell::OnceCell<Option<skia_safe::RuntimeEffect>>, source: &str,
    name: &str, bytes: &[u8], matrix: Matrix,
) -> Option<skia_safe::Shader> {
    let effect = cache.get_or_init(|| skia_safe::RuntimeEffect::make_for_shader(source, None)
        .map_err(|error| super::log_island_exit(&format!("{name} shader: {error}"), None)).ok()).as_ref()?;
    effect.make_shader(skia_safe::Data::new_copy(bytes), &[], &matrix)
}

fn glow(
    canvas: &Canvas, bounds: Rect, paint: &mut Paint, center: (f32, f32),
    radius: (f32, f32), accent: Accent, opacity: f32,
) {
    if opacity <= 0.001 {
        return;
    }
    let center = (bounds.left + bounds.width() * center.0, bounds.top + bounds.height() * center.1);
    let radii = (bounds.width() * radius.0, bounds.height() * radius.1);
    let matrix = Matrix::scale_translate(radii, center);
    let [r, g, b] = accent.map(|channel| (channel * 0.82).round() as u8);
    let alpha = (255.0 * opacity.clamp(0.0, 1.0)) as u8;
    let colors = [
        Color::from_argb(alpha, r, g, b),
        Color::from_argb((f32::from(alpha) * 0.62) as u8, r, g, b),
        Color::from_argb((f32::from(alpha) * 0.15) as u8, r, g, b),
        Color::from_argb(0, r, g, b),
    ];
    let stops = [0.0, 0.38, 0.72, 1.0];
    if let Some(shader) = gradient_shader::radial(
        (0.0, 0.0), 1.0, colors.as_slice(), stops.as_slice(), TileMode::Clamp, None, &matrix,
    ) {
        paint.set_shader(shader);
        canvas.draw_rect(bounds, paint);
    }
}

fn mix(a: Accent, b: Accent, amount: f32) -> Accent {
    std::array::from_fn(|i| a[i] * (1.0 - amount) + b[i] * amount)
}

fn peak(color: Accent) -> f32 {
    color[0].max(color[1]).max(color[2])
}

fn chroma(color: Accent) -> f32 {
    (peak(color) - color[0].min(color[1]).min(color[2])) / 255.0
}

fn luma([r, g, b]: Accent) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn distance(a: Accent, b: Accent) -> f32 {
    a.into_iter().zip(b).map(|(a, b)| (a - b).powi(2)).sum::<f32>().sqrt()
}

fn similar_hue(a: Accent, b: Accent) -> bool {
    let hue = |[r, g, b]: Accent| {
        let max = r.max(g).max(b);
        let span = max - r.min(g).min(b);
        if span < 20.0 {
            return None;
        }
        let sector = if max == r { (g - b) / span }
            else if max == g { 2.0 + (b - r) / span }
            else { 4.0 + (r - g) / span };
        Some(sector.rem_euclid(6.0))
    };
    hue(a).zip(hue(b)).is_some_and(|(a, b)| {
        let difference = (a - b).abs();
        difference.min(6.0 - difference) < 0.47
    })
}

fn glow_tone(color: Accent, luma_target: f32, ceiling: f32) -> Accent {
    let gain = (luma_target / luma(color).max(1.0)).min(ceiling / peak(color).max(1.0));
    color.map(|channel| channel * gain)
}

fn tint_distance(a: Accent, b: Accent) -> f32 {
    let tint = |color: Accent| {
        let gray = luma(color);
        color.map(|channel| (channel - gray) * 220.0 / peak(color).max(1.0))
    };
    distance(tint(a), tint(b))
}

fn lift_luma(color: Accent, floor: f32) -> Accent {
    let brightness = luma(color);
    mix(color, [255.0; 3], (floor - brightness).max(0.0) / (255.0 - brightness).max(1.0))
}

fn background_tone(color: Accent) -> Accent {
    let vivid = smooth(0.10, 0.66, chroma(color));
    let exposure = (37.0 + 0.055 * peak(color) + 7.0 * vivid) / peak(color).max(1.0);
    mix(color, [luma(color); 3], 0.16 - 0.10 * vivid).map(|channel| 5.0 + channel * exposure)
}

fn brighten(color: Accent) -> Accent {
    let lift = (180.0 / peak(color).max(1.0)).max(1.0);
    color.map(|channel| (channel * lift).min(255.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_retains_distinct_cover_colors_and_falls_back_without_visible_art() {
        assert_eq!(Palette::from_pixels(&[0, 0, 0, 255, 255, 0, 0, 0]), Palette::NEUTRAL);
        let mixed = Palette::from_pixels(&[
            238, 33, 20, 255, 230, 28, 20, 255, 235, 30, 22, 255,
            20, 40, 235, 255, 28, 42, 233, 255,
            43, 205, 75, 255, 48, 197, 75, 255,
        ]);
        assert!(mixed.background[0] > mixed.background[1] + 80.0);
        assert!(mixed.accents.iter().any(|c| c[2] > c[0] + 80.0 && c[2] > c[1] + 80.0));
        assert!(mixed.accents.iter().any(|c| c[1] > c[0] + 80.0 && c[1] > c[2] + 80.0));
        assert_eq!(mixed.blend(Palette::NEUTRAL, 0.0), mixed);
        assert_eq!(mixed.blend(Palette::NEUTRAL, 1.0), Palette::NEUTRAL);

        let mut mostly_gray = [241, 241, 241, 255].repeat(20);
        mostly_gray.extend_from_slice(&[25, 80, 207, 255, 31, 87, 215, 255]);
        mostly_gray.extend_from_slice(&[250, 22, 14, 255]);
        let album = Palette::from_pixels(&mostly_gray);
        let [red, green, blue] = album.spectrum_accent();
        assert!(blue > green + 100.0 && green > red);
        assert_eq!(album.background, [241.0; 3]);

        let single = Palette::from_pixels(&[25, 108, 219, 255]);
        assert_eq!(single.background, [25.0, 108.0, 219.0]);
        assert!(single.accents.iter().all(|color| color[2] > color[1] && color[1] > color[0]));
        assert_ne!(single.accents[0], single.accents[1]);
    }

    #[test]
    fn dark_cover_retains_separate_red_blue_and_yellow_regions() {
        let mut pixels = [9, 6, 12, 255].repeat(220);
        pixels.extend([213, 11, 42, 255].repeat(100));
        pixels.extend([8, 41, 106, 255].repeat(88));
        pixels.extend([243, 181, 9, 255].repeat(38));
        let palette = Palette::from_pixels(&pixels);
        assert!(peak(palette.background) < 12.0, "{palette:?}");
        assert!(palette.detail.is_some(), "{palette:?}");
        let [r, g, b] = palette.spectrum_accent();
        assert!(r > 230.0 && g < r * 0.10 && b < r * 0.25, "{palette:?}");

        let size = (374, 84);
        let bounds = Rect::from_wh(size.0 as f32, size.1 as f32);
        let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
        palette.draw(surface.canvas(), bounds, &GradientMotion::default(), 0.0, 1.0, 0.75);
        let info = skia_safe::ImageInfo::new(
            size, skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None,
        );
        let mut frame = vec![0; (size.0 * size.1 * 4) as usize];
        assert!(surface.read_pixels(&info, &mut frame, size.0 as usize * 4, (0, 0)));
        let mut hues = [0; 3];
        for p in frame.chunks_exact(4) {
            let [r, g, b] = [p[0] as i32, p[1] as i32, p[2] as i32];
            hues[0] += usize::from(r > g + 35 && r > b + 35 && g * 2 < r);
            hues[1] += usize::from(b > r + 30 && b > g + 20);
            hues[2] += usize::from(r > b + 35 && g > b + 28 && g * 2 > r);
        }
        assert!(hues.into_iter().all(|count| count >= 150), "{hues:?}, {palette:?}");

        if let Some((source, output)) = std::env::var_os("WINDOW_ISLAND_COVER_SCREENSHOT")
            .zip(std::env::var_os("WINDOW_ISLAND_COVER_PREVIEW"))
        {
            let screenshot = skia_safe::Image::from_encoded(skia_safe::Data::new_copy(
                &std::fs::read(source).unwrap(),
            )).unwrap();
            let tile = Rect::from_wh(54.0, 54.0);
            let mut cover = skia_safe::surfaces::raster_n32_premul((54, 54)).unwrap();
            cover.canvas().clip_rrect(skia_safe::RRect::new_rect_xy(tile, 14.0, 14.0), None, true);
            cover.canvas().draw_image_rect(
                &screenshot,
                Some((&Rect::from_xywh(42.0, 7.0, 54.0, 54.0), skia_safe::canvas::SrcRectConstraint::Strict)),
                tile,
                &Paint::default(),
            );
            let cover = cover.image_snapshot();
            let palette = Palette::from_cover(Some(&cover));
            eprintln!("Provided cover palette: {palette:?}");
            let bounds = Rect::from_xywh(12.0, 12.0, 374.0, 90.0);
            let mut preview = skia_safe::surfaces::raster_n32_premul((398, 114)).unwrap();
            let canvas = preview.canvas();
            canvas.clear(Color::from_rgb(24, 24, 27));
            canvas.clip_rrect(skia_safe::RRect::new_rect_xy(bounds, 26.0, 26.0), None, true);
            palette.draw(canvas, bounds, &GradientMotion::default(), 0.0, 1.0, 0.75);
            canvas.draw_image(&cover, (31.0, 21.0), None);
            let fonts = skia_safe::FontMgr::default();
            let font = skia_safe::Font::from_typeface(
                fonts.match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(),
                14.0,
            );
            let mut label = Paint::default();
            label.set_anti_alias(true);
            label.set_color(Color::WHITE);
            canvas.draw_str("Nothing Without You", (99.0, 38.0), &font, &label);
            label.set_alpha(205);
            canvas.draw_str("The Weeknd", (99.0, 57.0), &font, &label);
            let [r, g, b] = palette.spectrum_tint().map(|channel| channel as u8);
            label.set_color(Color::from_rgb(r, g, b));
            for (i, height) in [5, 6, 10, 15, 11, 9, 13, 10, 7, 5, 8, 6, 5, 7, 5].into_iter().enumerate() {
                let height = height as f32;
                canvas.draw_round_rect(Rect::from_xywh(255.0 + i as f32 * 7.5, 42.0 - height / 2.0, 4.0, height),
                    2.0, 2.0, &label);
            }
            let png = preview.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
            std::fs::write(output, png.as_bytes()).unwrap();
        }
    }

    #[test]
    fn music_backdrop_reuses_frames_and_invalidates_on_palette_change() {
        let mut output = skia_safe::surfaces::raster_n32_premul((200, 80)).unwrap();
        let mut cached = MusicBackdrop::default();
        let still = GradientMotion::default();
        let now = Instant::now();
        let rect = Rect::from_xywh(10.0, 7.0, 180.0, 60.0);
        let draw = |cache: &mut MusicBackdrop, out: &mut Surface, seconds, pulse, palette, bounds| {
            out.canvas().clear(Color::TRANSPARENT);
            cache.draw(out.canvas(), bounds, 20.0, 1.0, now + Duration::from_secs_f32(seconds),
                palette, &still, pulse, 0.75, 0.0, Some(super::super::MusicStyle::Classic), false, true);
            let mut pixels = vec![0_u8; 200 * 80 * 4];
            let info = skia_safe::ImageInfo::new_n32_premul((200, 80), None);
            assert!(out.read_pixels(&info, &mut pixels, 800, (0, 0)));
            pixels
        };
        let direct = draw(&mut cached, &mut output, 0.0, 0.0, Palette::NEUTRAL, rect);
        assert!(cached.surface.is_none());
        let first = draw(&mut cached, &mut output, 0.017, 0.0, Palette::NEUTRAL, rect);
        assert!(cached.surface.is_some());
        assert!(direct.iter().zip(&first).all(|(direct, cached)| direct.abs_diff(*cached) <= 2));
        let held = draw(&mut cached, &mut output, 0.033, 0.9, Palette::NEUTRAL, rect);
        assert_eq!(first, held);
        let next = draw(&mut cached, &mut output, 0.050, 0.9, Palette::NEUTRAL, rect);
        assert_ne!(first, next);
        let other = Palette::from_pixels(&[250, 56, 70, 255, 88, 39, 130, 255]);
        let changed = draw(&mut cached, &mut output, 0.055, 0.9, other, rect);
        assert_ne!(next, changed);
        assert!(cached.surface.is_none());
    }

    #[test]
    fn spectrum_stays_legible_and_effects_stand_out_across_cover_palettes() {
        use super::super::MusicStyle;

        let relative_luminance = |color: Accent| {
            luma(color.map(|channel| {
                let srgb = channel / 255.0;
                if srgb <= 0.04045 { srgb / 12.92 } else { ((srgb + 0.055) / 1.055).powf(2.4) }
            }))
        };

        let white = Palette::from_pixels(&[255, 255, 255, 255]);
        let blue = Palette::from_pixels(&[13, 30, 210, 255]);
        let saturated = Palette::from_pixels(&[
            232, 24, 76, 255, 228, 24, 76, 255,
            250, 224, 18, 255, 25, 115, 240, 255,
        ]);
        let palest = Palette::from_pixels(&[250, 236, 148, 255]);
        let mut motion = GradientMotion::default();
        motion.step(0.0, Some(0.95), 1.0, [0.0; 9]);
        motion.step(0.13, None, 1.0, [0.83, 0.67, 0.47, 0.56, 0.38, 0.62, 0.72, 0.41, 0.52]);

        let size = (240, 62);
        let bounds = Rect::from_wh(size.0 as f32, size.1 as f32);
        let info = skia_safe::ImageInfo::new(
            size, skia_safe::ColorType::RGBA8888, skia_safe::AlphaType::Unpremul, None,
        );
        let rgb = |pixel: &[u8]| [pixel[0] as f32, pixel[1] as f32, pixel[2] as f32];
        for palette in [white, blue, saturated, palest, blue.blend(saturated, 0.5), Palette::NEUTRAL] {
            let foreground = relative_luminance(palette.spectrum_tint().map(|channel| channel * 0.96));
            for style in MusicStyle::ALL {
                let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
                let mut background = vec![0; (size.0 * size.1 * 4) as usize];
                let mut effects = background.clone();
                if style.has_scene() {
                    palette.draw_effect(surface.canvas(), bounds, 20.0, &GradientMotion::default(), 0.0, 1.0, style);
                } else {
                    palette.draw(surface.canvas(), bounds, &motion, 0.9, 1.0, style.intensity());
                }
                assert!(surface.read_pixels(&info, &mut background, size.0 as usize * 4, (0, 0)));
                let stride = size.0 as usize * 4;
                let spectrum_region = |frame: &[u8]| {
                    frame.chunks_exact(stride).skip(14).take(32)
                        .flat_map(|row| row.chunks_exact(4).skip(150).take(80))
                        .map(|pixel| relative_luminance(rgb(pixel)))
                        .collect::<Vec<_>>()
                };
                let ratio = |backdrop| (foreground + 0.05) / (backdrop + 0.05);
                let lightest = spectrum_region(&background).into_iter().fold(0.0, f32::max);
                assert!(ratio(lightest) >= 3.0, "{style:?}, {palette:?}, {}", ratio(lightest));

                if style != MusicStyle::Classic {
                    palette.draw_effect(surface.canvas(), bounds, 20.0, &motion, 0.9, 1.0, style);
                    assert!(surface.read_pixels(&info, &mut effects, size.0 as usize * 4, (0, 0)));
                    assert!(background.chunks_exact(4).zip(effects.chunks_exact(4))
                        .any(|(before, after)| {
                            let change = luma(rgb(after)) - luma(rgb(before));
                            if style.has_scene() { change.abs() >= 12.0 } else { change >= 12.0 }
                        }),
                        "{style:?}, {palette:?}");
                    let region = spectrum_region(&effects);
                    let readable = region.iter().filter(|&&backdrop| ratio(backdrop) >= 2.5).count();
                    assert!(readable * 20 >= region.len() * 19, "{style:?}, {palette:?}, {readable}/{}", region.len());
                }
            }
        }
    }

    #[test]
    fn music_bands_follow_their_own_frequency_ranges_and_settle_in_silence() {
        let steady = |range: std::ops::Range<usize>| {
            let mut bands = [0.0; 9];
            bands[range].fill(0.8);
            let mut motion = GradientMotion::default();
            for _ in 0..12 {
                motion.step(1.0 / 60.0, None, 0.75, bands);
            }
            motion
        };
        let bass = steady(0..3);
        let mids = steady(3..6);
        let highs = steady(6..9);
        assert!(bass.energy.bass > 0.85 && bass.energy.mids == 0.0 && bass.energy.highs == 0.0);
        assert!(mids.energy.mids > 0.85 && mids.energy.bass == 0.0 && mids.energy.highs == 0.0);
        assert!(highs.energy.highs > 0.85 && highs.energy.bass == 0.0 && highs.energy.mids == 0.0);
        assert!(mids.phase > bass.phase && bass.phase > highs.phase);
        let mut silence = mids;
        silence.step(1.0 / 60.0, None, 0.75, [0.0; 9]);
        assert!((0.6..1.0).contains(&silence.energy.mids));
        for _ in 0..120 {
            silence.step(1.0 / 60.0, None, 0.75, [0.0; 9]);
        }
        let stopped = silence.phase;
        assert_eq!(silence.energy.drive(), 0.0);
        assert_eq!(silence.spotlight_visibility(0.0), 0.0);
        silence.step(1.0 / 60.0, None, 0.75, [0.0; 9]);
        assert_eq!(silence.phase, stopped);
    }

    #[test]
    fn shader_rhythm_picks_out_quiet_hits_without_holding_on_steady_sound() {
        for band in [0, 4, 8] {
            for hz in [30.0, 60.0, 144.0] {
                let dt = 1.0 / hz;
                let mut rhythm = ShaderRhythm::default();
                let mut bands = [0.07; 9];
                for _ in 0..(2.0 * hz) as usize {
                    rhythm.step(bands, dt);
                }
                assert!(rhythm.hit < 0.02);
                bands[band] += 0.095;
                for _ in 0..(0.06 * hz).ceil() as usize {
                    rhythm.step(bands, dt);
                }
                assert!(rhythm.hit > 0.37, "band {band}, {hz} Hz, hit {}", rhythm.hit);
                for _ in 0..(2.0 * hz) as usize {
                    rhythm.step(bands, dt);
                }
                assert!(rhythm.hit < 0.02);
                assert!(rhythm.level[band / 3] > 0.06);

                for _ in 0..(2.0 * hz) as usize {
                    rhythm.step([0.0; 9], dt);
                }
                let phase_at_rest = rhythm.phase;
                rhythm.step([0.0; 9], dt);
                assert_eq!(rhythm.phase, phase_at_rest);
            }
        }
    }

    #[test]
    fn music_shaders_render_both_detail_levels_and_respond_to_sound() {
        use super::super::MusicStyle;
        let size = (374, 74);
        let bounds = Rect::from_wh(size.0 as f32, size.1 as f32);
        let info = skia_safe::ImageInfo::new_n32_premul(size, None);
        let palette = Palette::from_pixels(&[29, 34, 102, 255, 227, 70, 127, 255, 52, 146, 247, 255]);
        let render = |motion: &GradientMotion, pulse, detail, style, tint| {
            let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            let mut paint = Paint::default();
            assert!(Palette::draw_runtime_scene(surface.canvas(), bounds, motion, pulse, 1.0, detail, style, tint, &mut paint),
                "{style:?} failed to create shader");
            let mut pixels = vec![0; (size.0 * size.1 * 4) as usize];
            assert!(surface.read_pixels(&info, &mut pixels, size.0 as usize * 4, (0, 0)));
            pixels
        };
        let still = GradientMotion::default();
        let mut active = GradientMotion::default();
        active.step(0.0, Some(0.9), 0.74, [0.0; 9]);
        active.step(0.10, None, 0.74, [0.77, 0.66, 0.51, 0.35, 0.32, 0.39, 0.52, 0.41, 0.25]);
        for style in [MusicStyle::Trajectories, MusicStyle::RedNoise, MusicStyle::Crt] {
            let gpu_detail = render(&active, 0.82, true, style, None);
            let light_detail = render(&active, 0.82, false, style, None);
            let green = render(&active, 0.82, true, style, Some([28.0, 255.0, 110.0]));
            let warm = render(&active, 0.82, true, style, Some([255.0, 94.0, 40.0]));
            assert_ne!(green, warm, "{style:?}");
            let green_gain: u64 = green.chunks_exact(4).zip(warm.chunks_exact(4))
                .map(|(green, warm)| u64::from(green[1].saturating_sub(warm[1])))
                .sum();
            assert!(green_gain > 2000, "{style:?}: cover color barely changes the moving detail");
            assert!(green.chunks_exact(4).zip(gpu_detail.chunks_exact(4))
                .filter(|(_, native)| native[..3].iter().all(|&channel| channel <= 6))
                .all(|(colored, native)| colored[..3].iter().zip(&native[..3]).all(|(a, b)| a.abs_diff(*b) <= 6)));
            assert_ne!(gpu_detail, light_detail, "{style:?}");
            assert_ne!(light_detail, render(&still, 0.0, false, style, None), "{style:?}");
            let mut quiet = GradientMotion::default();
            let mut bands = [0.075; 9];
            for _ in 0..90 {
                quiet.step(1.0 / 60.0, None, 0.74, bands);
            }
            let fixed_phase = quiet.shader_rhythm.phase;
            let idle = render(&quiet, 0.0, false, style, None);
            bands[5] += 0.17;
            for _ in 0..4 {
                quiet.step(1.0 / 60.0, None, 0.74, bands);
            }
            quiet.shader_rhythm.phase = fixed_phase;
            let hit = render(&quiet, 0.0, false, style, None);
            let changed = idle.chunks_exact(4).zip(hit.chunks_exact(4))
                .filter(|(before, after)| before[..3].iter().zip(&after[..3])
                    .any(|(a, b)| a.abs_diff(*b) >= 18)).count();
            assert!(changed > 160, "{style:?}: only {changed} pixels respond to a quiet hit");
            assert!(gpu_detail.chunks_exact(4).any(|pixel| pixel[..3].iter().any(|&value| value >= 85)),
                "{style:?}");
        }

        if let Some(directory) = std::env::var_os("WINDOW_ISLAND_MUSIC_SHADER_DEMO") {
            let directory = std::path::PathBuf::from(directory);
            let audio = std::fs::read(directory.join("rhythm.f32")).unwrap();
            let samples: Vec<_> = audio.chunks_exact(4)
                .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap())).collect();
            let mut surface = skia_safe::surfaces::raster_n32_premul((760, 514)).unwrap();
            let typeface = skia_safe::FontMgr::default()
                .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap();
            let title = skia_safe::Font::from_typeface(typeface.clone(), 24.0);
            let secondary = skia_safe::Font::from_typeface(typeface, 17.0);
            let mut paint = Paint::default();
            paint.set_anti_alias(true);
            let mut motion = GradientMotion::default();
            let mut beat = super::super::audio_meter::BassPulse::default();
            let mut image_number = 0;
            super::super::audio_meter::preview_spectrum(&samples, |bands, bars, percussion| {
                let (pulse, onset) = beat.step(percussion, 1.0 / 30.0);
                motion.step(1.0 / 30.0, onset, 0.74, bands);
                let canvas = surface.canvas();
                canvas.clear(Color::from_rgb(17, 18, 22));
                for (style, top) in [(MusicStyle::Trajectories, 26.0), (MusicStyle::RedNoise, 188.0), (MusicStyle::Crt, 350.0)] {
                    let bounds = Rect::from_xywh(32.0, top, 696.0, 136.0);
                    let mask = skia_safe::RRect::new_rect_xy(bounds, 49.0, 49.0);
                    canvas.save();
                    canvas.clip_rrect(mask, None, true);
                    assert!(Palette::draw_runtime_scene(canvas, bounds, &motion, pulse, 1.0, true, style, None, &mut paint));
                    paint.set_color(Color::WHITE);
                    canvas.draw_str(style.label(), (118.0, top + 62.0), &title, &paint);
                    paint.set_color(Color::from_rgb(191, 197, 216));
                    canvas.draw_str("Демонстрационный ритм", (118.0, top + 90.0), &secondary, &paint);
                    paint.set_color(effect_color(palette.spectrum_tint(), 1.0));
                    for (index, level) in bars.into_iter().enumerate() {
                        let height = 5.0 + 51.0 * level;
                        let bar = Rect::from_xywh(487.0 + index as f32 * 13.0, top + 68.0 - height / 2.0, 6.0, height);
                        canvas.draw_round_rect(bar, 3.0, 3.0, &paint);
                    }
                    canvas.restore();
                }
                let png = surface.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
                std::fs::write(directory.join(format!("frame-{image_number:03}.png")), png.as_bytes()).unwrap();
                image_number += 1;
            });
            assert!(image_number > 0);
        }
    }

    #[test]
    fn music_profiles_draw_distinct_effects_and_project_light_outside() {
        use super::super::MusicStyle;
        let size = (480, 320);
        let info = skia_safe::ImageInfo::new_n32_premul(size, None);
        let palette = Palette::from_pixels(&[65, 77, 188, 255, 224, 73, 121, 255, 37, 173, 151, 255]);
        let capsule = Rect::from_xywh(53.0, 0.0, 374.0, 74.0);
        let mut motion = GradientMotion::default();
        motion.step(0.0, Some(1.0), 0.5, [0.0; 9]);
        motion.step(0.16, None, 0.5, [0.75, 0.63, 0.47, 0.39, 0.34, 0.41, 0.56, 0.45, 0.33]);
        let render = |style, motion: &GradientMotion| {
            let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::TRANSPARENT);
            palette.draw_effect(canvas, capsule, 27.0, motion, 0.8, 1.0, style);
            if style == MusicStyle::Spectrum {
                palette.draw_spotlights(canvas, capsule, 27.0, motion, 0.8, 1.0);
            }
            let mut pixels = vec![0u8; (size.0 * size.1 * 4) as usize];
            assert!(surface.read_pixels(&info, &mut pixels, size.0 as usize * 4, (0, 0)));
            pixels
        };
        let images = MusicStyle::ALL.map(|style| render(style, &motion));
        assert!(images[0].iter().all(|&channel| channel == 0));
        for (index, image) in images.iter().enumerate().skip(1) {
            assert!(image.chunks_exact(4).any(|pixel| pixel[3] > 15));
            for previous in &images[..index] {
                assert_ne!(image, previous);
            }
        }
        let light = &images[MusicStyle::ALL.iter().position(|style| *style == MusicStyle::Spectrum).unwrap()];
        let stride = size.0 as usize * 4;
        assert!(light[stride * 85..stride * 190].chunks_exact(4).any(|pixel| {
            let rgb = &pixel[..3];
            let low = rgb.iter().copied().min().unwrap_or(0);
            let high = rgb.iter().copied().max().unwrap_or(0);
            pixel[3] > 15 && high > 12 && high - low > 3
        }));
        assert!(light[stride * 310..].iter().all(|&channel| channel == 0));
        let mut later = GradientMotion::default();
        later.step(0.0, Some(1.0), 0.5, [0.0; 9]);
        later.step(0.25, None, 0.5, [0.70, 0.57, 0.41, 0.45, 0.51, 0.39, 0.44, 0.52, 0.30]);
        later.phase = 0.36;
        later.shader_rhythm.phase = 0.36;
        for (index, style) in MusicStyle::ALL.into_iter().enumerate().skip(1) {
            assert_ne!(images[index], render(style, &later));
        }


        let new_styles = std::env::var_os("WINDOW_ISLAND_NEW_MUSIC_PREVIEW");
        let abstract_preview = new_styles.is_some();
        let preview_styles = MusicStyle::ALL.into_iter().filter(|style| style.has_scene() == abstract_preview);
        if let Some(path) = new_styles.or_else(|| std::env::var_os("WINDOW_ISLAND_MUSIC_PREVIEW")) {
            let mut sheet = skia_safe::surfaces::raster_n32_premul((1260, 416)).unwrap();
            let canvas = sheet.canvas();
            canvas.clear(Color::from_rgb(19, 20, 25));
            let font = skia_safe::Font::new(
                skia_safe::FontMgr::default().match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(),
                14.0);
            let mut text = Paint::default();
            text.set_anti_alias(true);
            text.set_color(Color::WHITE);
            for (row, style) in preview_styles.enumerate() {
                let y = 52.0 + row as f32 * 134.0;
                let sample_times = match style {
                    MusicStyle::Spectrum => [24, 53, 96],
                    MusicStyle::Wave => [28, 110, 340],
                    _ => [60, 170, 290],
                };
                for (column, millis) in sample_times.into_iter().enumerate() {
                    let x = 26.0 + column as f32 * 418.0;
                    let age = millis as f32 / 1000.0;
                    let bounds = Rect::from_xywh(x, y, 374.0, 74.0);
                    let rounded = skia_safe::RRect::new_rect_xy(bounds, 28.0, 28.0);
                    let bands = [0.81, 0.66, 0.56, 0.44, 0.47, 0.50, 0.67, 0.57, 0.40];
                    let mut motion = GradientMotion::default();
                    if abstract_preview {
                        motion.phase = column as f32 * 0.21;
                        motion.shader_rhythm.phase = motion.phase;
                    }
                    motion.step(0.65, None, style.intensity(), bands);
                    motion.step(0.0, Some(0.88), style.intensity(), bands);
                    if style == MusicStyle::Spectrum {
                        motion.beat_beam_site = column;
                        motion.start_beat_beam(0.94);
                    }
                    motion.step(age, None, style.intensity(), bands);
                    let pulse = 0.88 * (-8.0 * age).exp();
                    let label = format!("{} · {millis} мс", style.label());
                    canvas.draw_str(label, (x, y - 14.0), &font, &text);
                    if style == MusicStyle::Spectrum {
                        palette.draw_spotlights(canvas, bounds, 28.0, &motion, pulse, 1.0);
                    }
                    canvas.save();
                    canvas.clip_rrect(rounded, skia_safe::ClipOp::Intersect, true);
                    palette.draw_music(canvas, bounds, 28.0, &motion, pulse, 1.0, style.intensity(), Some(style), false);

                    let title_left = x + 92.0;
                    canvas.draw_str("Night Drive", (title_left, y + 34.0), &font, &text);
                    canvas.draw_str("Arctic Lights", (title_left, y + 53.0), &font, &text);
                    {
                        text.set_color(effect_color(palette.spectrum_tint(), 1.0));
                        for index in 0..15 {
                            let level = bands[index * bands.len() / 15];
                            let height = 4.0 + (level + 0.10 * (index as f32 + 2.0 * column as f32).sin()) * 20.0;
                            let bar = Rect::from_xywh(x + 267.0 + index as f32 * 6.0, y + 38.0 - height / 2.0, 3.2, height);
                            canvas.draw_round_rect(bar, 1.6, 1.6, &text);
                        }
                        text.set_color(Color::WHITE);
                    }
                    canvas.restore();
                }
            }
            let png = sheet.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
            std::fs::write(path, png.as_bytes()).unwrap();
        }
    }



    #[test]
    fn wave_unfolds_above_and_below_its_center() {
        let size = (400, 120);
        let info = skia_safe::ImageInfo::new_n32_premul(size, None);
        let capsule = Rect::from_xywh(18.0, 20.0, 364.0, 80.0);
        let motion = GradientMotion::default();
        let extent = |pulse| {
            let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::TRANSPARENT);
            Palette::NEUTRAL.draw_effect(canvas, capsule, 27.0, &motion, pulse, 1.0, super::super::MusicStyle::Wave);
            let mut pixels = vec![0u8; (size.0 * size.1 * 4) as usize];
            assert!(surface.read_pixels(&info, &mut pixels, size.0 as usize * 4, (0, 0)));
            let stride = size.0 as usize * 4;
            let visible = |row: &[u8]| row.chunks_exact(4).any(|pixel| pixel[3] > 12);
            let mut rows = pixels.chunks_exact(stride).enumerate().filter(|(_, row)| visible(row));
            let (top, _) = rows.next().unwrap();
            let (bottom, _) = rows.next_back().unwrap();
            (top, bottom)
        };
        let (quiet_top, quiet_bottom) = extent(0.0);
        let (beat_top, beat_bottom) = extent(1.0);
        assert!(beat_top + 4 < quiet_top && beat_bottom > quiet_bottom + 4);
        assert!(beat_top >= capsule.top as usize && beat_bottom < capsule.bottom as usize);
    }

    #[test]
    fn beat_beams_are_continuous_outside_the_capsule_and_fade() {
        let size = (480, 250);
        let info = skia_safe::ImageInfo::new_n32_premul(size, None);
        let capsule = Rect::from_xywh(80.0, 16.0, 320.0, 74.0);
        let render = |motion: &GradientMotion| {
            let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::TRANSPARENT);
            Palette::NEUTRAL.draw_beat_beams(canvas, capsule, 32.0, motion, 1.0);
            let mut pixels = vec![0u8; (size.0 * size.1 * 4) as usize];
            assert!(surface.read_pixels(&info, &mut pixels, size.0 as usize * 4, (0, 0)));
            pixels
        };
        let mut motion = GradientMotion::default();
        assert!(render(&motion).iter().all(|&channel| channel == 0));
        motion.start_beat_beam(0.94);
        motion.step(0.022, None, 1.0, [0.0; 9]);
        let launch = render(&motion);
        let pixel_alpha = |x: usize, y: usize| launch[(y * size.0 as usize + x) * 4 + 3];
        for (position, _, _) in BEAT_BEAM_SITES {
            let origin = beat_beam_origin(capsule, 32.0, position);
            assert!(origin.0 > capsule.left + 32.0 && origin.0 < capsule.right - 32.0);
            assert_eq!(origin.1, capsule.bottom - 1.0);
        }
        let (position, dx, dy) = BEAT_BEAM_SITES[0];
        let source = beat_beam_origin(capsule, 32.0, position);
        for distance in [28.0, 55.0, 92.0] {
            let x = (source.0 + distance * dx).round() as usize;
            let y = (source.1 + distance * dy).round() as usize;
            assert!(y > capsule.bottom as usize && pixel_alpha(x, y) > 65);
        }
        motion.step(0.034, None, 1.0, [0.0; 9]);
        let outside = render(&motion);
        assert_ne!(launch, outside);
        motion.settle(0.3);
        assert!(render(&motion).iter().all(|&channel| channel == 0));
        motion.start_beat_beam(0.94);
        motion.step(0.056, None, 1.0, [0.0; 9]);
        assert_ne!(outside, render(&motion));
    }

    #[test]
    fn music_intensity_brightens_the_gradient_in_each_step() {
        let palette = Palette::from_pixels(&[65, 77, 188, 255, 224, 73, 121, 255, 37, 173, 151, 255]);
        let motion = GradientMotion::default();
        let size = (96, 32);
        let info = skia_safe::ImageInfo::new_n32_premul(size, None);
        let mut pixels = vec![0u8; (size.0 * size.1 * 4) as usize];
        let mut previous = 0u64;
        for level in 0..5 {
            let mut surface = skia_safe::surfaces::raster_n32_premul(size).unwrap();
            palette.draw(surface.canvas(), Rect::from_wh(size.0 as f32, size.1 as f32),
                &motion, 0.4, 1.0, level as f32 * 0.25);
            assert!(surface.read_pixels(&info, &mut pixels, size.0 as usize * 4, (0, 0)));
            let brightness: u64 = pixels.chunks_exact(4).flat_map(|pixel| &pixel[..3])
                .map(|&channel| u64::from(channel)).sum();
            assert!(brightness > previous);
            previous = brightness;
        }
    }

    #[test]
    fn gradient_moves_and_keeps_center_dark_for_light_covers() {
        let palette = Palette::from_pixels(&[255, 255, 255, 255]);
        let frame = |motion: &GradientMotion, pulse| {
            let (width, height) = (344, 62);
            let mut surface = skia_safe::surfaces::raster_n32_premul((width, height)).unwrap();
            let canvas = surface.canvas();
            canvas.clear(Color::BLACK);
            palette.draw(canvas, Rect::from_wh(width as f32, height as f32), motion, pulse, 1.0, 0.0);
            let mut pixels = vec![0; (width * height * 4) as usize];
            let info = skia_safe::ImageInfo::new_n32_premul((width, height), None);
            assert!(surface.read_pixels(&info, &mut pixels, width as usize * 4, (0, 0)));
            pixels
        };
        let first = frame(&GradientMotion::default(), 0.0);
        let mut motion = GradientMotion { phase: 0.30, ..Default::default() };
        assert_ne!(first, frame(&motion, 0.0));
        assert!(first.chunks_exact(4).all(|pixel| pixel[..3].iter().all(|&c| c >= 50)));
        motion.step(0.0, Some(1.0), 0.0, [0.0; 9]);
        motion.step(0.09, None, 0.0, [0.0; 9]);
        let idle = GradientMotion { phase: motion.phase, ..Default::default() };
        let beat = frame(&motion, 1.0);
        assert_ne!(beat, frame(&idle, 1.0));
        assert!(beat.chunks_exact(4).skip(344 * 28 + 140).take(160)
            .all(|px| px[0] < 132 && px[1] < 132 && px[2] < 132));
        motion.fade_ripples(RIPPLE_LIFE);
        assert_eq!(frame(&motion, 0.0), frame(&idle, 0.0));

        if let Some(path) = std::env::var_os("WINDOW_ISLAND_GRADIENT_PREVIEW") {
            let mut sheet = skia_safe::surfaces::raster_n32_premul((416, 300)).unwrap();
            let canvas = sheet.canvas();
            canvas.clear(Color::from_rgb(25, 26, 30));
            let mut motion = GradientMotion::default();
            let palette = Palette::from_pixels(&[
                52, 44, 110, 255, 53, 45, 111, 255, 51, 43, 109, 255,
                243, 65, 85, 255, 244, 66, 86, 255,
                35, 205, 175, 255, 36, 206, 176, 255,
            ]);
            let font = skia_safe::Font::new(
                skia_safe::FontMgr::default()
                    .match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(),
                15.0,
            );
            for (index, (phase, onset)) in [(0.0, false), (0.32, true), (0.67, true)].into_iter().enumerate() {
                let bounds = Rect::from_xywh(36.0, 16.0 + index as f32 * 95.0, 344.0, 76.0);
                motion.phase = phase;
                if onset {
                    motion.step(0.0, Some(1.0), 0.0, [0.0; 9]);
                    motion.step(0.10, None, 0.0, [0.0; 9]);
                }
                canvas.save();
                canvas.clip_rrect(skia_safe::RRect::new_rect_xy(bounds, 27.0, 27.0), skia_safe::ClipOp::Intersect, true);
                let mut paint = Paint::default();
                paint.set_anti_alias(true);
                paint.set_color(Color::BLACK);
                canvas.draw_rect(bounds, &paint);
                palette.draw(canvas, bounds, &motion, if onset { 0.85 } else { 0.0 }, 1.0, 0.0);
                paint.set_color(Color::from_rgb(239, 239, 239));
                canvas.draw_str("Night Drive", (bounds.left + 76.0, bounds.top + 30.0), &font, &paint);
                paint.set_color(Color::from_rgb(211, 211, 211));
                canvas.draw_str("Arctic Lights", (bounds.left + 76.0, bounds.top + 49.0), &font, &paint);
                for bar in 0..9 {
                    let amp = [11.0, 23.0, 17.0, 28.0, 25.0, 18.0, 12.0, 8.0, 6.0][bar];
                    paint.set_color(Color::from_rgb(244, 117, 99));
                    canvas.draw_round_rect(Rect::from_xywh(bounds.right - 94.0 + bar as f32 * 9.0,
                        bounds.center_y() - amp / 2.0, 5.0, amp), 2.5, 2.5, &paint);
                }
                canvas.restore();
            }
            let png = sheet.image_snapshot().encode(None, skia_safe::EncodedImageFormat::PNG, None).unwrap();
            std::fs::write(path, png.as_bytes()).unwrap();
        }
    }
}
