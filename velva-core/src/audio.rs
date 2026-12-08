use std::io::Cursor;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::Client;
use rodio::{source::SeekError, OutputStream, OutputStreamHandle, Sink, Source};
use serde::{Deserialize, Serialize};
use symphonia::core::{
    audio::{SampleBuffer, SignalSpec},
    codecs::{Decoder as SymphoniaCodecDecoder, DecoderOptions, CODEC_TYPE_NULL},
    errors::Error as SymphoniaError,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
    io::{MediaSource, MediaSourceStream},
    meta::MetadataOptions,
    probe::Hint,
    units::Time,
};
use symphonia::default::get_probe;
use thiserror::Error;

use crate::catalog::{VelvaResolvedStream, VelvaStreamSource};
use crate::models::{VelvaPlaybackStatus, VelvaTrack};

pub const SUPPORTED_PLAYBACK_SPEEDS: [f32; 5] = [0.75, 1.0, 1.25, 1.75, 2.0];
pub const VELVA_EQ_BAND_FREQS: [f32; 5] = [60.0, 230.0, 910.0, 3600.0, 14000.0];
pub const VELVA_EQ_BAND_LABELS: [&str; 5] = ["60Hz", "230Hz", "910Hz", "3.6kHz", "14kHz"];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum VelvaMixCurve {
    #[default]
    EqualPower,
    DjCut,
    ClubLowPass,
    Manual,
}

impl VelvaMixCurve {
    pub const ALL: [VelvaMixCurve; 4] = [
        VelvaMixCurve::EqualPower,
        VelvaMixCurve::DjCut,
        VelvaMixCurve::ClubLowPass,
        VelvaMixCurve::Manual,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::EqualPower => "Suave (Equal-Power)",
            Self::DjCut => "Corte Rápido (DJ Cut)",
            Self::ClubLowPass => "Club Mix (Filtro Pasa-Bajos)",
            Self::Manual => "Manual",
        }
    }

    /// Devuelve `(gain_out, gain_in, out_lpf_cutoff_hz, in_hpf_factor)` para `t` en `[0.0..1.0]`.
    pub fn evaluate(self, t: f32) -> (f32, f32, f32, f32) {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::EqualPower | Self::Manual => {
                let angle = t * std::f32::consts::FRAC_PI_2;
                (angle.cos().powi(2), angle.sin(), 20_000.0, 1.0)
            }
            Self::DjCut => {
                // La nueva entra rápido al 90% y la saliente cae abruptamente en el último 30%
                let gain_in = (t * 2.2).clamp(0.0, 1.0).sqrt();
                let gain_out = if t < 0.68 {
                    1.0 - t * 0.18
                } else {
                    ((1.0 - t) / 0.32).clamp(0.0, 1.0).powi(2)
                };
                (gain_out, gain_in, 20_000.0, 1.0)
            }
            Self::ClubLowPass => {
                // Barre las frecuencias altas de la pista saliente (20kHz -> 240Hz) mientras entra el bajo de la nueva
                let angle = t * std::f32::consts::FRAC_PI_2;
                let gain_out = angle.cos();
                let gain_in = angle.sin();
                let cutoff_hz = 20_000.0 * (240.0_f32 / 20_000.0).powf(t.powf(0.85));
                (gain_out, gain_in, cutoff_hz.clamp(220.0, 20_000.0), t)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum VelvaEqPreset {
    #[default]
    Flat,
    BassBoost,
    Vocal,
    Electronic,
    Acoustic,
    Custom,
}

impl VelvaEqPreset {
    pub const ALL: [VelvaEqPreset; 6] = [
        VelvaEqPreset::Flat,
        VelvaEqPreset::BassBoost,
        VelvaEqPreset::Vocal,
        VelvaEqPreset::Electronic,
        VelvaEqPreset::Acoustic,
        VelvaEqPreset::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VelvaEqPreset::Flat => "Flat",
            VelvaEqPreset::BassBoost => "Bass Boost",
            VelvaEqPreset::Vocal => "Vocal",
            VelvaEqPreset::Electronic => "Electronic",
            VelvaEqPreset::Acoustic => "Acoustic",
            VelvaEqPreset::Custom => "Custom",
        }
    }

    pub fn gains_db(self) -> [f32; 5] {
        match self {
            VelvaEqPreset::Flat => [0.0, 0.0, 0.0, 0.0, 0.0],
            VelvaEqPreset::BassBoost => [5.5, 3.5, 0.0, -0.5, 0.5],
            VelvaEqPreset::Vocal => [-2.0, 0.5, 4.0, 3.5, 1.0],
            VelvaEqPreset::Electronic => [4.5, 2.0, -1.0, 2.5, 4.0],
            VelvaEqPreset::Acoustic => [2.0, 1.0, 1.5, 2.5, 2.0],
            VelvaEqPreset::Custom => [0.0, 0.0, 0.0, 0.0, 0.0],
        }
    }
}

const STREAM_CHUNK_BYTES: usize = 512 * 1024;
const MAX_AUDIO_STREAM_BYTES: usize = 128 * 1024 * 1024;
const MAX_DECODE_RETRIES: usize = 4;

pub fn snap_playback_speed(speed: f32) -> f32 {
    if !speed.is_finite() {
        return 1.0;
    }
    let mut best = SUPPORTED_PLAYBACK_SPEEDS[1];
    let mut min_diff = (speed - best).abs();
    for &candidate in &SUPPORTED_PLAYBACK_SPEEDS {
        let diff = (speed - candidate).abs();
        if diff < min_diff {
            min_diff = diff;
            best = candidate;
        }
    }
    best
}

#[derive(Debug, Error)]
pub enum VelvaAudioError {
    #[error("Audio output device unavailable: {0}")]
    OutputInit(String),
    #[error("Failed to fetch audio stream: {0}")]
    Fetch(String),
    #[error("Failed to decode audio stream: {0}")]
    Decode(String),
    #[error("Seek failed: {0}")]
    Seek(String),
}

struct VelvaSymphoniaSource {
    decoder: Box<dyn SymphoniaCodecDecoder>,
    format: Box<dyn FormatReader>,
    track_id: u32,
    spec: SignalSpec,
    buffer: SampleBuffer<i16>,
    current_frame_offset: usize,
    prebuf: Vec<i16>,
    prebuf_offset: usize,
    total_duration: Option<Duration>,
}

impl VelvaSymphoniaSource {
    fn from_bytes(bytes: Vec<u8>, mime_hint: Option<&str>) -> Result<Self, VelvaAudioError> {
        let cursor = Cursor::new(bytes);
        let mss =
            MediaSourceStream::new(Box::new(cursor) as Box<dyn MediaSource>, Default::default());

        let mut hint = Hint::new();
        if let Some(mime) = mime_hint {
            let lower = mime.to_lowercase();
            if lower.contains("mp4") || lower.contains("m4a") {
                hint.with_extension("m4a");
            } else if lower.contains("mpeg") || lower.contains("mp3") {
                hint.with_extension("mp3");
            } else if lower.contains("flac") {
                hint.with_extension("flac");
            } else if lower.contains("wav") {
                hint.with_extension("wav");
            } else if lower.contains("aac") {
                hint.with_extension("aac");
            }
            hint.mime_type(mime);
        }

        let probed = get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| VelvaAudioError::Decode(format!("Probe failed: {e}")))?;

        let mut format = probed.format;
        let track = format
            .default_track()
            .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .or_else(|| {
                format
                    .tracks()
                    .iter()
                    .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            })
            .ok_or_else(|| VelvaAudioError::Decode("No supported audio track".to_string()))?;

        let track_id = track.id;
        let codec_params = track.codec_params.clone();
        let total_duration = codec_params
            .n_frames
            .zip(codec_params.time_base)
            .and_then(|(frames, tb)| {
                if tb.denom == 0 || tb.numer == 0 {
                    return None;
                }
                let t = tb.calc_time(frames);
                let frac = if t.frac.is_finite() {
                    t.frac.clamp(0.0, 0.999_999_999)
                } else {
                    0.0
                };
                Duration::from_secs(t.seconds).checked_add(Duration::from_secs_f64(frac))
            });

        let mut decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| VelvaAudioError::Decode(format!("Codec init failed: {e}")))?;

        let (spec, buffer) = Self::decode_first_valid_packet(&mut format, &mut decoder, track_id)?;

        Ok(Self {
            decoder,
            format,
            track_id,
            spec,
            buffer,
            current_frame_offset: 0,
            prebuf: Vec::new(),
            prebuf_offset: 0,
            total_duration,
        })
    }

    fn prebuffer_for_normalization(&mut self) {
        if !self.prebuf.is_empty() {
            return;
        }
        let sr = self.sample_rate().clamp(8_000, 192_000) as usize;
        let ch = (self.channels() as usize).clamp(1, 8);
        let target_active = (sr * ch).clamp(8_192, 96_000);
        let max_total = (sr * ch * 6).clamp(16_384, 600_000);

        let mut active_count = 0usize;
        if self.current_frame_offset < self.buffer.len() {
            let remaining = &self.buffer.samples()[self.current_frame_offset..];
            active_count += remaining.iter().filter(|s| s.unsigned_abs() >= 132).count();
            self.prebuf.extend_from_slice(remaining);
            self.current_frame_offset = self.buffer.len();
        }

        while active_count < target_active && self.prebuf.len() < max_total {
            if !self.refill() {
                break;
            }
            let samples = self.buffer.samples();
            active_count += samples.iter().filter(|s| s.unsigned_abs() >= 132).count();
            self.prebuf.extend_from_slice(samples);
            self.current_frame_offset = self.buffer.len();
        }
    }

    fn normalization_samples(&self) -> &[i16] {
        if !self.prebuf.is_empty() {
            &self.prebuf
        } else {
            self.buffer.samples()
        }
    }

    fn decode_first_valid_packet(
        format: &mut Box<dyn FormatReader>,
        decoder: &mut Box<dyn SymphoniaCodecDecoder>,
        track_id: u32,
    ) -> Result<(SignalSpec, SampleBuffer<i16>), VelvaAudioError> {
        let mut retries = 0usize;
        loop {
            let packet = format
                .next_packet()
                .map_err(|e| VelvaAudioError::Decode(format!("No initial audio packet: {e}")))?;
            if packet.track_id() != track_id {
                continue;
            }
            match decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    let mut buf = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
                    buf.copy_interleaved_ref(decoded);
                    if !buf.samples().is_empty() {
                        return Ok((spec, buf));
                    }
                }
                Err(SymphoniaError::DecodeError(_)) if retries < MAX_DECODE_RETRIES => {
                    retries += 1;
                    continue;
                }
                Err(e) => {
                    return Err(VelvaAudioError::Decode(format!(
                        "Initial decode failed: {e}"
                    )));
                }
            }
        }
    }

    fn refill(&mut self) -> bool {
        let mut retries = 0usize;
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    self.spec = spec;
                    if self.buffer.capacity() < decoded.capacity() {
                        self.buffer = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
                    }
                    self.buffer.copy_interleaved_ref(decoded);
                    self.current_frame_offset = 0;
                    if !self.buffer.samples().is_empty() {
                        return true;
                    }
                }
                Err(SymphoniaError::DecodeError(_)) if retries < MAX_DECODE_RETRIES => {
                    retries += 1;
                    continue;
                }
                Err(_) => return false,
            }
        }
    }
}

