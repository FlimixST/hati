use std::f32::consts::{PI, TAU};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, bounded};
use pipewire as pw;
use pipewire::spa;
use pw::channel as pw_channel;
use pw::context::ContextRc;
use pw::main_loop::MainLoopRc;
use pw::properties::properties;
use pw::stream::{StreamBox, StreamFlags, StreamState};
use spa::param::ParamType;
use spa::param::audio::{AudioFormat, AudioInfoRaw};
use spa::param::format::{MediaSubtype, MediaType};
use spa::param::format_utils;
use spa::pod::serialize::PodSerializer;
use spa::pod::{Object, Pod, Value as SpaValue};
use spa::utils::{Direction, SpaTypes};

const FFT_SIZE: usize = 1024;
const CHANNELS_MAX: u32 = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const CONNECT_BACKOFF: Duration = Duration::from_secs(5);
const BEAT_COOLDOWN: Duration = Duration::from_millis(120);
const AGC_TARGET_RMS: f32 = 0.10;
const AGC_MIN_RMS: f32 = 5e-5;
const AGC_MAX_GAIN: f32 = 120.0;

static PW_INIT: Once = Once::new();

pub(crate) fn init_pipewire() {
    PW_INIT.call_once(|| {
        pw::init();
    });
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MonitorSource {
    DefaultSink,
    DefaultMic,
    Target { object: String, capture_sink: bool },
}

#[derive(Clone, Debug)]
pub struct MonitorConfig {
    pub bands: usize,
    pub smoothing: f32,
    pub waveform_len: usize,
    pub source: MonitorSource,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            bands: 32,
            smoothing: 0.72,
            waveform_len: 64,
            source: MonitorSource::DefaultSink,
        }
    }
}

#[derive(Clone, Debug)]
pub struct MonitorFrame {
    pub active: bool,
    pub bands: Vec<f32>,
    pub waveform: Vec<f32>,
    pub bass: f32,
    pub mid: f32,
    pub treble: f32,
    pub rms: f32,
    pub peak: f32,
    pub beat: bool,
}

impl MonitorFrame {
    pub fn empty(bands: usize, waveform_len: usize) -> Self {
        Self {
            active: false,
            bands: vec![0.0; bands],
            waveform: vec![0.0; waveform_len],
            bass: 0.0,
            mid: 0.0,
            treble: 0.0,
            rms: 0.0,
            peak: 0.0,
            beat: false,
        }
    }
}

/// Captures a PipeWire PCM stream on a background thread and computes smoothed FFT spectrum data.
pub struct AudioMonitor {
    quit_tx: Option<pw_channel::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    shared: Arc<Mutex<MonitorFrame>>,
    bands: usize,
    waveform_len: usize,
    last_connect_attempt: Option<Instant>,
}

impl AudioMonitor {
    pub fn new() -> Self {
        let cfg = MonitorConfig::default();
        Self {
            quit_tx: None,
            thread: None,
            shared: Arc::new(Mutex::new(MonitorFrame::empty(cfg.bands, cfg.waveform_len))),
            bands: cfg.bands,
            waveform_len: cfg.waveform_len,
            last_connect_attempt: None,
        }
    }

    pub fn start(&mut self, mut cfg: MonitorConfig) -> Result<(), String> {
        self.stop();
        if self
            .last_connect_attempt
            .is_some_and(|t| t.elapsed() < CONNECT_BACKOFF)
        {
            return Err("PipeWire monitor connect backoff".to_string());
        }
        self.last_connect_attempt = Some(Instant::now());

        cfg.bands = cfg.bands.clamp(4, 128);
        cfg.smoothing = cfg.smoothing.clamp(0.0, 0.98);
        cfg.waveform_len = cfg.waveform_len.clamp(16, 256);
        let shared = Arc::new(Mutex::new(MonitorFrame::empty(cfg.bands, cfg.waveform_len)));
        let worker_frame = Arc::clone(&shared);
        let (bands, waveform_len) = (cfg.bands, cfg.waveform_len);

        let (quit_tx, quit_rx) = pw_channel::channel::<()>();
        let (ready_tx, ready_rx) = bounded(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_c = Arc::clone(&cancelled);

        let handle = thread::Builder::new()
            .name("hati-pw-mon".to_string())
            .spawn(move || {
                run_monitor_thread(cfg, quit_rx, worker_frame, ready_tx, cancelled_c);
            })
            .map_err(|e| e.to_string())?;

        match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Ok(())) => {
                self.last_connect_attempt = None;
                self.bands = bands;
                self.waveform_len = waveform_len;
                self.shared = shared;
                self.quit_tx = Some(quit_tx);
                self.thread = Some(handle);
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(RecvTimeoutError::Timeout) => {
                // Signal cancellation so the worker exits without entering the main loop.
                cancelled.store(true, Ordering::Release);
                let _ = quit_tx.send(());
                Err("PipeWire monitor connect timeout".to_string())
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                Err("PipeWire monitor exited during startup".to_string())
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.quit_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut guard) = self.shared.lock() {
            *guard = MonitorFrame::empty(self.bands, self.waveform_len);
        }
    }

    pub fn read(&self) -> MonitorFrame {
        self.shared
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| MonitorFrame::empty(self.bands, self.waveform_len))
    }
}

