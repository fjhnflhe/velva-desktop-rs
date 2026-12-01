use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use velva_core::models::VelvaTrackMix;
use velva_core::{
    VelvaAudioQuality, VelvaEqPreset, VelvaMixCurve, VelvaRecommendationBundle, VelvaSession,
    VelvaSnapshot, VelvaTrack,
};

use crate::player_ui::CoverSizePreset;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum VelvaFontFamily {
    #[default]
    SystemSans,
    CleanInter,
    RoundedSoft,
    Monospace,
}

impl VelvaFontFamily {
    pub const ALL: [VelvaFontFamily; 4] = [
        VelvaFontFamily::SystemSans,
        VelvaFontFamily::CleanInter,
        VelvaFontFamily::RoundedSoft,
        VelvaFontFamily::Monospace,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VelvaFontFamily::SystemSans => "System Sans",
            VelvaFontFamily::CleanInter => "Inter / Clean",
            VelvaFontFamily::RoundedSoft => "Rounded / Soft",
            VelvaFontFamily::Monospace => "Monospace",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum AccentTintMode {
    #[default]
    Dynamic,
    #[serde(alias = "DaySky")]
    AutoSky,
    StarryNight,
    #[serde(alias = "Neutral")]
    PureBlack,
    Vibrant,
}

impl AccentTintMode {
    pub const ALL: [AccentTintMode; 5] = [
        AccentTintMode::Dynamic,
        AccentTintMode::AutoSky,
        AccentTintMode::StarryNight,
        AccentTintMode::PureBlack,
        AccentTintMode::Vibrant,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AccentTintMode::Dynamic => "Dinámico (Carátula)",
            AccentTintMode::AutoSky => "Cielo Automático (24h)",
            AccentTintMode::StarryNight => "Noche Estrellada",
            AccentTintMode::PureBlack => "Negro Puro",
            AccentTintMode::Vibrant => "Vibrante",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VelvaHomeCache {
    pub trending: Vec<VelvaTrack>,
    pub recommendations: Option<VelvaRecommendationBundle>,
    pub mix_cache: HashMap<u8, Vec<VelvaTrack>>,
    pub saved_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VelvaDesktopConfig {
    pub device_id: String,
    pub eq_preset: VelvaEqPreset,
    pub eq_gains: [f32; 5],
    pub font_family: VelvaFontFamily,
    pub ui_scale: f32,
    pub blur_intensity: f32,
    pub accent_tint_mode: AccentTintMode,
    pub power_saver: bool,
    pub audio_quality: VelvaAudioQuality,
    pub lyrics_offset_ms: i64,
    pub cover_size: String,
    pub theme_chosen: bool,
    pub mix_curve: VelvaMixCurve,
    pub crossfade_secs: f32,
    pub trim_silence: bool,
    pub volume_normalization: bool,
    pub cache_limit_mb: u64,
    pub onboarding_seen: bool,
    pub track_mixes: Vec<VelvaTrackMix>,
}

impl Default for VelvaDesktopConfig {
    fn default() -> Self {
        Self {
            device_id: velva_core::generate_device_id(),
            eq_preset: VelvaEqPreset::Flat,
            eq_gains: [0.0; 5],
            font_family: VelvaFontFamily::SystemSans,
            ui_scale: 1.0,
            blur_intensity: 1.0,
            accent_tint_mode: AccentTintMode::Dynamic,
            power_saver: false,
            audio_quality: VelvaAudioQuality::High,
            lyrics_offset_ms: 0,
            cover_size: "Medium".to_string(),
            theme_chosen: false,
            mix_curve: VelvaMixCurve::EqualPower,
            crossfade_secs: 3.0,
            trim_silence: true,
            volume_normalization: true,
            cache_limit_mb: 250,
            onboarding_seen: false,
            track_mixes: Vec::new(),
        }
    }
}

impl VelvaDesktopConfig {
    pub fn config_dir() -> Option<PathBuf> {
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|h| PathBuf::from(h).join(".config"))
            })?;
        Some(base.join("velva"))
    }

    pub fn cache_dir() -> Option<PathBuf> {
        let base = std::env::var("XDG_CACHE_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|h| PathBuf::from(h).join(".cache"))
            })?;
        Some(base.join("velva"))
    }

    fn config_path() -> Option<PathBuf> {
        Some(Self::config_dir()?.join("desktop_config.json"))
    }

    pub fn snapshot_path() -> Option<PathBuf> {
        Some(Self::config_dir()?.join("snapshot.json"))
    }

    fn session_path() -> Option<PathBuf> {
        Some(Self::config_dir()?.join("session.json"))
    }

    fn home_cache_path() -> Option<PathBuf> {
        Some(Self::cache_dir()?.join("home_cache.json"))
    }

fn bak_path_for(path: &std::path::Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

fn atomic_write_file(
    path: &std::path::Path,
    content: &[u8],
    secret_mode: bool,
    keep_bak: bool,
) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true).mode(0o700);
            builder.create(parent)?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(parent)?;
        }
    }

    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_os);

    let mut file = {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            if secret_mode {
                opts.mode(0o600);
            } else {
                opts.mode(0o600);
            }
        }
        opts.open(&tmp_path)?
    };
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);

    if keep_bak && path.exists() {
        let _ = std::fs::copy(path, Self::bak_path_for(path));
    }

    std::fs::rename(&tmp_path, path)
}

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let mut cfg: Self = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .or_else(|| {
                std::fs::read_to_string(Self::bak_path_for(&path))
                    .ok()
                    .and_then(|raw| serde_json::from_str(&raw).ok())
            })
            .unwrap_or_default();
        if cfg.device_id.trim().is_empty() {
            cfg.device_id = velva_core::generate_device_id();
        }
        cfg.ui_scale = cfg.ui_scale.clamp(0.90, 1.15);
        cfg.blur_intensity = cfg.blur_intensity.clamp(0.20, 1.50);
        cfg.lyrics_offset_ms = cfg.lyrics_offset_ms.clamp(-5000, 5000);
        cfg.eq_gains = cfg.eq_gains.map(|g| g.clamp(-12.0, 12.0));
        cfg.crossfade_secs = cfg.crossfade_secs.clamp(0.0, 12.0);
        if cfg.cache_limit_mb < 50 {
            cfg.cache_limit_mb = 250;
        }
        cfg
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = Self::atomic_write_file(&path, json.as_bytes(), false, true);
        }
    }

    pub fn load_snapshot() -> Option<VelvaSnapshot> {
        let path = Self::snapshot_path()?;
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .or_else(|| {
                std::fs::read_to_string(Self::bak_path_for(&path))
                    .ok()
                    .and_then(|raw| serde_json::from_str(&raw).ok())
            })
    }

    pub fn save_snapshot(snapshot: &VelvaSnapshot) {
        let Some(path) = Self::snapshot_path() else {
            return;
        };
        if let Ok(json) = serde_json::to_string(snapshot) {
            let _ = Self::atomic_write_file(&path, json.as_bytes(), false, true);
        }
    }

    pub fn load_session() -> Option<VelvaSession> {
        let path = Self::session_path()?;
        let raw = std::fs::read_to_string(path).ok()?;
        let sess: VelvaSession = serde_json::from_str(&raw).ok()?;
        (!sess.access_token.trim().is_empty() && !sess.user_id.trim().is_empty()).then_some(sess)
    }

    pub fn save_session(session: &VelvaSession) {
        let Some(path) = Self::session_path() else {
            return;
        };
        if let Ok(json) = serde_json::to_string(session) {
            let _ = Self::atomic_write_file(&path, json.as_bytes(), true, false);
        }
    }

    pub fn clear_session() {
        if let Some(path) = Self::session_path() {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn load_home_cache() -> Option<VelvaHomeCache> {
        let path = Self::home_cache_path()?;
        let raw = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_home_cache(cache: &VelvaHomeCache) {
        let Some(path) = Self::home_cache_path() else {
            return;
        };
        if let Ok(json) = serde_json::to_string(cache) {
            let _ = Self::atomic_write_file(&path, json.as_bytes(), false, false);
        }
    }

    pub fn cover_size_preset(&self) -> CoverSizePreset {
        match self.cover_size.as_str() {
            "Small" => CoverSizePreset::Small,
            "Large" => CoverSizePreset::Large,
            _ => CoverSizePreset::Medium,
        }
    }

    pub fn set_cover_size_preset(&mut self, preset: CoverSizePreset) {
        self.cover_size = match preset {
            CoverSizePreset::Small => "Small",
            CoverSizePreset::Medium => "Medium",
            CoverSizePreset::Large => "Large",
        }
        .to_string();
    }
}