impl Iterator for VelvaSymphoniaSource {
    type Item = i16;

    #[inline]
    fn next(&mut self) -> Option<i16> {
        if self.prebuf_offset < self.prebuf.len() {
            let sample = self.prebuf[self.prebuf_offset];
            self.prebuf_offset += 1;
            if self.prebuf_offset >= self.prebuf.len() {
                self.prebuf = Vec::new();
                self.prebuf_offset = 0;
            }
            return Some(sample);
        }
        if self.current_frame_offset >= self.buffer.len() && !self.refill() {
            return None;
        }
        let sample = *self.buffer.samples().get(self.current_frame_offset)?;
        self.current_frame_offset += 1;
        Some(sample)
    }
}

impl Source for VelvaSymphoniaSource {
    #[inline]
    fn current_frame_len(&self) -> Option<usize> {
        if self.prebuf_offset < self.prebuf.len() {
            Some(self.prebuf.len() - self.prebuf_offset)
        } else {
            Some(self.buffer.len().saturating_sub(self.current_frame_offset))
        }
    }

    #[inline]
    fn channels(&self) -> u16 {
        self.spec.channels.count().max(1) as u16
    }

    #[inline]
    fn sample_rate(&self) -> u32 {
        self.spec.rate.max(1)
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let secs = pos.as_secs();
        let frac = pos.subsec_nanos() as f64 / 1_000_000_000.0;
        let time = Time::new(secs, frac);
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|_| SeekError::NotSupported {
                underlying_source: "VelvaSymphoniaSource",
            })?;

        self.prebuf = Vec::new();
        self.prebuf_offset = 0;