impl Default for AudioMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Analyzer {
    cfg: MonitorConfig,
    sample_rate: u32,
    channels: u32,
    ring: [f32; FFT_SIZE],
    ring_pos: usize,
    window: [f32; FFT_SIZE],
    re: [f32; FFT_SIZE],
    im: [f32; FFT_SIZE],
    smoothed: Vec<f32>,
    agc_rms: f32,
    bass_avg: f32,
    last_beat: Option<Instant>,
    shared: Arc<Mutex<MonitorFrame>>,
}

impl Analyzer {
    fn new(cfg: MonitorConfig, shared: Arc<Mutex<MonitorFrame>>) -> Self {
        let mut window = [0.0f32; FFT_SIZE];
        for (i, slot) in window.iter_mut().enumerate() {
            *slot = 0.5 * (1.0 - (TAU * (i as f32) / ((FFT_SIZE - 1) as f32)).cos());
        }
        let bands = cfg.bands;
        Self {
            cfg,
            sample_rate: 48_000,
            channels: 2,
            ring: [0.0; FFT_SIZE],
            ring_pos: 0,
            window,
            re: [0.0; FFT_SIZE],
            im: [0.0; FFT_SIZE],
            smoothed: vec![0.0; bands],
            agc_rms: AGC_TARGET_RMS,
            bass_avg: 0.05,
            last_beat: None,
            shared,
        }
    }

    fn reset(&mut self) {
        self.ring.fill(0.0);
        self.ring_pos = 0;
        self.smoothed.fill(0.0);
        self.agc_rms = AGC_TARGET_RMS;
        self.bass_avg = 0.05;
        self.last_beat = None;
        if let Ok(mut out) = self.shared.lock() {
            *out = MonitorFrame::empty(self.cfg.bands, self.cfg.waveform_len);
        }
    }

    fn push_interleaved(&mut self, bytes: &[u8]) -> Option<(f32, f32)> {
        let ch = self.channels.max(1) as usize;
        let frame_bytes = ch * 4;
        let mut sum_sq = 0.0f32;
        let mut peak = 0.0f32;
        let mut frames = 0usize;

        for frame in bytes.chunks_exact(frame_bytes) {
            let mut mono = 0.0f32;
            for c in 0..ch {
                let off = c * 4;
                let s = f32::from_le_bytes([
                    frame[off],
                    frame[off + 1],
                    frame[off + 2],
                    frame[off + 3],
                ]);
                if s.is_finite() {
                    mono += s;
                }
            }
            mono /= ch as f32;
            self.ring[self.ring_pos] = mono;
            self.ring_pos = (self.ring_pos + 1) & (FFT_SIZE - 1);
            sum_sq += mono * mono;
            peak = peak.max(mono.abs());
            frames += 1;
        }

        if frames == 0 {
            return None;
        }
        let rms = (sum_sq / (frames as f32)).sqrt().clamp(0.0, 1.0);
        Some((rms, peak.clamp(0.0, 1.0)))
    }

