use skia_safe::{gradient_shader, Canvas, Color, Matrix, Paint, Rect, TileMode};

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
        follow(&mut self.bass, group(&bands[..2]), 23.0, 6.0);
        follow(&mut self.mids, group(&bands[2..6]), 13.0, 4.7);
        follow(&mut self.highs, group(&bands[6..]), 27.0, 7.0);
    }

    fn drive(&self) -> f32 {
        (0.50 * self.bass + 0.73 * self.mids + 0.33 * self.highs).clamp(0.0, 1.0)
    }
}

#[derive(Default)]
pub(super) struct GradientMotion {
    phase: f32,
    ripples: [Ripple; 2],
    next_ripple: usize,
    energy: MusicEnergy,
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
        self.fade_ripples(dt);
        self.advance_beat_beams(dt);
    }

    pub fn spotlight_visibility(&self, pulse: f32) -> f32 {
        smooth(0.0, 0.24, self.energy.drive() + 0.33 * pulse)
    }

    pub fn step(&mut self, dt: f32, onset: Option<f32>, intensity: f32, bands: [f32; 9]) {
        self.energy.update(bands, dt);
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
}

impl Palette {
    pub const NEUTRAL: Self = Self {
        background: [76.0; 3],
        accents: [[190.0; 3], [122.0; 3]],
        spectrum: [202.0; 3],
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
        for pixel in pixels.chunks_exact(4).filter(|pixel| pixel[3] >= 128) {
            let rgb = [pixel[0] as f32, pixel[1] as f32, pixel[2] as f32];
            if peak(rgb) < 24.0 {
                continue;
            }
            let weight = f32::from(pixel[3]) / 255.0;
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
        let Some(&(background, coverage)) = supported.iter().max_by(|a, b| {
            base_score(a.0, a.1).total_cmp(&base_score(b.0, b.1))
        }) else {
            return Self::NEUTRAL;
        };

        let min_coverage = (coverage * 0.065).max(1.0);
        let choose_accent = |references: &[Accent]| supported.iter()
            .filter_map(|&(source, area)| {
                let color = brighten(source);
                let separation = references.iter().map(|other| tint_distance(color, *other))
                    .fold(f32::INFINITY, f32::min);
                if area < min_coverage || separation < 52.0 {
                    return None;
                }
                let score = area.sqrt() * (0.32 + 0.68 * smooth(0.06, 0.55, chroma(color)))
                    * (0.82 + 0.18 * smooth(52.0, 160.0, separation));
                Some((color, score))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(color, _)| color);

        let base_tone = brighten(background);
        let first = choose_accent(&[base_tone]);
        let second = first.and_then(|color| choose_accent(&[base_tone, color]));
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
        Self { background, accents, spectrum }
    }

    pub fn blend(self, to: Self, amount: f32) -> Self {
        Self {
            background: mix(self.background, to.background, amount),
            accents: std::array::from_fn(|i| mix(self.accents[i], to.accents[i], amount)),
            spectrum: mix(self.spectrum, to.spectrum, amount),
        }
    }

    pub fn primary(self) -> Accent {
        self.accents[0]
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

    pub fn draw(self, canvas: &Canvas, bounds: Rect, motion: &GradientMotion, pulse: f32, opacity: f32, intensity: f32) {
        if bounds.is_empty() || opacity <= 0.001 {
            return;
        }
        let t = motion.phase * std::f32::consts::TAU;
        let MusicEnergy { bass, mids, highs } = motion.energy;
        let background = background_tone(self.background).map(|channel| channel * (1.0 + 0.26 * intensity));
        let [r, g, b] = background.map(|channel| channel.round() as u8);
        let mut paint = Paint::default();
        paint.set_dither(true);
        paint.set_color(Color::from_argb((255.0 * opacity).round() as u8, r, g, b));
        canvas.draw_rect(bounds, &paint);
        paint.set_alpha(255);

        let lobes = [
            (0.14 + 0.15 * t.sin(), 0.33 + 0.28 * (2.0 * t + 0.6).cos(), 0.65, 1.12, 0.67),
            (0.87 - 0.13 * (t + 0.8).cos(), 0.61 - 0.29 * (2.0 * t).sin(), 0.63, 1.14, 0.62),
        ];
        let base_tint = lift_luma(self.background, 104.0);
        let accents: [Accent; 2] = std::array::from_fn(|index| {
            // The dominant glow sets the tone; the other is a quieter counterpoint.
            let accent = self.accents[index];
            let vivid = smooth(0.10, 0.66, chroma(accent));
            let base_mix = (0.20 + 0.08 * index as f32) * (1.0 - 0.72 * vivid);
            let color = mix(accent, base_tint, base_mix);
            let target = [144.0, 97.0][index] + [24.0, 17.0][index] * intensity
                + [11.0, 3.0][index] * vivid;
            let ceiling = 230.0 + 25.0 * vivid;
            let gain = (target / luma(color).max(1.0)).min(ceiling / peak(color).max(1.0));
            color.map(|channel| channel * gain)
        });
        for (color, (x, y, width, height, gain)) in accents.into_iter().zip(lobes) {
            let gain = opacity * gain * (1.0 + 0.32 * intensity + (0.12 + 0.22 * intensity) * pulse
                + 0.11 * bass + 0.16 * highs);
            let span = 1.0 + 0.26 * intensity + 0.13 * bass;
            let position = (x + 0.05 * mids * (t + x).sin(), y + 0.08 * mids * (t + y).cos());
            glow(canvas, bounds, &mut paint, position, (width * span, height * span), color, gain.min(opacity * 0.88));
        }

        for (index, ripple) in motion.ripples.iter().enumerate() {
            if ripple.strength == 0.0 {
                continue;
            }
            let progress = (ripple.age / RIPPLE_LIFE).clamp(0.0, 1.0);
            let spread = 1.0 - (1.0 - progress).powi(2);
            let x = if index == 0 { 0.07 + spread * 0.80 } else { 0.93 - spread * 0.80 };
            let fade = (progress * 13.0).min(1.0) * (1.0 - progress).powi(3);
            glow(
                canvas, bounds, &mut paint, (x, 0.75 - 0.23 * spread),
                (0.25 + (0.20 + 0.18 * intensity) * spread, 0.68 + (0.22 + 0.25 * intensity) * spread),
                accents[index], opacity * ripple.strength * fade * (0.72 + 0.45 * intensity),
            );
        }
    }
    pub fn draw_effect(
        self, canvas: &Canvas, bounds: Rect, radius: f32, motion: &GradientMotion,
        pulse: f32, alpha: f32, style: super::MusicStyle,
    ) {
        use super::MusicStyle;
        if bounds.is_empty() || alpha <= 0.005 {
            return;
        }
        let MusicEnergy { bass, mids, highs } = motion.energy;
        let mut paint = Paint::default();
        paint.set_anti_alias(true);
        let highlights = Self { accents: self.highlight_accents(), ..self };
        match style {
            MusicStyle::Classic => {}
            MusicStyle::Glow => {
                let mut edge = bounds;
                edge.inset((2.0, 2.0));
                if edge.is_empty() {
                    return;
                }
                let r = (radius - 2.0).clamp(0.0, edge.height() * 0.5);
                let mut contour = skia_safe::Path::new();
                contour.add_rrect(skia_safe::RRect::new_rect_xy(edge, r, r), None);
                let mut measure = skia_safe::PathMeasure::new(&contour, true, None);
                let length = measure.length();
                paint.set_style(skia_safe::PaintStyle::Stroke);
                paint.set_stroke_width(1.25);
                paint.set_color(effect_color(mix(highlights.accents[0], highlights.accents[1], 0.5), alpha * (0.15 + 0.15 * bass)));
                canvas.draw_path(&contour, &paint);
                for (index, color) in highlights.accents.into_iter().enumerate() {
                    let distance = (motion.phase + 0.5 * index as f32).fract() * length;
                    let Some((point, _)) = measure.pos_tan(distance) else { continue };
                    let highlight = mix(color, [248.0; 3], 0.26);
                    let colors = [
                        effect_color(highlight, alpha * (0.41 + 0.36 * highs + 0.16 * pulse)),
                        effect_color(color, alpha * (0.18 + 0.24 * mids)),
                        effect_color(color, 0.0),
                    ];
                    let stops = [0.0, 0.32, 1.0];
                    let glow_radius = (bounds.width() * (0.16 + 0.13 * mids + 0.05 * bass)).clamp(13.0, 116.0);
                    if let Some(shader) = gradient_shader::radial(point, glow_radius,
                        colors.as_slice(), stops.as_slice(), TileMode::Clamp, None, None)
                    {
                        paint.set_color(Color::WHITE);
                        paint.set_shader(shader);
                        paint.set_stroke_width(5.5);
                        paint.set_alpha(66);
                        canvas.draw_path(&contour, &paint);
                        paint.set_stroke_width(1.6);
                        paint.set_alpha(255);
                        canvas.draw_path(&contour, &paint);
                    }
                }
            }
            MusicStyle::Pulse => highlights.draw_pulse(canvas, bounds, motion, alpha, &mut paint),
            MusicStyle::Wave => highlights.draw_wave(canvas, bounds, motion, pulse, alpha, &mut paint),
            MusicStyle::Spectrum => highlights.draw_spectrum(canvas, bounds, motion, pulse, alpha, &mut paint),
        }
    }

    fn draw_pulse(self, canvas: &Canvas, bounds: Rect, motion: &GradientMotion, alpha: f32, paint: &mut Paint) {
        let span = bounds.width();
        let height = bounds.height();
        for (index, beat) in motion.ripples.iter().enumerate() {
            if beat.strength == 0.0 {
                continue;
            }
            let life = beat.age / RIPPLE_LIFE;
            let direction = if index == 0 { 1.0 } else { -1.0 };
            let origin = 0.5 - direction * (0.32 + 0.035 * beat.energy.mids);
            let accent = self.accents[index];
            let echo = self.accents[1 - index];
            let flash = smooth(0.0, 0.09, life) * (1.0 - smooth(0.12, 0.56, life));
            paint.set_style(skia_safe::PaintStyle::Fill);
            glow(canvas, bounds, paint, (origin, 0.60), (0.19 + 0.24 * life, 0.59),
                accent, alpha * beat.strength * flash * 0.45);
            paint.set_style(skia_safe::PaintStyle::Stroke);
            for (delay, weight, tint) in [(0.19, 0.32, echo), (0.075, 0.48, mix(accent, echo, 0.34)), (0.0, 0.94, accent)] {
                let t = ((life - delay) / (1.0 - delay)).clamp(0.0, 1.0);
                let envelope = smooth(0.0, 0.11, t) * (1.0 - smooth(0.25, 1.0, t)).powi(2);
                let gain = alpha * weight * envelope * beat.strength;
                if gain < 0.007 {
                    continue;
                }
                let spread = 1.0 - (1.0 - t).powi(2);
                let x = bounds.left + span * (origin + direction * spread * 0.14);
                let y = bounds.center_y() + height * (0.16 - 0.21 * spread);
                let rx = span * (0.022 + spread * (0.60 + 0.12 * beat.energy.mids));
                let ry = height * (0.065 + spread * (0.40 + 0.16 * beat.energy.bass));
                let ring = Rect::from_xywh(-rx, -ry, 2.0 * rx, 2.0 * ry);
                let edge = direction * rx;
                let highlight = mix(tint, [245.0; 3], 0.18 + 0.28 * beat.energy.highs);
                let colors = [
                    effect_color(tint, gain * 0.04),
                    effect_color(tint, gain * 0.38),
                    effect_color(highlight, gain),
                    effect_color(tint, gain * 0.20),
                ];
                let stops = [0.0, 0.41, 0.81, 1.0];
                canvas.save();
                canvas.translate((x, y));
                canvas.rotate(direction * (7.0 - 4.0 * t), None);
                paint.set_shader(None);
                paint.set_stroke_width(8.0 - 3.0 * t);
                paint.set_color(effect_color(tint, gain * 0.23));
                canvas.draw_oval(ring, paint);
                if let Some(shader) = gradient_shader::linear(((-edge, 0.0), (edge, 0.0)),
                    colors.as_slice(), stops.as_slice(), TileMode::Clamp, None, None)
                {
                    paint.set_color(Color::WHITE);
                    paint.set_shader(shader);
                    paint.set_stroke_width(1.05 + 0.65 * (1.0 - t));
                    canvas.draw_oval(ring, paint);
                }
                canvas.restore();
            }
            paint.set_shader(None);
        }
    }

    fn draw_wave(self, canvas: &Canvas, bounds: Rect, motion: &GradientMotion, pulse: f32, alpha: f32, paint: &mut Paint) {
        const STEPS: usize = 40;
        let MusicEnergy { bass, mids, highs } = motion.energy;
        let phase = motion.phase * std::f32::consts::TAU;
        let height = bounds.height().min(104.0);
        let width = bounds.width();
        let beat_width = 0.18 + 0.10 * bass;
        let fronts = motion.ripples.map(|beat| {
            let time = (beat.age / RIPPLE_LIFE).clamp(0.0, 1.0);
            let envelope = smooth(0.0, 0.15, time) * (1.0 - smooth(0.42, 0.97, time));
            (time, beat.strength * envelope * (17.0 + 9.0 * beat.energy.bass))
        });
        for (layer, (depth, frequency, drift, opacity)) in [
            (0.47, 1.0, 1.0, 0.50),
            (0.59, 1.55, -1.0, 0.83),
            (0.72, 1.2, 1.0, 0.97),
        ].into_iter().enumerate() {
            let accent = self.accents[layer % 2];
            let other = self.accents[1 - layer % 2];
            let baseline = bounds.bottom - height * (1.0 - depth);
            let amplitude = (2.1 + (4.0 + 1.2 * layer as f32) * bass + 4.8 * mids)
                .min(height * 0.12);
            let body = (2.6 + 4.5 * bass + 14.0 * pulse + 3.5 * mids)
                * (0.68 + 0.32 * opacity);
            let vertices: [(f32, f32, f32); STEPS + 1] = std::array::from_fn(|sample| {
                let u = sample as f32 / STEPS as f32;
                let theta = u * std::f32::consts::TAU;
                let swell: f32 = fronts.iter().enumerate().map(|(index, (time, strength))| {
                    let travel = -0.07 + 1.14 * time;
                    let center = if (index + layer) % 2 == 0 { travel } else { 1.0 - travel };
                    let distance = (u - center) / beat_width;
                    (1.0 - distance * distance).max(0.0).powi(2) * strength
                }).sum();
                let shoulder = (frequency * theta + drift * phase + 1.4 * layer as f32).sin();
                let detail = ((frequency + 1.3) * theta - 2.0 * drift * phase).cos();
                let center = baseline + amplitude * (shoulder + (0.13 + 0.23 * mids) * detail);
                let taper = 0.20 + 0.80 * (std::f32::consts::PI * u).sin();
                let expansion = (body + swell * (0.55 + 0.12 * layer as f32)) * taper;
                let room = (center - bounds.top).min(bounds.bottom - center).max(1.0) - 0.8;
                let half = expansion * room / (expansion + room);
                (bounds.left + width * u, center - half, center + half)
            });
            let mut edge = skia_safe::Path::new();
            for (index, &(x, y, _)) in vertices.iter().enumerate() {
                if index == 0 {
                    edge.move_to((x, y));
                } else {
                    edge.line_to((x, y));
                }
            }
            let mut ribbon = edge.clone();
            let mut lower_edge = skia_safe::Path::new();
            for (index, &(x, _, bottom)) in vertices.iter().rev().enumerate() {
                ribbon.line_to((x, bottom));
                if index == 0 {
                    lower_edge.move_to((x, bottom));
                } else {
                    lower_edge.line_to((x, bottom));
                }
            }
            ribbon.close();
            let step = (phase + layer as f32 * 2.1).sin() * 0.16;
            let colors = [
                effect_color(accent, 0.0),
                effect_color(mix(accent, other, 0.12), alpha * opacity * (0.35 + 0.39 * bass)),
                effect_color(mix(other, [245.0; 3], 0.22 * highs), alpha * opacity * (0.32 + 0.39 * mids)),
                effect_color(other, alpha * opacity * (0.16 + 0.16 * mids)),
                effect_color(accent, 0.0),
            ];
            // Let the ribbon continue behind the spectrum with less fill on the right.
            let stops = [0.0, 0.28 + step, 0.53 + 0.50 * step, 0.76, 1.0];
            if let Some(shader) = gradient_shader::linear(((bounds.left, baseline), (bounds.right, baseline)),
                colors.as_slice(), stops.as_slice(), TileMode::Clamp, None, None)
            {
                paint.set_color(Color::WHITE);
                paint.set_shader(shader);
                paint.set_style(skia_safe::PaintStyle::Fill);
                paint.set_alpha(136);
                canvas.draw_path(&ribbon, paint);
                paint.set_alpha(255);
                paint.set_style(skia_safe::PaintStyle::Stroke);
                paint.set_stroke_width(0.85 + 0.65 * highs);
                canvas.draw_path(&edge, paint);
                paint.set_stroke_width(0.55 + 0.40 * highs);
                paint.set_alpha((170.0 + 55.0 * pulse) as u8);
                canvas.draw_path(&lower_edge, paint);
            }
            paint.set_shader(None);
        }
    }

    fn draw_spectrum(self, canvas: &Canvas, bounds: Rect, motion: &GradientMotion, pulse: f32, alpha: f32, paint: &mut Paint) {
        let MusicEnergy { bass, mids, highs } = motion.energy;
        let phase = motion.phase * std::f32::consts::TAU;
        for (index, accent) in self.accents.into_iter().enumerate() {
            let side = if index == 0 { -1.0 } else { 1.0 };
            let aim = beam_angle(side, phase, mids);
            let origin = 0.5 + side * 0.23;
            let reflection = origin + (aim / 110.0).clamp(-0.15, 0.15);
            glow(canvas, bounds, paint, (reflection, 0.94), (0.20 + bass * 0.13, 0.74),
                accent, alpha * (0.16 + 0.19 * pulse + 0.19 * bass));
            glow(canvas, bounds, paint, (origin, 0.92), (0.076 + 0.053 * mids, 0.25 + 0.15 * pulse),
                mix(accent, [249.0; 3], 0.24 + 0.30 * highs), alpha * (0.14 + 0.23 * pulse + 0.27 * highs));
        }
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
    use skia_safe::{vertices::VertexMode, BlendMode, Point, Vertices};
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

    const RAYS: [(f32, f32); 7] = [
        (-1.0, 0.0), (-0.43, 0.19), (-0.12, 0.74), (0.0, 1.0),
        (0.12, 0.74), (0.43, 0.19), (1.0, 0.0),
    ];
    const STATIONS: [(f32, f32); 6] = [
        (0.0, 0.92), (0.12, 1.0), (0.33, 0.85), (0.57, 0.57), (0.79, 0.21), (1.0, 0.0),
    ];
    const POINTS: usize = RAYS.len() * STATIONS.len();
    let mut positions = [Point::default(); POINTS];
    let mut colors = [Color::TRANSPARENT; POINTS];
    for (row, (distance, fade)) in STATIONS.into_iter().enumerate() {
        let width = 4.0 + distance * (11.0 + 8.0 * beam.strength);
        for (column, (ray, brightness)) in RAYS.into_iter().enumerate() {
            let at = row * RAYS.len() + column;
            positions[at] = Point::new(length * distance, width * ray);
            let white = (brightness * (1.11 - 0.25 * distance)).clamp(0.0, 1.0);
            colors[at] = effect_color(mix(tint, core, white), gain * fade * brightness);
        }
    }
    let indices: [u16; (STATIONS.len() - 1) * (RAYS.len() - 1) * 6] = std::array::from_fn(|i| {
        let cell = i / 6;
        let row = cell / (RAYS.len() - 1);
        let column = cell % (RAYS.len() - 1);
        let start = (row * RAYS.len() + column) as u16;
        let next = start + RAYS.len() as u16;
        [start, start + 1, next, next, start + 1, next + 1][i % 6]
    });
    let vertices = Vertices::new_copy(VertexMode::Triangles, &positions, &positions, &colors, Some(&indices));
    canvas.save();
    canvas.translate(origin);
    canvas.rotate(dy.atan2(dx).to_degrees(), None);
    let mut paint = Paint::default();
    paint.set_color(Color::WHITE);
    canvas.draw_vertices(&vertices, BlendMode::Modulate, &paint);
    canvas.restore();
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
    use skia_safe::{vertices::VertexMode, BlendMode, Point, Vertices};
    const RAYS: [(f32, f32); 9] = [
        (-1.0, 0.0), (-0.78, 0.12), (-0.47, 0.39), (-0.17, 0.78), (0.0, 1.0),
        (0.17, 0.78), (0.47, 0.39), (0.78, 0.12), (1.0, 0.0),
    ];
    const STATIONS: [(f32, f32); 9] = [
        (0.00, 0.61), (0.08, 1.0), (0.18, 0.92), (0.30, 0.72), (0.43, 0.53),
        (0.58, 0.33), (0.72, 0.17), (0.87, 0.06), (1.00, 0.0),
    ];
    const POINTS: usize = RAYS.len() * STATIONS.len();
    let mut positions = [Point::default(); POINTS];
    let mut colors = [Color::TRANSPARENT; POINTS];
    let time = (beam.front.age / RIPPLE_LIFE).clamp(0.0, 1.0);
    let sweep = 0.03 + time * 0.93;
    let crest = beam.front.strength * smooth(0.0, 0.09, time) * (1.0 - smooth(0.40, 0.98, time));
    for (row, (distance, fade)) in STATIONS.into_iter().enumerate() {
        let packet = crest * (1.0 - ((distance - sweep) / 0.23).powi(2)).max(0.0);
        let width = 3.5 + beam.aperture * distance.powf(0.72);
        for (column, (ray, gain)) in RAYS.into_iter().enumerate() {
            let at = row * RAYS.len() + column;
            positions[at] = Point::new(width * ray, length * distance);
            let fringe = (1.0 - gain) * (0.34 + 0.34 * distance);
            let tint = mix(beam.color, beam.edge, fringe);
            let tint = mix(tint, [248.0; 3], gain * (0.15 + 0.27 * packet + 0.15 * beam.shimmer));
            let light = beam.strength * fade * gain * (0.83 + 0.83 * packet);
            colors[at] = effect_color(tint, light);
        }
    }
    let indices: [u16; (STATIONS.len() - 1) * (RAYS.len() - 1) * 6] = std::array::from_fn(|i| {
        let cell = i / 6;
        let row = cell / (RAYS.len() - 1);
        let column = cell % (RAYS.len() - 1);
        let start = (row * RAYS.len() + column) as u16;
        let next = start + RAYS.len() as u16;
        [start, start + 1, next, next, start + 1, next + 1][i % 6]
    });
    let vertices = Vertices::new_copy(VertexMode::Triangles, &positions, &positions, &colors, Some(&indices));
    canvas.save();
    canvas.translate(origin);
    canvas.rotate(angle, None);
    let mut paint = Paint::default();
    paint.set_color(Color::WHITE);
    canvas.draw_vertices(&vertices, BlendMode::Modulate, &paint);
    canvas.restore();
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
        let [red, green, blue] = album.spectrum_tint();
        assert!(blue > green + 45.0 && green > red);
        assert_eq!(album.background, [241.0; 3]);

        let single = Palette::from_pixels(&[25, 108, 219, 255]);
        assert_eq!(single.background, [25.0, 108.0, 219.0]);
        assert!(single.accents.iter().all(|color| color[2] > color[1] && color[1] > color[0]));
        assert_ne!(single.accents[0], single.accents[1]);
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
                palette.draw(surface.canvas(), bounds, &motion, 0.9, 1.0, style.intensity());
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
                        .any(|(before, after)| luma(rgb(after)) - luma(rgb(before)) >= 12.0),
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
        let bass = steady(0..2);
        let mids = steady(2..6);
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
        let light = &images[4];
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
        for (index, style) in MusicStyle::ALL.into_iter().enumerate().skip(1) {
            assert_ne!(images[index], render(style, &later));
        }


        if let Some(path) = std::env::var_os("WINDOW_ISLAND_MUSIC_PREVIEW") {
            let mut sheet = skia_safe::surfaces::raster_n32_premul((1260, 644)).unwrap();
            let canvas = sheet.canvas();
            canvas.clear(Color::from_rgb(19, 20, 25));
            let font = skia_safe::Font::new(
                skia_safe::FontMgr::default().match_family_style("Segoe UI", skia_safe::FontStyle::normal()).unwrap(),
                14.0);
            let mut text = Paint::default();
            text.set_anti_alias(true);
            text.set_color(Color::WHITE);
            for (row, style) in [MusicStyle::Pulse, MusicStyle::Wave, MusicStyle::Spectrum].into_iter().enumerate() {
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
                    palette.draw(canvas, bounds, &motion, pulse, 1.0, style.intensity());
                    palette.draw_effect(canvas, bounds, 28.0, &motion, pulse, 1.0, style);

                    canvas.draw_str("Night Drive", (x + 145.0, y + 34.0), &font, &text);
                    canvas.draw_str("Arctic Lights", (x + 145.0, y + 53.0), &font, &text);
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