        let mut samples_to_pass = seeked.required_ts.saturating_sub(seeked.actual_ts);
        let channels = self.channels() as usize;
        loop {
            let Ok(packet) = self.format.next_packet() else {
                return Err(SeekError::NotSupported {
                    underlying_source: "VelvaSymphoniaSource",
                });
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            if packet.dur() > samples_to_pass {
                if let Ok(decoded) = self.decoder.decode(&packet) {
                    let spec = *decoded.spec();
                    self.spec = spec;
                    if self.buffer.capacity() < decoded.capacity() {
                        self.buffer = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
                    }
                    self.buffer.copy_interleaved_ref(decoded);
                    self.current_frame_offset = (samples_to_pass as usize)
                        .saturating_mul(channels)
                        .min(self.buffer.len());
                    return Ok(());
                }
            } else {
                samples_to_pass -= packet.dur();
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
struct BiquadFilter {
    a1: f32,
    a2: f32,
    a3: f32,
    m1: f32,
    s1: f32,
    s2: f32,
    active: bool,
}

impl BiquadFilter {
    /// Updates Cytomic / Zavalishin TPT-ZDF State Variable Filter coefficients for a peaking EQ band.
    /// Does not reset `s1`/`s2` so real-time parameter updates remain click-free.
    fn set_peaking(&mut self, sample_rate: f32, freq_hz: f32, q: f32, gain_db: f32) {
        if !sample_rate.is_finite()
            || sample_rate <= 0.0
            || !freq_hz.is_finite()
            || !q.is_finite()
            || !gain_db.is_finite()
            || gain_db.abs() < 0.05
        {
            self.m1 = 0.0;
            self.active = false;
            return;
        }
        let f0 = freq_hz.max(20.0);
        let q = q.max(0.1);
        let a = 10.0_f32.powf(gain_db / 40.0);
        let g = (std::f32::consts::PI * (f0 / sample_rate).clamp(0.0001, 0.49)).tan();
        let k = 1.0 / (q * a);
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        let a3 = g * a2;
        let m1 = k * (a * a - 1.0);

        self.a1 = a1;
        self.a2 = a2;
        self.a3 = a3;
        self.m1 = m1;
        self.active = true;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let x = if x.is_finite() { x } else { 0.0 };
        if !self.active {
            return x;
        }
        let v3 = x - self.s2;
        let v1 = self.a1 * self.s1 + self.a2 * v3;
        let v2 = self.s2 + self.a2 * self.s1 + self.a3 * v3;
        let next_s1 = 2.0 * v1 - self.s1;
        let next_s2 = 2.0 * v2 - self.s2;
        let y = x + self.m1 * v1;
        if !y.is_finite() || !next_s1.is_finite() || !next_s2.is_finite() {
            self.reset();
            return 0.0;
        }
        self.s1 = if next_s1.abs() < 1.0e-20 { 0.0 } else { next_s1 };
        self.s2 = if next_s2.abs() < 1.0e-20 { 0.0 } else { next_s2 };
        y
    }

    fn reset(&mut self) {
        self.s1 = 0.0;
        self.s2 = 0.0;
    }
}

#[inline]
fn flush_denormal(v: f32) -> f32 {
    if v.abs() < 1.0e-20 {
        0.0
    } else {
        v
    }
}

#[derive(Clone, Copy, Default)]
struct OnePoleBandTracker {
    lp_bass_1: f32,
    lp_bass_2: f32,
    lp_mid_1: f32,
    lp_mid_2: f32,
    hp_mid_1: f32,
    hp_mid_2: f32,
    lp_high: f32,
    prev_b1: f32,
    prev_b2: f32,
    env_bass: f32,
    env_mid: f32,
    env_high: f32,
}

impl OnePoleBandTracker {
    #[inline]
    fn process(&mut self, x: f32) -> (f32, f32, f32) {
        let x = if x.is_finite() { x } else { 0.0 };

        // 2nd-order (12 dB/oct) Sub-Bass low-pass (~55-80 Hz) isolating kick from 150-300 Hz vocals
        self.lp_bass_1 = flush_denormal(self.lp_bass_1 + 0.009 * (x - self.lp_bass_1));
        self.lp_bass_2 = flush_denormal(self.lp_bass_2 + 0.009 * (self.lp_bass_1 - self.lp_bass_2));
        let b = self.lp_bass_2;

        // Teager-Kaiser Energy Operator (TKEO) on sub-bass for instantaneous kick transient tracking
        let psi = (b * b - self.prev_b1 * self.prev_b2).max(0.0);
        self.prev_b2 = self.prev_b1;
        self.prev_b1 = b;
        let tkeo = psi.sqrt();

        // 2nd-order Mid/High crossover (~1.5 kHz) with 12 dB/oct HPF + 12 dB/oct LPF (24 dB/oct total slopes)
        self.lp_mid_1 = flush_denormal(self.lp_mid_1 + 0.22 * (x - self.lp_mid_1));
        self.lp_mid_2 = flush_denormal(self.lp_mid_2 + 0.22 * (self.lp_mid_1 - self.lp_mid_2));

        self.hp_mid_1 = flush_denormal(self.hp_mid_1 + 0.009 * (self.lp_mid_2 - self.hp_mid_1));
        let mid_1 = self.lp_mid_2 - self.hp_mid_1;
        self.hp_mid_2 = flush_denormal(self.hp_mid_2 + 0.009 * (mid_1 - self.hp_mid_2));
        let mid = mid_1 - self.hp_mid_2;

        let hp_high_1 = x - self.lp_mid_1;
        self.lp_high = flush_denormal(self.lp_high + 0.22 * (hp_high_1 - self.lp_high));
        let high = hp_high_1 - self.lp_high;

        let b_abs = (b.abs() * 4.2 + tkeo * 7.0).min(1.8);
        let m_abs = (mid.abs() * 3.2).min(1.8);
        let h_abs = (high.abs() * 4.8).min(1.8);

        let att_bass = (0.014 + tkeo * 12.0).clamp(0.014, 0.85);
        let att = 0.0085_f32;
        let rel = 0.00045_f32;
        self.env_bass = flush_denormal(
            self.env_bass + if b_abs > self.env_bass { att_bass } else { rel } * (b_abs - self.env_bass),
        );
        self.env_mid = flush_denormal(
            self.env_mid + if m_abs > self.env_mid { att } else { rel } * (m_abs - self.env_mid),
        );
        self.env_high = flush_denormal(
            self.env_high + if h_abs > self.env_high { att } else { rel } * (h_abs - self.env_high),
        );

        (
            (self.env_bass + tkeo * 2.0).clamp(0.0, 1.0),
            self.env_mid.clamp(0.0, 1.0),
            self.env_high.clamp(0.0, 1.0),
        )
    }
}

/// Computes an approximate K-weighted perceptual RMS over active (`|v| >= 0.004`) samples.
/// Attenuates sub-bass (< 45 Hz) via cascaded HPF and emphasizes 1-4 kHz presence.
fn compute_perceptual_rms(samples: &[i16], sample_rate: f32, channels: usize) -> Option<f32> {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return None;
    }
    let ch = channels.clamp(1, 8);
    let sr = sample_rate.max(8000.0);
    let rc_hp = 1.0 / (std::f32::consts::TAU * 30.0);
    let dt = 1.0 / sr;
    let alpha_hp = (rc_hp / (rc_hp + dt)).clamp(0.5, 0.9999);

    let mut hp1 = [0.0_f32; 8];
    let mut hp2 = [0.0_f32; 8];
    let mut px1 = [0.0_f32; 8];
    let mut px2 = [0.0_f32; 8];
    let mut presence = [BiquadFilter::default(); 8];
    for f in &mut presence[..ch] {
        f.set_peaking(sr, 2200.0, 0.65, 4.0);
    }

    let mut sum_sq = 0.0_f64;
    let mut active_count = 0usize;

    for (idx, &s) in samples.iter().enumerate() {
        let c = idx % ch;
        let v = s as f32 / 32768.0;

        let y1 = alpha_hp * (hp1[c] + v - px1[c]);
        px1[c] = v;
        hp1[c] = y1;

        let y2 = alpha_hp * (hp2[c] + y1 - px2[c]);
        px2[c] = y1;
        hp2[c] = y2;

        let w = presence[c].process(y2);
        if v.abs() >= 0.004 && w.is_finite() {
            let wf = w as f64;
            sum_sq += wf * wf;
            active_count += 1;
        }
    }

    if active_count < 64 {
        return None;
    }
    let rms = (sum_sq / active_count as f64).sqrt() as f32;
    if rms.is_finite() && rms > 0.0 {
        Some(rms)
    } else {
        None
    }
}

struct VelvaEqSource<S> {
    inner: S,
    eq_gains: Arc<[AtomicU32; 5]>,
    eq_version: Arc<AtomicU64>,
    spectrum_atomics: Arc<[AtomicU32; 3]>,
    spectrum_enabled: Arc<std::sync::atomic::AtomicBool>,
    lpf_cutoff_bits: Arc<AtomicU32>,
    cached_lpf_cutoff_bits: u32,
    lpf_alpha: f32,
    norm_gain: f32,
    lpf_state: [f32; 4],
    tracker: OnePoleBandTracker,
    sample_tick: u32,
    cached_version: u64,
    cached_rate: u32,
    bypass: bool,
    filters: [[BiquadFilter; 5]; 8],
    channels: usize,
    channel_idx: usize,
}

impl<S: Source<Item = i16>> VelvaEqSource<S> {
    fn new(
        inner: S,
        eq_gains: Arc<[AtomicU32; 5]>,
        eq_version: Arc<AtomicU64>,
        spectrum_atomics: Arc<[AtomicU32; 3]>,
        spectrum_enabled: Arc<std::sync::atomic::AtomicBool>,
        lpf_cutoff_bits: Arc<AtomicU32>,
        norm_gain: f32,
    ) -> Self {
        let ch = (inner.channels() as usize).clamp(1, 8);
        let rate = inner.sample_rate().max(1);
        let mut src = Self {
            inner,
            eq_gains,
            eq_version,
            spectrum_atomics,
            spectrum_enabled,
            lpf_cutoff_bits,
            cached_lpf_cutoff_bits: u32::MAX,
            lpf_alpha: 1.0,
            norm_gain,
            lpf_state: [0.0; 4],
            tracker: OnePoleBandTracker::default(),
            sample_tick: 0,
            cached_version: u64::MAX,
            cached_rate: rate,
            bypass: true,
            filters: [[BiquadFilter::default(); 5]; 8],
            channels: ch,
            channel_idx: 0,
        };
        src.sync_coeffs();
        src
    }

    fn sync_coeffs(&mut self) {
        let ver = self.eq_version.load(Ordering::Acquire);
        let rate = self.inner.sample_rate().max(1);
        let ch = (self.inner.channels() as usize).clamp(1, 8);
        if ver == self.cached_version && rate == self.cached_rate && ch == self.channels {
            return;
        }
        self.channels = ch;
        let gains = [
            f32::from_bits(self.eq_gains[0].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[1].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[2].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[3].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[4].load(Ordering::Relaxed)),
        ];
        self.bypass = gains.iter().all(|g| g.abs() < 0.05);
        if !self.bypass {
            for ch_filters in &mut self.filters[..self.channels] {
                for (band_idx, filter) in ch_filters.iter_mut().enumerate() {
                    filter.set_peaking(
                        rate as f32,
                        VELVA_EQ_BAND_FREQS[band_idx],
                        1.0,
                        gains[band_idx],
                    );
                }
            }
        }
        self.cached_version = ver;
        self.cached_rate = rate;
    }
}

impl<S: Source<Item = i16>> Iterator for VelvaEqSource<S> {
    type Item = i16;

    #[inline]
    fn next(&mut self) -> Option<i16> {
        let sample = self.inner.next()?;
        if self.channel_idx == 0 {
            let ver = self.eq_version.load(Ordering::Relaxed);
            if ver != self.cached_version {
                self.sync_coeffs();
            }
        }
        let ch_count = self.channels.max(1);
        let ch = self.channel_idx % ch_count;
        self.channel_idx = (self.channel_idx + 1) % ch_count;

        let cutoff_bits = self.lpf_cutoff_bits.load(Ordering::Relaxed);
        let cutoff = f32::from_bits(cutoff_bits);
        let spectrum_enabled = self.spectrum_enabled.load(Ordering::Relaxed);
        if self.bypass
            && (self.norm_gain - 1.0).abs() < 0.01
            && cutoff >= 18_500.0
            && !spectrum_enabled
        {
            return Some(sample);
        }

        let mut x = (sample as f32 / 32768.0) * self.norm_gain;
        if !self.bypass {
            for f in &mut self.filters[ch] {
                x = f.process(x);
            }
        }

        // Filtro pasa-bajos dinámico Zero-Lock para Club Mix DJ Crossfade
        if cutoff < 18_500.0 {
            if cutoff_bits != self.cached_lpf_cutoff_bits {
                let sr = self.cached_rate.max(8000) as f32;
                let rc = 1.0 / (std::f32::consts::TAU * cutoff.max(120.0));
                let dt = 1.0 / sr;
                self.lpf_alpha = (dt / (rc + dt)).clamp(0.005, 1.0);
                self.cached_lpf_cutoff_bits = cutoff_bits;
            }
            let slot = ch.min(3);
            self.lpf_state[slot] += self.lpf_alpha * (x - self.lpf_state[slot]);
            x = self.lpf_state[slot];
        }

        // Zero-lock envelope follower en el canal 0; publica a AtomicU32 cada 1024 muestras
        if spectrum_enabled && ch == 0 {
            let (b, m, h) = self.tracker.process(x);
            self.sample_tick = self.sample_tick.wrapping_add(1);
            if (self.sample_tick & 1023) == 0 {
                self.spectrum_atomics[0].store(b.to_bits(), Ordering::Relaxed);
                self.spectrum_atomics[1].store(m.to_bits(), Ordering::Relaxed);
                self.spectrum_atomics[2].store(h.to_bits(), Ordering::Relaxed);
            }
        }

        // Soft limiter suave para evitar clipping con EQ o Normalización LUFS
        let limited = if x.abs() > 0.96 {
            x.signum() * (0.96 + 0.04 * ((x.abs() - 0.96) * 12.0).tanh())
        } else {
            x
        };
        let clamped = (limited * 32767.0).clamp(-32768.0, 32767.0);
        Some(clamped as i16)
    }
}

impl<S: Source<Item = i16>> Source for VelvaEqSource<S> {
    #[inline]
    fn current_frame_len(&self) -> Option<usize> {
        self.inner.current_frame_len()
    }

    #[inline]
    fn channels(&self) -> u16 {
        self.inner.channels()
    }

    #[inline]
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    #[inline]
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(pos)?;
        for ch_filters in &mut self.filters {
            for f in ch_filters.iter_mut() {
                f.reset();
            }
        }
        self.channel_idx = 0;
        Ok(())
    }
}

struct AudioSharedState {
    current_track: Option<VelvaTrack>,
    status: VelvaPlaybackStatus,
    volume: f32,
    speed: f32,
    last_error: Option<String>,
    mix_curve: VelvaMixCurve,
    crossfade_secs: f32,
    trim_silence: bool,
    volume_normalization: bool,
    effective_end_ms: u64,
}

pub struct VelvaAudioEngine {
    _audio_thread_keepalive: Option<std::sync::mpsc::Sender<()>>,
    stream_handle: Option<OutputStreamHandle>,
    sink: Arc<Mutex<Option<Sink>>>,
    active_lpf_cutoff: Arc<Mutex<Arc<AtomicU32>>>,
    state: Arc<Mutex<AudioSharedState>>,
    eq_gains: Arc<[AtomicU32; 5]>,
    eq_version: Arc<AtomicU64>,
    spectrum_atomics: Arc<[AtomicU32; 3]>,
    spectrum_enabled: Arc<std::sync::atomic::AtomicBool>,
    crossfade_gen: Arc<AtomicU64>,
    http: Client,
}

impl Default for VelvaAudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl VelvaAudioEngine {
    pub fn new() -> Self {
        let (init_tx, init_rx) = std::sync::mpsc::channel();
        let (keepalive_tx, keepalive_rx) = std::sync::mpsc::channel::<()>();
        std::thread::Builder::new()
            .name("velva-audio-output".into())
            .spawn(move || match OutputStream::try_default() {
                Ok((stream, handle)) => {
                    let _ = init_tx.send(Ok(handle));
                    let _ = keepalive_rx.recv();
                    drop(stream);
                }
                Err(e) => {
                    let _ = init_tx.send(Err(e.to_string()));
                }
            })
            .ok();

        let (stream_handle, keepalive, init_err) = match init_rx.recv() {
            Ok(Ok(handle)) => (Some(handle), Some(keepalive_tx), None),
            Ok(Err(e)) => (None, None, Some(e)),
            Err(e) => (None, None, Some(format!("Audio thread init failed: {e}"))),
        };
        Self {
            _audio_thread_keepalive: keepalive,
            stream_handle,
            sink: Arc::new(Mutex::new(None)),
            active_lpf_cutoff: Arc::new(Mutex::new(Arc::new(AtomicU32::new(
                20_000.0_f32.to_bits(),
            )))),
            state: Arc::new(Mutex::new(AudioSharedState {
                current_track: None,
                status: if init_err.is_some() {
                    VelvaPlaybackStatus::Error
                } else {
                    VelvaPlaybackStatus::Idle
                },
                volume: 0.85,
                speed: 1.0,
                last_error: init_err,
                mix_curve: VelvaMixCurve::EqualPower,
                crossfade_secs: 3.0,
                trim_silence: true,
                volume_normalization: true,
                effective_end_ms: 0,
            })),
            eq_gains: Arc::new([
                AtomicU32::new(0.0_f32.to_bits()),
                AtomicU32::new(0.0_f32.to_bits()),
                AtomicU32::new(0.0_f32.to_bits()),
                AtomicU32::new(0.0_f32.to_bits()),
                AtomicU32::new(0.0_f32.to_bits()),
            ]),
            eq_version: Arc::new(AtomicU64::new(0)),
            spectrum_atomics: Arc::new([
                AtomicU32::new(0.0_f32.to_bits()),
                AtomicU32::new(0.0_f32.to_bits()),
                AtomicU32::new(0.0_f32.to_bits()),
            ]),
            spectrum_enabled: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            crossfade_gen: Arc::new(AtomicU64::new(0)),
            http: Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| Client::new()),
        }
    }

    pub fn set_automix_params(
        &self,
        curve: VelvaMixCurve,
        crossfade_secs: f32,
        trim_silence: bool,
        volume_normalization: bool,
    ) {
        if let Ok(mut st) = self.state.lock() {
            st.mix_curve = curve;
            st.crossfade_secs = crossfade_secs.clamp(0.0, 12.0);
            st.trim_silence = trim_silence;
            st.volume_normalization = volume_normalization;
        }
    }

    pub fn automix_lead_ms(&self) -> u64 {
        self.state
            .lock()
            .ok()
            .map(|s| {
                if s.mix_curve == VelvaMixCurve::Manual || s.crossfade_secs <= 0.1 {
                    0
                } else {
                    (s.crossfade_secs * 1000.0).round() as u64
                }
            })
            .unwrap_or(2200)
    }

    pub fn set_spectrum_enabled(&self, enabled: bool) {
        self.spectrum_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Devuelve la energía acústica en tiempo real `(sub_bass_60hz, mid_vocal_910hz, presence_14khz)` en `[0.0..1.0]` con CERO locks.
    #[inline]
    pub fn spectrum_energy(&self) -> (f32, f32, f32) {
        if self.status() != VelvaPlaybackStatus::Playing {
            return (0.0, 0.0, 0.0);
        }

        let b = f32::from_bits(self.spectrum_atomics[0].load(Ordering::Relaxed)).clamp(0.0, 1.0);
        let m = f32::from_bits(self.spectrum_atomics[1].load(Ordering::Relaxed)).clamp(0.0, 1.0);
        let h = f32::from_bits(self.spectrum_atomics[2].load(Ordering::Relaxed)).clamp(0.0, 1.0);
        (b, m, h)
    }

    pub fn current_duration_ms(&self) -> u64 {
        self.state
            .lock()
            .ok()
            .map(|s| {
                let raw = s.current_track.as_ref().map(|t| t.duration_ms).unwrap_or(0);
                if s.trim_silence && s.effective_end_ms > 5_000 && s.effective_end_ms < raw {
                    s.effective_end_ms
                } else {
                    raw
                }
            })
            .unwrap_or(0)
    }
    pub fn status(&self) -> VelvaPlaybackStatus {
        let sink_empty = self
            .sink
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.empty()))
            .unwrap_or(false);

        if let Ok(mut st) = self.state.lock() {
            if st.status == VelvaPlaybackStatus::Playing && sink_empty {
                st.status = VelvaPlaybackStatus::Stopped;
            }
            return st.status;
        }
        VelvaPlaybackStatus::Idle
    }

