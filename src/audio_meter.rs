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
const ECLIPSE_FFT_SIZE: usize = 8192;
const ECLIPSE_HOP: usize = 1600;
const SAMPLE_RATE: usize = 48_000;
const BEAT_EDGES: [f32; 4] = [30.0, 80.0, 160.0, 320.0];
const EDGES: [f32; 10] = [
    30.0, 80.0, 120.0, 180.0, 360.0, 760.0, 2000.0, 4500.0, 10000.0, 20000.0,
];

pub(crate) fn visual_frequency_groups(bands: &[f32; VISUAL_BANDS]) -> [&[f32]; 3] {
    [&bands[..4], &bands[4..10], &bands[10..]]
}

pub(crate) fn motion_frequency_groups(bands: &[f32; BANDS]) -> [&[f32]; 3] {
    [&bands[..3], &bands[3..6], &bands[6..]]
}

pub(crate) fn peak(levels: &[f32]) -> f32 {
    levels.iter().copied().fold(0.0, f32::max)
}

#[derive(Default)]
pub struct BassPulse {
    baseline: [f32; 3],
    envelope: [f32; 3],
    above_threshold: bool,
    cooldown: f32,
    level: f32,
}

impl BassPulse {
    pub fn step(&mut self, spectrum: [f32; 3], dt: f32) -> (f32, Option<f32>) {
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
    beat: [AtomicU32; 3],
    visual: [AtomicU32; VISUAL_BANDS],
    eclipse: AtomicU32,
}

impl Spectrum {
    fn clear(&self) {
        for level in self.motion.iter().chain(&self.visual).chain(&self.beat).chain([&self.eclipse]) {
            level.store(0, Ordering::Relaxed);
        }
    }
}

pub struct Meter {
    wake: std::sync::mpsc::SyncSender<()>,
    enabled: Arc<AtomicBool>,
    eclipse_enabled: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    bands: Arc<Spectrum>,
}
impl Meter {
    #[cfg(test)]
    pub(crate) fn benchmark() -> Self {
        Self {
            wake: std::sync::mpsc::sync_channel(1).0,
            enabled: Arc::new(AtomicBool::new(false)),
            eclipse_enabled: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            bands: Arc::new(Spectrum::default()),
        }
    }

