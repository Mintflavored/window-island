use rustfft::{num_complex::Complex, FftPlanner};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

const BANDS: usize = 9;
pub const VISUAL_BANDS: usize = 15;
const VISUAL_EDGES: [f32; VISUAL_BANDS + 1] = [
    30.0, 55.0, 80.0, 120.0, 180.0, 270.0, 400.0, 600.0, 900.0, 1350.0, 2000.0, 3000.0, 4500.0,
    6800.0, 11000.0, 20000.0,
];
const FFT_SIZE: usize = 2048;
const SAMPLE_RATE: usize = 48_000;
const EDGES: [f32; 10] = [
    30.0, 80.0, 160.0, 320.0, 640.0, 1250.0, 2500.0, 5000.0, 10000.0, 20000.0,
];

#[derive(Default)]
pub struct BassPulse {
    baseline: [f32; 3],
    envelope: [f32; 3],
    above_threshold: bool,
    cooldown: f32,
    level: f32,
}

impl BassPulse {
    pub fn step(&mut self, spectrum: [f32; BANDS], dt: f32) -> (f32, Option<f32>) {
        self.level *= (-8.0 * dt).exp();
        self.cooldown = (self.cooldown - dt).max(0.0);
        let follow = 1.0 - (-72.0 * dt).exp();
        let adapt = 1.0 - (-10.0 * dt).exp();
        let mut score = 0.0;
        let mut lift = 0.0;
        let mut change = 0.0;
        // A kick in one band can be audible over a sustained note in another band.
        for (index, weight) in [1.0, 0.85, 0.68].into_iter().enumerate() {
            let input = spectrum[index];
            let envelope = &mut self.envelope[index];
            let baseline = &mut self.baseline[index];
            let delta = (input - *envelope) * follow;
            change += delta;
            *envelope += delta;
            let threshold = 0.014 + 0.07 * *baseline;
            let contrast = weight * (*envelope - *baseline) / threshold;
            if contrast > score {
                score = contrast;
                lift = weight * (input - *baseline);
            }
            *baseline += (*envelope - *baseline) * adapt;
        }
        if score < 0.72 {
            self.above_threshold = false;
        }
        let mut onset = None;
        // Reject narrow rebounds during a sharp overall decay.
        if self.cooldown == 0.0 && !self.above_threshold && score > 1.0 && change > -3.2 * dt {
            self.level = (0.25 + 1.65 * lift).clamp(0.25, 1.0);
            self.above_threshold = true;
            self.cooldown = 0.080;
            onset = Some(self.level);
        }
        (self.level, onset)
    }
}

#[derive(Default)]
struct Spectrum {
    motion: [AtomicU32; BANDS],
    visual: [AtomicU32; VISUAL_BANDS],
}

impl Spectrum {
    fn clear(&self) {
        for level in self.motion.iter().chain(&self.visual) {
            level.store(0, Ordering::Relaxed);
        }
    }
}