    pub fn current_track(&self) -> Option<VelvaTrack> {
        self.state.lock().ok().and_then(|s| s.current_track.clone())
    }

    pub fn last_error(&self) -> Option<String> {
        self.state.lock().ok().and_then(|s| s.last_error.clone())
    }

    pub fn volume(&self) -> f32 {
        self.state.lock().map(|s| s.volume).unwrap_or(0.85)
    }

    pub fn speed(&self) -> f32 {
        self.state.lock().map(|s| s.speed).unwrap_or(1.0)
    }

    pub fn position_ms(&self) -> u64 {
        self.sink
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.get_pos().as_millis() as u64))
            .unwrap_or(0)
    }

    async fn fetch_stream_bytes(
        &self,
        stream: &VelvaResolvedStream,
    ) -> Result<Vec<u8>, VelvaAudioError> {
        if stream.source == VelvaStreamSource::Local
            || (!stream.url.starts_with("http://") && !stream.url.starts_with("https://"))
        {
            let path = stream.url.strip_prefix("file://").unwrap_or(&stream.url);
            let meta = tokio::fs::metadata(path)
                .await
                .map_err(|e| VelvaAudioError::Fetch(format!("Local file error: {e}")))?;
            if meta.len() > MAX_AUDIO_STREAM_BYTES as u64 {
                return Err(VelvaAudioError::Fetch(format!(
                    "Audio file exceeds maximum size of {} bytes",
                    MAX_AUDIO_STREAM_BYTES
                )));
            }
            return tokio::fs::read(path)
                .await
                .map_err(|e| VelvaAudioError::Fetch(format!("Local file error: {e}")));
        }

        // Ranged chunked fetch avoids single-stream HTTP throttling & response-body timeouts.
        let mut all = Vec::new();
        let mut start = 0usize;
        let mut total_len: Option<usize> = stream.content_length.map(|n| n as usize);

        if let Some(init) = &stream.initial_chunk {
            if !init.is_empty() {
                all.extend_from_slice(init);
                start = init.len();
                if total_len.map(|tot| start >= tot).unwrap_or(false) {
                    return Ok(all);
                }
            }
        }

        loop {
            let end = start + STREAM_CHUNK_BYTES - 1;
            let mut req = self
                .http
                .get(&stream.url)
                .header("Range", format!("bytes={start}-{end}"));
            if let Some(headers) = &stream.headers {
                for (k, v) in headers {
                    req = req.header(k.as_str(), v.as_str());
                }
            }

            let resp = req
                .send()
                .await
                .map_err(|e| VelvaAudioError::Fetch(e.to_string()))?;
            let status = resp.status();
            if status.as_u16() == 416 && !all.is_empty() {
                break;
            }
            if !status.is_success() {
                return Err(VelvaAudioError::Fetch(format!("HTTP {}", status.as_u16())));
            }

            if status.as_u16() == 200 {
                let bytes = resp
                    .bytes()
                    .await
                    .map_err(|e| VelvaAudioError::Fetch(e.to_string()))?;
                if bytes.len() > MAX_AUDIO_STREAM_BYTES {
                    return Err(VelvaAudioError::Fetch(format!(
                        "Audio stream exceeds maximum size of {} bytes",
                        MAX_AUDIO_STREAM_BYTES
                    )));
                }
                return Ok(bytes.to_vec());
            }

            if total_len.is_none() {
                if let Some(cr) = resp
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                {
                    if let Some((_, tot)) = cr.split_once('/') {
                        total_len = tot.trim().parse::<usize>().ok();
                    }
                }
            }

            let chunk = resp
                .bytes()
                .await
                .map_err(|e| VelvaAudioError::Fetch(e.to_string()))?;
            if chunk.is_empty() {
                break;
            }
            if all.len().saturating_add(chunk.len()) > MAX_AUDIO_STREAM_BYTES {
                return Err(VelvaAudioError::Fetch(format!(
                    "Audio stream exceeds maximum size of {} bytes",
                    MAX_AUDIO_STREAM_BYTES
                )));
            }
            all.extend_from_slice(&chunk);
            start += chunk.len();

            if let Some(tot) = total_len {
                if start >= tot {
                    break;
                }
            } else if chunk.len() < STREAM_CHUNK_BYTES {
                break;
            }
        }

        if all.is_empty() {
            return Err(VelvaAudioError::Fetch("Empty audio stream".to_string()));
        }
        Ok(all)
    }

    pub async fn play_resolved(
        &self,
        track: VelvaTrack,
        stream: &VelvaResolvedStream,
    ) -> Result<(), VelvaAudioError> {
        self.play_resolved_at(track, stream, 0).await
    }

    pub async fn play_resolved_at(
        &self,
        track: VelvaTrack,
        stream: &VelvaResolvedStream,
        start_pos_ms: u64,
    ) -> Result<(), VelvaAudioError> {
        if let Ok(mut st) = self.state.lock() {
            st.current_track = Some(track);
            st.status = VelvaPlaybackStatus::Loading;
            st.last_error = None;
        }

        let bytes = match self.fetch_stream_bytes(stream).await {
            Ok(b) => b,
            Err(e) => {
                self.set_error(&e.to_string());
                return Err(e);
            }
        };

        let handle = self
            .stream_handle
            .as_ref()
            .ok_or_else(|| VelvaAudioError::OutputInit("No audio output device".to_string()))?;

        let mut source = match VelvaSymphoniaSource::from_bytes(bytes, stream.mime_type.as_deref()) {
            Ok(s) => s,
            Err(e) => {
                self.set_error(&e.to_string());
                return Err(e);
            }
        };
        let detected_dur_ms = source
            .total_duration()
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let new_sink =
            Sink::try_new(handle).map_err(|e| VelvaAudioError::OutputInit(e.to_string()))?;

        let (vol, spd, mix_curve, xfade_secs, norm_enabled, trim_enabled) = self
            .state
            .lock()
            .map(|s| {
                (
                    s.volume,
                    s.speed,
                    s.mix_curve,
                    s.crossfade_secs,
                    s.volume_normalization,
                    s.trim_silence,
                )
            })
            .unwrap_or((0.85, 1.0, VelvaMixCurve::EqualPower, 3.0, true, true));

        // Estimación perceptual de RMS (K-Weighting ligero) inspeccionando paquetes activos e ignorando silencio digital inicial
        let norm_gain = if norm_enabled {
            source.prebuffer_for_normalization();
            let sr = source.sample_rate().max(8000) as f32;
            let ch = (source.channels() as usize).clamp(1, 8);
            match compute_perceptual_rms(source.normalization_samples(), sr, ch) {
                Some(init_rms) if init_rms > 0.015 => (0.20 / init_rms).clamp(0.72, 1.38),
                _ => 1.0,
            }
        } else {
            1.0
        };

        let old_sink = if let Ok(mut guard) = self.sink.lock() {
            guard.take()
        } else {
            None
        };
        let new_lpf = Arc::new(AtomicU32::new(20_000.0_f32.to_bits()));
        let old_lpf = if let Ok(mut lpf_guard) = self.active_lpf_cutoff.lock() {
            std::mem::replace(&mut *lpf_guard, Arc::clone(&new_lpf))
        } else {
            Arc::new(AtomicU32::new(20_000.0_f32.to_bits()))
        };

        let has_active_old = old_sink
            .as_ref()
            .map(|s| !s.empty() && !s.is_paused())
            .unwrap_or(false);
        let xfade_ms = if xfade_secs <= 0.05 {
            0u64
        } else {
            (xfade_secs * 1000.0).round() as u64
        };

        new_sink.set_volume(if has_active_old && xfade_ms > 0 {
            0.001
        } else {
            vol
        });
        new_sink.set_speed(spd);
        let eq_source = VelvaEqSource::new(
            source,
            self.eq_gains.clone(),
            self.eq_version.clone(),
            self.spectrum_atomics.clone(),
            self.spectrum_enabled.clone(),
            new_lpf,
            norm_gain,
        );
        new_sink.append(eq_source);

        if start_pos_ms > 0 {
            let _ = new_sink.try_seek(Duration::from_millis(start_pos_ms));
        }

        new_sink.play();

        if let Ok(mut guard) = self.sink.lock() {
            *guard = Some(new_sink);
        }

        // Motor Automix & DJ Crossfade (Equal-Power / DJ Cut / Club Mix Low-Pass)
        let cf_id = self.crossfade_gen.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(old) = old_sink {
            if has_active_old && xfade_ms >= 150 {
                let sink_arc = Arc::clone(&self.sink);
                let state_arc = Arc::clone(&self.state);
                let cf_gen_arc = Arc::clone(&self.crossfade_gen);
                let start_old_vol = old.volume().max(0.0);
                std::thread::Builder::new()
                    .name("velva-automix-xfade".into())
                    .spawn(move || {
                        let steps = (xfade_ms / 45).clamp(12, 160) as u32;
                        let step_sleep = Duration::from_millis((xfade_ms / steps as u64).max(15));
                        for i in 1..=steps {
                            std::thread::sleep(step_sleep);
                            if cf_gen_arc.load(Ordering::SeqCst) != cf_id {
                                old.stop();
                                return;
                            }
                            let t = i as f32 / steps as f32;
                            let (gain_out, gain_in, lpf_hz, _) = mix_curve.evaluate(t);
                            old_lpf.store(lpf_hz.to_bits(), Ordering::Relaxed);
                            let target_vol = state_arc.lock().map(|s| s.volume).unwrap_or(vol);
                            old.set_volume((start_old_vol * gain_out).max(0.0));
                            if let Ok(g) = sink_arc.lock() {
                                if let Some(cur) = g.as_ref() {
                                    cur.set_volume(target_vol * gain_in);
                                }
                            }
                        }
                        old.stop();
                    })
                    .ok();
            } else {
                old.stop();
            }
        }

        if let Ok(mut st) = self.state.lock() {
            st.status = VelvaPlaybackStatus::Playing;
            let mut dur = st
                .current_track
                .as_ref()
                .map(|t| t.duration_ms)
                .unwrap_or(0);
            if detected_dur_ms > 0 {
                if let Some(cur) = st.current_track.as_mut() {
                    if cur.duration_ms == 0 {
                        cur.duration_ms = detected_dur_ms;
                    }
                    dur = cur.duration_ms;
                }
            }
            // Trim Silence recorta colas mudas finales (~1.4s en pistas con fade-out largo)
            st.effective_end_ms = if trim_enabled && dur > 25_000 {
                dur.saturating_sub(1400)
            } else {
                dur
            };
        }

        Ok(())
    }

    pub fn pause(&self) {
        if let Ok(guard) = self.sink.lock() {
            if let Some(sink) = guard.as_ref() {
                sink.pause();
            }
        }
        if let Ok(mut st) = self.state.lock() {
            if st.status == VelvaPlaybackStatus::Playing {
                st.status = VelvaPlaybackStatus::Paused;
            }
        }
    }

    pub fn resume(&self) {
        if let Ok(guard) = self.sink.lock() {
            if let Some(sink) = guard.as_ref() {
                sink.play();
            }
        }
        if let Ok(mut st) = self.state.lock() {
            if st.current_track.is_some() && st.status == VelvaPlaybackStatus::Paused {
                st.status = VelvaPlaybackStatus::Playing;
            }
        }
    }

    pub fn stop(&self) {
        if let Ok(mut guard) = self.sink.lock() {
            if let Some(sink) = guard.take() {
                sink.stop();
            }
        }
        if let Ok(mut st) = self.state.lock() {
            st.status = VelvaPlaybackStatus::Stopped;
        }
    }

    pub fn seek_ms(&self, position_ms: u64) -> Result<(), VelvaAudioError> {
        let guard = self
            .sink
            .lock()
            .map_err(|e| VelvaAudioError::Seek(e.to_string()))?;
        if let Some(sink) = guard.as_ref() {
            sink.try_seek(Duration::from_millis(position_ms))
                .map_err(|e| VelvaAudioError::Seek(format!("{e:?}")))?;
        }
        Ok(())
    }

    pub fn set_volume(&self, volume: f32) {
        let clamped = volume.clamp(0.0, 1.0);
        if let Ok(mut st) = self.state.lock() {
            st.volume = clamped;
        }
        if let Ok(guard) = self.sink.lock() {
            if let Some(sink) = guard.as_ref() {
                sink.set_volume(clamped);
            }
        }
    }

    pub fn set_speed(&self, speed: f32) {
        let snapped = snap_playback_speed(speed);
        if let Ok(mut st) = self.state.lock() {
            st.speed = snapped;
        }
        if let Ok(guard) = self.sink.lock() {
            if let Some(sink) = guard.as_ref() {
                sink.set_speed(snapped);
            }
        }
    }

    pub fn eq_gains(&self) -> [f32; 5] {
        [
            f32::from_bits(self.eq_gains[0].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[1].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[2].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[3].load(Ordering::Relaxed)),
            f32::from_bits(self.eq_gains[4].load(Ordering::Relaxed)),
        ]
    }

    pub fn set_eq_gains(&self, gains_db: [f32; 5]) {
        let clamped = gains_db.map(|g| g.clamp(-12.0, 12.0));
        for (slot, val) in self.eq_gains.iter().zip(clamped.iter()) {
            slot.store(val.to_bits(), Ordering::Relaxed);
        }
        self.eq_version.fetch_add(1, Ordering::Release);
    }

    fn set_error(&self, msg: &str) {
        if let Ok(mut st) = self.state.lock() {
            st.status = VelvaPlaybackStatus::Error;
            st.last_error = Some(msg.to_string());
        }
    }
}