    fn compute_spectrum(&mut self, rms: f32, peak: f32) {
        // Track RMS envelope above silence so low playback volume still drives the spectrum.
        if rms > AGC_MIN_RMS {
            // Slow release tracks overall playback volume without compressing beats.
            let alpha = if rms > self.agc_rms { 0.08 } else { 0.008 };
            self.agc_rms = self.agc_rms * (1.0 - alpha) + rms * alpha;
        }
        let gain = if rms > AGC_MIN_RMS {
            (AGC_TARGET_RMS / self.agc_rms.max(AGC_MIN_RMS)).clamp(1.0, AGC_MAX_GAIN)
        } else {
            1.0
        };

        for i in 0..FFT_SIZE {
            let idx = (self.ring_pos + i) & (FFT_SIZE - 1);
            self.re[i] = self.ring[idx] * self.window[i];
            self.im[i] = 0.0;
        }
        fft_in_place(&mut self.re, &mut self.im);

        let sr = self.sample_rate.max(8_000) as f32;
        let half = FFT_SIZE / 2;
        let bin_hz = sr / (FFT_SIZE as f32);
        let min_hz = 30.0f32;
        let max_hz = (sr * 0.45).min(16_000.0);
        let log_min = min_hz.ln();
        let log_span = (max_hz / min_hz).ln().max(0.1);
        let inv_n = 2.0 / (FFT_SIZE as f32);

        let bands_n = self.cfg.bands;
        let smooth = self.cfg.smoothing;

        for b in 0..bands_n {
            let f0 = (log_min + log_span * (b as f32) / (bands_n as f32)).exp();
            let f1 = (log_min + log_span * ((b + 1) as f32) / (bands_n as f32)).exp();
            let i0 = ((f0 / bin_hz).floor() as usize).clamp(1, half - 1);
            let i1 = ((f1 / bin_hz).ceil() as usize).clamp(i0 + 1, half);

            let mut acc = 0.0f32;
            for k in i0..i1 {
                let mag = (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt() * inv_n;
                acc = acc.max(mag);
            }
            // Compensate natural ~3 dB/oct music rolloff so highs match bass perceptually.
            let tilt_db = 18.0 * (b as f32) / ((bands_n.saturating_sub(1)).max(1) as f32);
            let db = 20.0 * (acc * gain + 1e-6).log10();
            let norm = ((db + 50.0 + tilt_db) / 54.0).clamp(0.0, 1.0);
            let prev = self.smoothed[b];
            self.smoothed[b] = if norm > prev {
                prev * (smooth * 0.35) + norm * (1.0 - smooth * 0.35)
            } else {
                prev * smooth + norm * (1.0 - smooth)
            };
        }

        let bass = band_range_avg(&self.smoothed, 0.0, 0.22);
        let mid = band_range_avg(&self.smoothed, 0.22, 0.65);
        let treble = band_range_avg(&self.smoothed, 0.65, 1.0);

        self.bass_avg = self.bass_avg * 0.96 + bass * 0.04;
        // The UI may be reading a snapshot. Skip publication instead of waiting.
        let Ok(mut out) = self.shared.try_lock() else {
            return;
        };
        let now = Instant::now();
        let cooldown_elapsed = self
            .last_beat
            .is_none_or(|prev| now.duration_since(prev) >= BEAT_COOLDOWN);
        out.beat = bass > 0.28 && bass > self.bass_avg * 1.32 && cooldown_elapsed;
        if out.beat {
            self.last_beat = Some(now);
        }

        let step = FFT_SIZE / self.cfg.waveform_len;
        for (i, sample) in out.waveform.iter_mut().enumerate() {
            let idx = (self.ring_pos + i * step) & (FFT_SIZE - 1);
            *sample = (self.ring[idx] * gain).clamp(-1.0, 1.0);
        }
        out.active = true;
        out.bands.copy_from_slice(&self.smoothed);
        out.bass = bass;
        out.mid = mid;
        out.treble = treble;
        out.rms = rms;
        out.peak = peak;
    }
}

fn band_range_avg(bands: &[f32], start_frac: f32, end_frac: f32) -> f32 {
    if bands.is_empty() {
        return 0.0;
    }
    let n = bands.len();
    let lo = ((start_frac * (n as f32)).floor() as usize).min(n - 1);
    let hi = ((end_frac * (n as f32)).ceil() as usize).clamp(lo + 1, n);
    let sum: f32 = bands[lo..hi].iter().sum();
    (sum / ((hi - lo) as f32)).clamp(0.0, 1.0)
}

fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let ang = -2.0 * PI / (len as f32);
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let half = len / 2;
        for start in (0..n).step_by(len) {
            let mut w_re = 1.0f32;
            let mut w_im = 0.0f32;
            for k in 0..half {
                let u_re = re[start + k];
                let u_im = im[start + k];
                let vr = re[start + k + half];
                let vi = im[start + k + half];
                let v_re = vr * w_re - vi * w_im;
                let v_im = vr * w_im + vi * w_re;
                re[start + k] = u_re + v_re;
                im[start + k] = u_im + v_im;
                re[start + k + half] = u_re - v_re;
                im[start + k + half] = u_im - v_im;

                let next_re = w_re * wlen_re - w_im * wlen_im;
                w_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
            }
        }
        len <<= 1;
    }
}