pub struct Meter {
    enabled: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    bands: Arc<Spectrum>,
}
impl Meter {
    #[cfg(test)]
    pub(crate) fn benchmark() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            bands: Arc::new(Spectrum::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn benchmark_levels(&self, levels: [f32; BANDS]) {
        for (band, level) in self.bands.motion.iter().zip(levels) {
            band.store(level.to_bits(), Ordering::Relaxed);
        }
        for (index, band) in self.bands.visual.iter().enumerate() {
            band.store(
                levels[index * BANDS / VISUAL_BANDS].to_bits(),
                Ordering::Relaxed,
            );
        }
    }

    pub fn start() -> Self {
        let enabled = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let bands = Arc::new(Spectrum::default());
        let (active, running, levels) = (enabled.clone(), alive.clone(), bands.clone());
        thread::spawn(move || {
            let Ok(_com) = wmi::COMLibrary::without_security() else {
                return;
            };
            while running.load(Ordering::Relaxed) {
                if !active.load(Ordering::Relaxed) {
                    levels.clear();
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                let _ = capture(&active, &running, &levels);
                levels.clear();
                thread::sleep(Duration::from_millis(250));
            }
        });
        Self {
            enabled,
            alive,
            bands,
        }
    }
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }
    pub fn levels(&self) -> [f32; BANDS] {
        std::array::from_fn(|i| f32::from_bits(self.bands.motion[i].load(Ordering::Relaxed)))
    }

    pub fn visual_levels(&self) -> [f32; VISUAL_BANDS] {
        std::array::from_fn(|i| f32::from_bits(self.bands.visual[i].load(Ordering::Relaxed)))
    }
}
impl Drop for Meter {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

fn capture(
    active: &AtomicBool,
    running: &AtomicBool,
    levels: &Spectrum,
) -> Result<(), Box<dyn std::error::Error>> {
    let enumerator = DeviceEnumerator::new()?;
    let device = enumerator.get_default_device(Direction::Render)?;
    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE, 2, None);
    let (_, period) = client.get_device_period()?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: period,
    };
    client.initialize_client(&format, Direction::Capture, mode, None)?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    let mut queue = VecDeque::new();
    let mut samples = VecDeque::with_capacity(FFT_SIZE);
    let mut analysis = FftAnalysis::new();
    while active.load(Ordering::Relaxed) && running.load(Ordering::Relaxed) {
        capture.read_from_device_to_deque(&mut queue)?;
        let frames = queue.make_contiguous().chunks_exact(8);
        let count = frames.len();
        if count > 0 {
            let kept = count.min(FFT_SIZE);
            samples.drain(..(samples.len() + kept).saturating_sub(FFT_SIZE));
            samples.extend(frames.skip(count - kept).map(|frame| {
                let l = f32::from_le_bytes(frame[0..4].try_into().unwrap());
                let r = f32::from_le_bytes(frame[4..8].try_into().unwrap());
                let sample = (l + r) * 0.5;
                if sample.is_finite() {
                    sample
                } else {
                    0.0
                }
            }));
            queue.drain(..count * 8);
            if samples.len() == FFT_SIZE {
                analysis.analyze(&samples, levels);
            }
        }
        // Stop displaying the previous spectrum when the output falls silent.
        if event.wait_for_event(100).is_err() {
            levels.clear();
            samples.clear();
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

struct FftAnalysis {
    transform: Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
    data: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl FftAnalysis {
    fn new() -> Self {
        let transform = FftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        let window = (0..FFT_SIZE)
            .map(|index| {
                0.5 - 0.5
                    * (2.0 * std::f32::consts::PI * index as f32 / (FFT_SIZE - 1) as f32).cos()
            })
            .collect();
        Self {
            window,
            data: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            scratch: vec![Complex::new(0.0, 0.0); transform.get_inplace_scratch_len()],
            transform,
        }
    }

    fn analyze(&mut self, samples: &VecDeque<f32>, levels: &Spectrum) {
        for (value, (sample, window)) in self.data.iter_mut().zip(samples.iter().zip(&self.window))
        {
            *value = Complex::new(sample * window, 0.0);
        }
        self.transform
            .process_with_scratch(&mut self.data, &mut self.scratch);
        write_bands(&self.data, &EDGES, &levels.motion, true);
        write_bands(&self.data, &VISUAL_EDGES, &levels.visual, false);
    }
}

fn write_bands(data: &[Complex<f32>], edges: &[f32], levels: &[AtomicU32], overlap: bool) {
    debug_assert_eq!(levels.len() + 1, edges.len());
    let bins_per_hz = FFT_SIZE as f32 / SAMPLE_RATE as f32;
    for (band, (bounds, level)) in edges.windows(2).zip(levels).enumerate() {
        let left = bounds[0] * bins_per_hz;
        let low = if overlap || band == 0 {
            left.floor()
        } else {
            left.ceil()
        } as usize;
        let low = low.max(1);
        let high = ((bounds[1] * bins_per_hz).ceil() as usize).min(FFT_SIZE / 2);
        let energy = data[low..high.max(low + 1)]
            .iter()
            .map(|z| z.norm_sqr())
            .sum::<f32>()
            .sqrt()
            / (FFT_SIZE as f32 * 0.25);
        // A soft knee keeps loud bass levels distinct instead of clipping the spectrum.
        let value = (energy / (energy + 0.18)).sqrt();
        level.store(value.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(crate) fn benchmark_fft(mut measure: impl FnMut(&mut dyn FnMut())) {
    let samples = (0..FFT_SIZE).map(|i| (i as f32 * 0.045).sin()).collect();
    let mut analysis = FftAnalysis::new();
    let levels = Spectrum::default();
    measure(&mut || analysis.analyze(&samples, &levels));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_bands_separate_tones_from_different_frequency_ranges() {
        let mut analysis = FftAnalysis::new();
        let levels = Spectrum::default();
        for (frequency, expected) in [(70.3125, 1), (1025.0, 8), (8000.0, 13)] {
            let samples = (0..FFT_SIZE)
                .map(|index| {
                    (std::f32::consts::TAU * frequency * index as f32 / SAMPLE_RATE as f32).sin()
                })
                .collect();
            analysis.analyze(&samples, &levels);
            let peak = levels
                .visual
                .iter()
                .enumerate()
                .max_by_key(|(_, value)| value.load(Ordering::Relaxed))
                .map(|(index, _)| index);
            assert_eq!(peak, Some(expected), "{frequency} Hz");
        }
    }

    #[test]
    fn quiet_gradual_bass_beats_register_at_different_refresh_rates() {
        for hz in [60.0, 144.0, 240.0] {
            let frame = 1.0 / hz;
            let mut pulse = BassPulse::default();
            let mut onsets = 0;
            for sample in 0..(2.0 * hz) as usize {
                let position = (sample as f32 * frame) % 0.5;
                let beat = (position / 0.085).min(1.0)
                    * (1.0 - ((position - 0.11) / 0.11).clamp(0.0, 1.0));
                let mut bands = [0.0; BANDS];
                bands[0] = 0.12 * beat;
                bands[1] = 0.07 * beat;
                onsets += usize::from(pulse.step(bands, frame).1.is_some());
            }
            assert_eq!(onsets, 4, "{hz} Hz");
        }
    }

    #[test]
    fn loud_bass_still_has_dynamic_range_in_the_spectrum() {
        let mut analysis = FftAnalysis::new();
        let levels = Spectrum::default();
        let mut measure = |amplitude: f32| {
            let samples = (0..FFT_SIZE)
                .map(|index| {
                    (std::f32::consts::TAU * 46.875 * index as f32 / SAMPLE_RATE as f32).sin()
                        * amplitude
                })
                .collect();
            analysis.analyze(&samples, &levels);
            f32::from_bits(levels.motion[0].load(Ordering::Relaxed))
        };
        let lower = measure(0.35);
        let higher = measure(0.75);
        assert!(higher > lower + 0.07 && higher < 0.99);
    }

    #[test]
    fn bass_impulse_reacts_to_onsets_and_decays_during_sustained_notes() {
        let mut pulse = BassPulse::default();
        let frame = 1.0 / 120.0;
        assert_eq!(pulse.step([0.0; BANDS], frame), (0.0, None));
        let mut hit = [0.0; BANDS];
        hit[0] = 0.8;
        assert!(pulse.step(hit, frame).1.is_some_and(|onset| onset > 0.8));
        for _ in 0..150 {
            assert!(pulse.step(hit, frame).1.is_none());
        }
        assert!(pulse.step(hit, frame).0 < 0.01);
        for _ in 0..90 {
            pulse.step([0.0; BANDS], frame);
        }
        assert!(pulse.step(hit, frame).1.is_some_and(|onset| onset > 0.8));
    }

    #[test]
    fn fft_and_detector_keep_percussion_separate_from_sustained_audio() {
        for fps in [60, 144, 240] {
            for (name, period, frequency, loudness, attack, decay, floor) in [
                ("sparse kick", 0.50, 55.0, 0.34, 0.005, 0.13, 0.0),
                ("quiet kick", 0.50, 55.0, 0.003, 0.008, 0.13, 0.0),
                ("soft attack", 0.50, 70.0, 0.008, 0.095, 0.07, 0.0),
                (
                    "kick over sustained bass",
                    0.50,
                    60.0,
                    0.15,
                    0.01,
                    0.13,
                    0.14,
                ),
                ("low tom", 0.50, 137.0, 0.09, 0.01, 0.09, 0.0),
                ("high tom", 0.50, 178.0, 0.09, 0.01, 0.09, 0.0),
                ("fast kicks", 0.15, 55.0, 0.18, 0.005, 0.065, 0.0),
                ("very fast kicks", 0.117, 55.0, 0.18, 0.005, 0.050, 0.0),
                (
                    "quiet kick over bass",
                    0.143,
                    65.0,
                    0.025,
                    0.009,
                    0.085,
                    0.12,
                ),
                ("treble only", 0.50, 3000.0, 0.30, 0.005, 0.10, 0.0),
                ("steady bass", 0.50, 55.0, 0.0, 0.0, 0.13, 0.15),
                ("low noise", 0.50, 55.0, 0.0, 0.0, 0.13, 0.0),
                ("silence", 0.50, 55.0, 0.0, 0.0, 0.13, 0.0),
            ] {
                let frame = 1.0 / fps as f32;
                let start = 1.0;
                let count = 10;
                let beats = (0..count)
                    .map(|k| start + k as f32 * period)
                    .collect::<Vec<_>>();
                let total = start + count as f32 * period + 0.35;
                let mut analysis = FftAnalysis::new();
                let levels = Spectrum::default();
                let mut samples = VecDeque::with_capacity(FFT_SIZE);
                let mut detector = BassPulse::default();
                let mut detections = Vec::new();
                let mut i = 0;
                let mut next_fft = FFT_SIZE;
                let mut next_frame = 0.0;
                let mut rng = 43_u32;
                while (i as f32) < total * SAMPLE_RATE as f32 {
                    let t = i as f32 / SAMPLE_RATE as f32;
                    let since = t - start;
                    let k = (since / period).floor() as i32;
                    let phase = since - k as f32 * period;
                    let hit = if (0..count).contains(&k) && loudness > 0.0 {
                        (phase / attack).clamp(0.0, 1.0)
                            * (-(phase - attack).max(0.0) / decay).exp()
                    } else {
                        0.0
                    };
                    let signal = loudness * hit * (std::f32::consts::TAU * frequency * t).sin();
                    let bed = floor * (std::f32::consts::TAU * 42.0 * t).sin() * (t / 0.6).min(1.0);
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    let noise = if name == "low noise" {
                        ((rng >> 8) as f32 / 16777216.0 - 0.5) * 0.001
                    } else {
                        0.0
                    };
                    if samples.len() == FFT_SIZE {
                        samples.pop_front();
                    }
                    samples.push_back(signal + bed + noise);
                    i += 1;
                    if i == next_fft {
                        analysis.analyze(&samples, &levels);
                        next_fft += 480;
                    }
                    if t >= next_frame {
                        let spectrum = std::array::from_fn(|j| {
                            f32::from_bits(levels.motion[j].load(Ordering::Relaxed))
                        });
                        if let Some(_strength) = detector.step(spectrum, frame).1 {
                            detections.push(t);
                        }
                        next_frame += frame;
                    }
                }
                let expected = loudness > 0.0 && name != "treble only";
                let mut delays = Vec::new();
                let mut extras = 0;
                for hit in &detections {
                    if expected {
                        let nearest = beats.iter().rposition(|beat| *beat <= *hit);
                        if let Some(index) = nearest {
                            if *hit - beats[index] <= 0.115
                                && !delays.iter().any(|(i, _)| *i == index)
                            {
                                delays.push((index, *hit - beats[index]));
                                continue;
                            }
                        }
                    }
                    if *hit >= 0.6 {
                        extras += 1;
                    }
                }
                let minimum = match name {
                    "very fast kicks" | "quiet kick over bass" => 8,
                    _ if expected => count as usize,
                    _ => 0,
                };
                let delay = delays.iter().map(|(_, d)| *d).fold(0.0, f32::max);
                println!(
                    "{fps:3} {name:24} {:2}/{} extra={extras} max={:3.0}ms",
                    delays.len(),
                    if expected { count } else { 0 },
                    delay * 1000.0
                );
                assert_eq!(extras, 0, "{fps} Hz, {name}: extra impulses");
                assert!(
                    delays.len() >= minimum,
                    "{fps} Hz, {name}: too many missed impulses"
                );
            }
        }
    }
}