#[cfg(test)]
mod dsp_golden_tests {
    use super::*;
    use rodio::buffer::SamplesBuffer;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn dsp_golden_null_test_flat_eq_is_bit_exact() {
        let input: Vec<i16> = (-512..512).map(|i| (i * 37) as i16).collect();
        let src = SamplesBuffer::new(2, 44_100, input.clone());
        let eq_gains = Arc::new([
            AtomicU32::new(0.0_f32.to_bits()),
            AtomicU32::new(0.0_f32.to_bits()),
            AtomicU32::new(0.0_f32.to_bits()),
            AtomicU32::new(0.0_f32.to_bits()),
            AtomicU32::new(0.0_f32.to_bits()),
        ]);
        let eq_version = Arc::new(AtomicU64::new(0));
        let spectrum_atomics = Arc::new([
            AtomicU32::new(0.0_f32.to_bits()),
            AtomicU32::new(0.0_f32.to_bits()),
            AtomicU32::new(0.0_f32.to_bits()),
        ]);
        let spectrum_enabled = Arc::new(AtomicBool::new(false));
        let lpf_cutoff_bits = Arc::new(AtomicU32::new(20_000.0_f32.to_bits()));

        let eq_src = VelvaEqSource::new(
            src,
            eq_gains,
            eq_version,
            spectrum_atomics,
            spectrum_enabled,
            lpf_cutoff_bits,
            1.0,
        );
        let output: Vec<i16> = eq_src.collect();
        assert_eq!(output, input);
    }