    #[cfg(test)]
    pub(crate) fn benchmark_levels(&self, levels: [f32; BANDS]) {
        for (band, level) in self.bands.motion.iter().zip(levels) {
            band.store(level.to_bits(), Ordering::Relaxed);
        }
        for (band, level) in self.bands.beat.iter().zip(levels) {
            band.store(level.to_bits(), Ordering::Relaxed);
        }
        self.bands.eclipse.store(levels[1].to_bits(), Ordering::Relaxed);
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
        let eclipse_enabled = Arc::new(AtomicBool::new(false));
        let (active, running, levels) = (enabled.clone(), alive.clone(), bands.clone());
        let eclipse = eclipse_enabled.clone();
        let (wake, requests) = std::sync::mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut com = None;
            let mut retry = Duration::from_millis(250);
            while running.load(Ordering::Relaxed) {
                if !active.load(Ordering::Acquire) {
                    if requests.recv().is_err() { break; }
                    continue;
                }
                if com.is_none() {
                    com = wmi::COMLibrary::without_security().ok();
                }
                let started = std::time::Instant::now();
                let failed = com.is_none() || capture(&active, &running, &eclipse, &levels).is_err();
                levels.clear();
                if !failed || started.elapsed() > Duration::from_secs(5) {
                    retry = Duration::from_millis(250);
                }
                if failed && active.load(Ordering::Acquire) {
                    if matches!(requests.recv_timeout(retry), Err(std::sync::mpsc::RecvTimeoutError::Disconnected)) {
                        break;
                    }
                    retry = (retry * 2).min(Duration::from_secs(4));
                }
            }
        });
        Self {
            wake,
            enabled,
            eclipse_enabled,
            alive,
            bands,
        }
    }
    pub fn set_enabled(&self, enabled: bool) {
        if self.enabled.load(Ordering::Relaxed) != enabled {
            self.enabled.store(enabled, Ordering::Release);
            if enabled { let _ = self.wake.try_send(()); }
        }
    }
    pub fn set_eclipse_enabled(&self, enabled: bool) {
        self.eclipse_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn beat_levels(&self) -> [f32; 3] {
        std::array::from_fn(|i| f32::from_bits(self.bands.beat[i].load(Ordering::Relaxed)))
    }

    pub fn eclipse_level(&self) -> f32 {
        f32::from_bits(self.bands.eclipse.load(Ordering::Relaxed))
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
    eclipse_enabled: &AtomicBool,
    levels: &Spectrum,
) -> Result<(), Box<dyn std::error::Error>> {
    let enumerator = DeviceEnumerator::new()?;
    let device = enumerator.get_default_device(Direction::Render)?;
    let device_id = device.get_id().ok();
    let mut next_device_check = std::time::Instant::now() + Duration::from_secs(2);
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
    let mut eclipse = None;
    let mut eclipse_pending = 0;
    while active.load(Ordering::Relaxed) && running.load(Ordering::Relaxed) {
        let now = std::time::Instant::now();
        if now >= next_device_check {
            next_device_check = now + Duration::from_secs(2);
            let current = enumerator.get_default_device(Direction::Render).and_then(|device| device.get_id()).ok();
            if current != device_id || current.is_none() { break; }
        }
        capture.read_from_device_to_deque(&mut queue)?;
        let frames = queue.make_contiguous().chunks_exact(8);
        let count = frames.len();
        if count > 0 {
            let capacity = if eclipse_enabled.load(Ordering::Relaxed) {
                ECLIPSE_FFT_SIZE
            } else {
                levels.eclipse.store(0, Ordering::Relaxed);
                eclipse_pending = 0;
                FFT_SIZE
            };
            let kept = count.min(capacity);
            samples.drain(..(samples.len() + kept).saturating_sub(capacity));
            samples.extend(frames.skip(count - kept).map(stereo_frame));
            queue.drain(..count * 8);
            if samples.len() >= FFT_SIZE {
                analysis.analyze_stereo(samples.iter().skip(samples.len() - FFT_SIZE).copied(), levels);
            }
            if capacity == ECLIPSE_FFT_SIZE {
                eclipse_pending += kept;
                if samples.len() == ECLIPSE_FFT_SIZE && eclipse_pending >= ECLIPSE_HOP {
                    eclipse_pending = 0;
                    let fft = eclipse.get_or_insert_with(|| StereoFft::new(ECLIPSE_FFT_SIZE));
                    fft.process(samples.iter().copied());
                    levels.eclipse.store(fft.eclipse_level().to_bits(), Ordering::Relaxed);
                }
            }
        }
        // Stop displaying the previous spectrum when the output falls silent.
        if event.wait_for_event(100).is_err() {
            levels.clear();
            samples.clear();
            eclipse_pending = 0;
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

fn stereo_frame(frame: &[u8]) -> Complex<f32> {
    let channel = |start| {
        let sample = f32::from_le_bytes(frame[start..start + 4].try_into().unwrap());
        if sample.is_finite() { sample } else { 0.0 }
    };
    Complex::new(channel(0), channel(4))
}

struct StereoFft {
    transform: Arc<dyn rustfft::Fft<f32>>,
    window: Vec<f32>,
    data: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl StereoFft {
    fn new(size: usize) -> Self {
        let transform = FftPlanner::<f32>::new().plan_fft_forward(size);
        let window = (0..size)
            .map(|index| 0.5 - 0.5 * (std::f32::consts::TAU * index as f32 / (size - 1) as f32).cos())
            .collect();
        Self {
            window,
            data: vec![Complex::new(0.0, 0.0); size],
            scratch: vec![Complex::new(0.0, 0.0); transform.get_inplace_scratch_len()],
            transform,
        }
    }

    fn process(&mut self, samples: impl ExactSizeIterator<Item = Complex<f32>>) {
        debug_assert_eq!(samples.len(), self.data.len());
        for ((value, &window), sample) in self.data.iter_mut().zip(&self.window).zip(samples) {
            *value = sample * window;
        }
        self.transform.process_with_scratch(&mut self.data, &mut self.scratch);
    }

    fn power(&self, bin: usize) -> f64 {
        // With L in the real component and R in the imaginary component,
        // mirrored bins give twice the combined channel power in one FFT.
        let mirror = if bin == 0 { 0 } else { self.data.len() - bin };
        0.25 * (f64::from(self.data[bin].norm_sqr()) + f64::from(self.data[mirror].norm_sqr()))
    }

    fn eclipse_level(&self) -> f32 {
        let bin_hz = SAMPLE_RATE as f64 / self.data.len() as f64;
        let first = (80.0 / bin_hz).round() as usize;
        let last = (120.0 / bin_hz).round() as usize;
        let mut energy = 0.0_f64;
        for bin in first..=last {
            let below = self.power(bin - 1);
            let center = self.power(bin);
            let above = self.power(bin + 1);
            if center <= below || center <= above { continue; }
            // Interpolate the peak of the Hann lobe before applying the frequency gate.
            let (left, mid, right) = (below.max(1e-20).ln(), center.ln(), above.max(1e-20).ln());
            let offset = 0.5 * (left - right) / (left - 2.0 * mid + right);
            let frequency = (bin as f64 + offset) * bin_hz;
            // Small shoulders avoid flicker at the intended edges of the band.
            let weight = ((frequency - 78.0) / 3.0).clamp(0.0, 1.0)
                * ((122.0 - frequency) / 3.0).clamp(0.0, 1.0);
            energy = energy.max((below + center + above) * weight * weight);
        }
        compress(energy, self.data.len())
    }
}

struct FftAnalysis(StereoFft);

impl FftAnalysis {
    fn new() -> Self {
        Self(StereoFft::new(FFT_SIZE))
    }

    #[cfg(test)]
    fn analyze(&mut self, samples: &VecDeque<f32>, levels: &Spectrum) {
        self.analyze_stereo(samples.iter().map(|&sample| Complex::new(sample, sample)), levels);
    }

    fn analyze_stereo(&mut self, samples: impl ExactSizeIterator<Item = Complex<f32>>, levels: &Spectrum) {
        self.0.process(samples);
        // Accumulate in f64 so a quiet treble bin stays measurable after stronger lows.
        let mut power = [0.0_f64; FFT_SIZE / 2 + 1];
        for index in 0..FFT_SIZE / 2 {
            power[index + 1] = power[index] + self.0.power(index);
        }
        write_bands(&power, &EDGES, &levels.motion, false);
        write_bands(&power, &VISUAL_EDGES, &levels.visual, false);
        write_bands(&power, &BEAT_EDGES, &levels.beat, true);
    }
}

fn compress(power: f64, size: usize) -> f32 {
    let energy = power.sqrt() as f32 / (size as f32 * 0.25);
    (energy / (energy + 0.18)).sqrt()
}

fn write_bands(power: &[f64], edges: &[f32], levels: &[AtomicU32], overlap: bool) {
    debug_assert_eq!(levels.len() + 1, edges.len());
    let bins_per_hz = FFT_SIZE as f32 / SAMPLE_RATE as f32;
    for (band, (bounds, level)) in edges.windows(2).zip(levels).enumerate() {
        let left = bounds[0] * bins_per_hz;
        let low = if band == 0 || overlap {
            left.floor()
        } else {
            left.ceil()
        } as usize;
        let low = low.max(1);
        let high = ((bounds[1] * bins_per_hz).ceil() as usize).min(FFT_SIZE / 2);
        // A soft knee keeps loud bass levels distinct instead of clipping the spectrum.
        let value = compress(power[high.max(low + 1)] - power[low], FFT_SIZE);
        level.store(value.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(crate) fn preview_spectrum(samples: &[f32], frame: impl FnMut([f32; BANDS], [f32; VISUAL_BANDS], [f32; 3])) {
    let mut frame = frame;
    let mut analysis = FftAnalysis::new();
    let meter = Meter::benchmark();
    let mut window = VecDeque::from(vec![0.0; FFT_SIZE]);

    for batch in samples.chunks_exact(SAMPLE_RATE / 30) {
        window.drain(..batch.len());
        window.extend(batch.iter().copied());
        analysis.analyze(&window, &meter.bands);
        frame(meter.levels(), meter.visual_levels(), meter.beat_levels());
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
    #[test]
    fn idle_worker_wakes_only_on_enable_and_disconnects_on_drop() {
        let mut meter = super::Meter::benchmark();
        let (wake, requests) = std::sync::mpsc::sync_channel(1);
        meter.wake = wake;
        meter.set_enabled(false);
        assert!(requests.try_recv().is_err());
        meter.set_enabled(true);
        assert!(requests.try_recv().is_ok());
        meter.set_enabled(true);
        assert!(requests.try_recv().is_err());
        meter.set_enabled(false);
        meter.set_enabled(true);
        assert!(requests.try_recv().is_ok());
        drop(meter);
        assert_eq!(requests.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected));
    }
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
    fn stereo_spectrum_preserves_inverted_channels_and_single_channel_audio() {
        let mut analysis = FftAnalysis::new();
        let levels = Spectrum::default();
        let tone = |sign: f32| (0..FFT_SIZE).map(move |index| {
            let sample = 0.5 * (std::f32::consts::TAU * 1100.0 * index as f32 / SAMPLE_RATE as f32).sin();
            Complex::new(sample, sign * sample)
        });
        let measure = |analysis: &mut FftAnalysis, right| {
            analysis.analyze_stereo(tone(right), &levels);
            f32::from_bits(levels.visual[8].load(Ordering::Relaxed))
        };
        let stereo = measure(&mut analysis, 1.0);
        let inverted = measure(&mut analysis, -1.0);
        let one_channel = measure(&mut analysis, 0.0);
        assert!(stereo > 0.7 && (stereo - inverted).abs() < 0.001);
        assert!(one_channel > 0.65 && one_channel < stereo);
    }

    #[test]
    fn eclipse_detector_rejects_loud_neighbouring_tones() {
        let mut fft = StereoFft::new(ECLIPSE_FFT_SIZE);
        let sample = |f: f32, index: usize| (std::f32::consts::TAU * f * index as f32 / SAMPLE_RATE as f32).sin();
        for frequency in [65.0, 75.0, 80.0, 100.0, 120.0, 125.0, 150.0] {
            fft.process((0..ECLIPSE_FFT_SIZE).map(|i| {
                let wave = 0.75 * sample(frequency, i);
                Complex::new(wave, -wave)
            }));
            let level = fft.eclipse_level();
            assert_eq!(level > 0.45, (80.0..=120.0).contains(&frequency), "{frequency} Hz: {level}");
        }
        fft.process((0..ECLIPSE_FFT_SIZE).map(|i| {
            let wave = 0.72 * sample(65.0, i) + 0.14 * sample(100.0, i);
            Complex::new(wave, -wave)
        }));
        assert!(fft.eclipse_level() > 0.45);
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
                let mut bands = [0.0; 3];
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
        assert_eq!(pulse.step([0.0; 3], frame), (0.0, None));
        let mut hit = [0.0; 3];
        hit[0] = 0.8;
        assert!(pulse.step(hit, frame).1.is_some_and(|onset| onset > 0.8));
        for _ in 0..150 {
            assert!(pulse.step(hit, frame).1.is_none());
        }
        assert!(pulse.step(hit, frame).0 < 0.01);
        for _ in 0..90 {
            pulse.step([0.0; 3], frame);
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
                            f32::from_bits(levels.beat[j].load(Ordering::Relaxed))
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