fn run_monitor_thread(
    cfg: MonitorConfig,
    quit_rx: pw_channel::Receiver<()>,
    shared: Arc<Mutex<MonitorFrame>>,
    ready_tx: crossbeam_channel::Sender<Result<(), String>>,
    cancelled: Arc<AtomicBool>,
) {
    init_pipewire();

    let mainloop = match MainLoopRc::new(None) {
        Ok(m) => m,
        Err(err) => {
            let _ = ready_tx.send(Err(err.to_string()));
            return;
        }
    };
    let context = match ContextRc::new(&mainloop, None) {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(err.to_string()));
            return;
        }
    };
    let core = match context.connect_rc(None) {
        Ok(c) => c,
        Err(err) => {
            let _ = ready_tx.send(Err(err.to_string()));
            return;
        }
    };
    if cancelled.load(Ordering::Acquire) {
        return;
    }

    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Music",
        *pw::keys::NODE_NAME => "hati-audio-monitor",
    };
    match &cfg.source {
        MonitorSource::DefaultSink => {
            props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
        }
        MonitorSource::DefaultMic => {}
        MonitorSource::Target {
            object,
            capture_sink,
        } => {
            if *capture_sink {
                props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
            }
            props.insert("target.object", object.as_str());
        }
    }

    let stream = match StreamBox::new(&core, "hati-audio-monitor", props) {
        Ok(s) => s,
        Err(err) => {
            let _ = ready_tx.send(Err(err.to_string()));
            return;
        }
    };

    let analyzer = Analyzer::new(cfg, shared);
    let _listener = match stream
        .add_local_listener_with_user_data(analyzer)
        .state_changed(|_, st, old, new| {
            if old == StreamState::Streaming && new != StreamState::Streaming {
                st.reset();
            }
        })
        .param_changed(|_, st, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = format_utils::parse_format(param) else {
                return;
            };
            if media_type != MediaType::Audio || media_subtype != MediaSubtype::Raw {
                return;
            }
            let mut info = AudioInfoRaw::new();
            if info.parse(param).is_ok() {
                if info.rate() > 0 {
                    st.sample_rate = info.rate();
                }
                if info.channels() > 0 {
                    st.channels = info.channels().min(CHANNELS_MAX);
                }
            }
        })
        .process(|stream, st| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let size = data.chunk().size() as usize;
            let offset = data.chunk().offset() as usize;
            let levels = data
                .data()
                .and_then(|bytes| bytes.get(offset..)?.get(..size))
                .and_then(|bytes| st.push_interleaved(bytes));
            // Return the PipeWire buffer before doing the FFT.
            drop(buffer);
            if let Some((rms, peak)) = levels {
                st.compute_spectrum(rms, peak);
            }
        })
        .register()
    {
        Ok(l) => l,
        Err(err) => {
            let _ = ready_tx.send(Err(err.to_string()));
            return;
        }
    };

    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::F32LE);
    let obj = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    };
    let Ok((cursor, _)) = PodSerializer::serialize(Cursor::new(Vec::new()), &SpaValue::Object(obj))
    else {
        let _ = ready_tx.send(Err("failed to serialize audio format pod".to_string()));
        return;
    };
    let bytes = cursor.into_inner();
    let Some(pod) = Pod::from_bytes(&bytes) else {
        let _ = ready_tx.send(Err("invalid audio format pod".to_string()));
        return;
    };
    let mut params = [pod];

    if let Err(err) = stream.connect(
        Direction::Input,
        None,
        // Keep analysis on this dedicated main loop, outside the realtime graph.
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut params,
    ) {
        let _ = ready_tx.send(Err(err.to_string()));
        return;
    }

    let ml_quit = mainloop.clone();
    let _quit_attach = quit_rx.attach(mainloop.loop_(), move |_| {
        ml_quit.quit();
    });

    if cancelled.load(Ordering::Acquire) {
        return;
    }
    let _ = ready_tx.send(Ok(()));
    mainloop.run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_reader_skips_a_snapshot_and_pause_clears_history() {
        let monitor = AudioMonitor::new();
        let mut an = Analyzer::new(MonitorConfig::default(), Arc::clone(&monitor.shared));
        let reader = monitor.shared.lock().unwrap();
        let bytes = 0.5f32.to_le_bytes().repeat(FFT_SIZE * 2);
        let (rms, peak) = an.push_interleaved(&bytes).unwrap();
        an.compute_spectrum(rms, peak);
        assert!(!reader.active);
        drop(reader);
        an.compute_spectrum(rms, peak);
        assert!(monitor.read().active);
        an.reset();
        assert!(!monitor.read().active);
        assert!(an.ring.iter().all(|&s| s == 0.0));
        assert!(an.smoothed.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn fft_detects_440hz_sine_in_mid_bands() {
        let cfg = MonitorConfig {
            bands: 16,
            smoothing: 0.0,
            waveform_len: 32,
            source: MonitorSource::DefaultSink,
        };
        let shared = Arc::new(Mutex::new(MonitorFrame::empty(16, 32)));
        let mut an = Analyzer::new(cfg, Arc::clone(&shared));
        an.sample_rate = 48_000;
        an.channels = 1;

        let mut bytes = Vec::with_capacity(FFT_SIZE * 4);
        for i in 0..FFT_SIZE {
            let s = (TAU * 440.0 * (i as f32) / 48_000.0).sin() * 0.8;
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let (rms, peak) = an.push_interleaved(&bytes).unwrap();
        an.compute_spectrum(rms, peak);

        let frame = shared.lock().unwrap();
        assert!(frame.active);
        assert!(frame.rms > 0.5);
        assert!(frame.mid > frame.treble);
        let peak_band = frame
            .bands
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap();
        assert!((5..=8).contains(&peak_band), "peak_band={peak_band}");
    }

    #[test]
    fn agc_lifts_quiet_signal_and_keeps_silence_zero() {
        let cfg = MonitorConfig {
            bands: 16,
            smoothing: 0.0,
            waveform_len: 32,
            source: MonitorSource::DefaultSink,
        };
        let shared = Arc::new(Mutex::new(MonitorFrame::empty(16, 32)));
        let mut an = Analyzer::new(cfg, Arc::clone(&shared));
        an.sample_rate = 48_000;
        an.channels = 1;

        let mut quiet = Vec::with_capacity(FFT_SIZE * 4);
        for i in 0..FFT_SIZE {
            let s = (TAU * 120.0 * (i as f32) / 48_000.0).sin() * 0.001;
            quiet.extend_from_slice(&s.to_le_bytes());
        }
        for _ in 0..600 {
            let (rms, peak) = an.push_interleaved(&quiet).unwrap();
            an.compute_spectrum(rms, peak);
        }
        {
            let frame = shared.lock().unwrap();
            let peak_band = frame.bands.iter().copied().fold(0.0f32, f32::max);
            assert!(
                peak_band > 0.35,
                "expected AGC-boosted peak band, got {peak_band}"
            );
            assert!(
                frame.bass > 0.1,
                "expected AGC-boosted bass, got {}",
                frame.bass
            );
            let wf_peak = frame.waveform.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            assert!(
                wf_peak > 0.05,
                "expected AGC-boosted waveform, got {wf_peak}"
            );
        }

        let silence = vec![0u8; FFT_SIZE * 4];
        let (rms, peak) = an.push_interleaved(&silence).unwrap();
        an.compute_spectrum(rms, peak);
        let frame = shared.lock().unwrap();
        assert_eq!(frame.bass, 0.0);
        assert!(frame.bands.iter().all(|&b| b == 0.0));
    }
}