    #[test]
    fn dsp_biquad_nan_inf_and_denormal_recovery() {
        let mut f = BiquadFilter::default();
        f.set_peaking(44_100.0, 1000.0, 1.0, 6.0);

        let y_nan = f.process(f32::NAN);
        assert!(y_nan.is_finite());
        let y_inf = f.process(f32::INFINITY);
        assert!(y_inf.is_finite());

        for _ in 0..64 {
            let y = f.process(0.0);
            assert!(y.is_finite());
        }
        assert_eq!(f.s1, 0.0);
        assert_eq!(f.s2, 0.0);

        // Force denormal state and verify flush to 0.0
        f.s1 = 1.0e-25;
        f.s2 = -1.0e-25;
        let _ = f.process(0.0);
        assert_eq!(f.s1, 0.0);
        assert_eq!(f.s2, 0.0);
    }

    #[test]
    fn dsp_svf_nyquist_un_cramped_and_smooth_param_update() {
        let fs = 44_100.0_f32;
        let mut f = BiquadFilter::default();
        f.set_peaking(fs, 14_000.0, 1.0, 6.0);

        let mut in_sq = 0.0_f64;
        let mut out_sq = 0.0_f64;
        for i in 0..2048 {
            let x = 0.25_f32 * (std::f32::consts::TAU * 14_000.0 * i as f32 / fs).sin();
            let y = f.process(x);
            if i >= 1024 {
                in_sq += (x as f64) * (x as f64);
                out_sq += (y as f64) * (y as f64);
            }
        }
        let ratio_14k = (out_sq / in_sq).sqrt();
        assert!(
            ratio_14k > 1.90 && ratio_14k < 2.10,
            "expected ~+6 dB at 14kHz, got ratio {ratio_14k}"
        );

        // Real-time EQ update must preserve integrator states s1/s2 (no reset clicks)
        let saved_s1 = f.s1;
        let saved_s2 = f.s2;
        assert!(saved_s1 != 0.0 || saved_s2 != 0.0);
        f.set_peaking(fs, 14_000.0, 1.0, 3.0);
        assert_eq!(f.s1, saved_s1);
        assert_eq!(f.s2, saved_s2);

        // Off-band 200 Hz remains unity gain
        let mut f_low = BiquadFilter::default();
        f_low.set_peaking(fs, 14_000.0, 1.0, 6.0);
        let mut in_sq_low = 0.0_f64;
        let mut out_sq_low = 0.0_f64;
        for i in 0..2048 {
            let x = 0.25_f32 * (std::f32::consts::TAU * 200.0 * i as f32 / fs).sin();
            let y = f_low.process(x);
            if i >= 1024 {
                in_sq_low += (x as f64) * (x as f64);
                out_sq_low += (y as f64) * (y as f64);
            }
        }
        let ratio_200 = (out_sq_low / in_sq_low).sqrt();
        assert!((ratio_200 - 1.0).abs() < 0.05);
    }

