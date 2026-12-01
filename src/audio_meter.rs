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
const FFT_SIZE: usize = 2048;
const SAMPLE_RATE: usize = 48_000;
const EDGES: [f32; 10] = [
    30.0, 80.0, 160.0, 320.0, 640.0, 1250.0, 2500.0, 5000.0, 10000.0, 20000.0,
];

#[derive(Default)]
pub struct BassPulse {
    average: f32,
    last: f32,
    cooldown: f32,
    level: f32,
}

impl BassPulse {
    pub fn step(&mut self, spectrum: [f32; BANDS], dt: f32) -> (f32, Option<f32>) {
        let bass = spectrum[0] * 0.72 + spectrum[1] * 0.28;
        self.level *= (-12.0 * dt).exp();
        self.cooldown = (self.cooldown - dt).max(0.0);
        let mut onset = None;
        if self.cooldown == 0.0 && bass - self.last > 0.027
            && bass > self.average + 0.09 && bass > 0.14
        {
            self.level = ((bass - self.average) * 2.8).clamp(0.32, 1.0);
            self.cooldown = 0.155;
            onset = Some(self.level);
        }
        self.average += (bass - self.average) * (1.0 - (-2.5 * dt).exp());
        self.last = bass;
        (self.level, onset)
    }
}

pub struct Meter {
    enabled: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    bands: Arc<[AtomicU32; BANDS]>,
}
impl Meter {
    #[cfg(test)]
    pub(crate) fn benchmark() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
            alive: Arc::new(AtomicBool::new(true)),
            bands: Arc::new(std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits()))),
        }
    }

    #[cfg(test)]
    pub(crate) fn benchmark_levels(&self, levels: [f32; BANDS]) {
        for (band, level) in self.bands.iter().zip(levels) {
            band.store(level.to_bits(), Ordering::Relaxed);
        }
    }

    pub fn start() -> Self {
        let enabled = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let bands = Arc::new(std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits())));
        let (active, running, levels) = (enabled.clone(), alive.clone(), bands.clone());
        thread::spawn(move || {
            let Ok(_com) = wmi::COMLibrary::without_security() else {
                return;
            };
            while running.load(Ordering::Relaxed) {
                if !active.load(Ordering::Relaxed) {
                    clear(&levels);
                    thread::sleep(Duration::from_millis(100));
                    continue;
                }
                let _ = capture(&active, &running, &levels);
                clear(&levels);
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
        std::array::from_fn(|i| f32::from_bits(self.bands[i].load(Ordering::Relaxed)))
    }
}
impl Drop for Meter {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}
fn clear(levels: &[AtomicU32; BANDS]) {
    for level in levels {
        level.store(0.0f32.to_bits(), Ordering::Relaxed);
    }
}
fn capture(
    active: &AtomicBool,
    running: &AtomicBool,
    levels: &[AtomicU32; BANDS],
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
    let mut fft = FftPlanner::<f32>::new();
    let transform = fft.plan_fft_forward(FFT_SIZE);
    let mut data = vec![Complex::new(0.0, 0.0); FFT_SIZE];
    while active.load(Ordering::Relaxed) && running.load(Ordering::Relaxed) {
        capture.read_from_device_to_deque(&mut queue)?;
        while queue.len() >= 8 {
            let mut frame = [0u8; 8];
            for byte in &mut frame {
                *byte = queue.pop_front().unwrap();
            }
            let l = f32::from_le_bytes(frame[0..4].try_into().unwrap());
            let r = f32::from_le_bytes(frame[4..8].try_into().unwrap());
            let sample = (l + r) * 0.5;
            samples.push_back(if sample.is_finite() { sample } else { 0.0 });
            if samples.len() > FFT_SIZE {
                samples.pop_front();
            }
        }
        if samples.len() == FFT_SIZE {
            analyze(&samples, transform.as_ref(), &mut data, levels);
        }
        // Stop displaying the previous spectrum when the output falls silent.
        if event.wait_for_event(100).is_err() {
            clear(levels);
            samples.clear();
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

fn analyze(
    samples: &VecDeque<f32>, transform: &dyn rustfft::Fft<f32>,
    data: &mut [Complex<f32>], levels: &[AtomicU32; BANDS],
) {
    for (i, sample) in samples.iter().enumerate() {
        let window = 0.5
            - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (FFT_SIZE - 1) as f32).cos();
        data[i] = Complex::new(*sample * window, 0.0);
    }
    transform.process(data);
    for band in 0..BANDS {
        let low =
            ((EDGES[band] * FFT_SIZE as f32 / SAMPLE_RATE as f32).floor() as usize).max(1);
        let high = ((EDGES[band + 1] * FFT_SIZE as f32 / SAMPLE_RATE as f32).ceil()
            as usize)
            .min(FFT_SIZE / 2);
        let energy = data[low..high.max(low + 1)]
            .iter()
            .map(|z| z.norm_sqr())
            .sum::<f32>()
            .sqrt()
            / (FFT_SIZE as f32 * 0.25);
        let value = (energy * 4.0).clamp(0.0, 1.0).sqrt();
        levels[band].store(value.to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(crate) fn benchmark_fft(mut measure: impl FnMut(&mut dyn FnMut())) {
    let samples = (0..FFT_SIZE).map(|i| (i as f32 * 0.045).sin()).collect();
    let transform = FftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
    let mut data = vec![Complex::new(0.0, 0.0); FFT_SIZE];
    let levels = std::array::from_fn(|_| AtomicU32::new(0));
    measure(&mut || analyze(&samples, transform.as_ref(), &mut data, &levels));
}


#[cfg(test)]
mod tests {
    use super::*;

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
}