    #[test]
    fn dsp_band_tracker_vocal_isolation_and_kick_tkeo() {
        let fs = 44_100.0_f32;
        let mut bass_tracker = OnePoleBandTracker::default();
        let mut sum_bass_55 = 0.0_f32;
        for i in 0..15_000 {
            let x = 0.30_f32 * (std::f32::consts::TAU * 55.0 * i as f32 / fs).sin();
            let (b, m, h) = bass_tracker.process(x);
            assert!((0.0..=1.0).contains(&b) && (0.0..=1.0).contains(&m) && (0.0..=1.0).contains(&h));
            if i >= 14_000 {
                sum_bass_55 += b;
            }
        }
        assert!(sum_bass_55 / 1000.0 > 0.65);

        let mut vocal_tracker = OnePoleBandTracker::default();
        let mut sum_bass_220 = 0.0_f32;
        let mut sum_mid_220 = 0.0_f32;
        for i in 0..15_000 {
            let x = 0.30_f32 * (std::f32::consts::TAU * 220.0 * i as f32 / fs).sin();
            let (b, m, h) = vocal_tracker.process(x);
            assert!((0.0..=1.0).contains(&b) && (0.0..=1.0).contains(&m) && (0.0..=1.0).contains(&h));
            if i >= 14_000 {
                sum_bass_220 += b;
                sum_mid_220 += m;
            }
        }
        let avg_bass_220 = sum_bass_220 / 1000.0;
        let avg_mid_220 = sum_mid_220 / 1000.0;
        assert!(avg_bass_220 < 0.22, "220 Hz vocal leaked into bass: {avg_bass_220}");
        assert!(avg_mid_220 > 0.60, "220 Hz vocal mid energy too low: {avg_mid_220}");
    }

    #[test]
    fn dsp_perceptual_rms_skips_initial_silence_and_weights_presence() {
        let fs = 44_100.0_f32;
        let silence = vec![0_i16; 4096];
        assert_eq!(compute_perceptual_rms(&silence, fs, 2), None);

        let dither: Vec<i16> = (0..4096).map(|i| ((i % 200) - 100) as i16).collect();
        assert_eq!(compute_perceptual_rms(&dither, fs, 2), None);

        let active_1k: Vec<i16> = (0..88_200)
            .map(|i| {
                let frame = i / 2;
                (0.25_f32 * 32768.0 * (std::f32::consts::TAU * 1000.0 * frame as f32 / fs).sin())
                    .round() as i16
            })
            .collect();
        let mut with_leading_silence = vec![0_i16; 88_200];
        with_leading_silence.extend_from_slice(&active_1k);

        let rms_direct = compute_perceptual_rms(&active_1k, fs, 2).expect("direct active rms");
        let rms_silent_intro =
            compute_perceptual_rms(&with_leading_silence, fs, 2).expect("silent-intro active rms");
        assert!((rms_direct - rms_silent_intro).abs() < 0.01);

        let sub_30hz: Vec<i16> = (0..88_200)
            .map(|i| {
                let frame = i / 2;
                (0.30_f32 * 32768.0 * (std::f32::consts::TAU * 30.0 * frame as f32 / fs).sin())
                    .round() as i16
            })
            .collect();
        let presence_2k: Vec<i16> = (0..88_200)
            .map(|i| {
                let frame = i / 2;
                (0.20_f32 * 32768.0 * (std::f32::consts::TAU * 2000.0 * frame as f32 / fs).sin())
                    .round() as i16
            })
            .collect();
        let rms_30 = compute_perceptual_rms(&sub_30hz, fs, 2).expect("30Hz rms");
        let rms_2k = compute_perceptual_rms(&presence_2k, fs, 2).expect("2kHz rms");
        assert!(rms_2k > rms_30 * 1.8);
    }
}
