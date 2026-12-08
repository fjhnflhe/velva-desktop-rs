use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, IconData, TextureHandle, TextureOptions};
use image::imageops::FilterType;
use image::RgbaImage;
use reqwest::Client;

use crate::config::VelvaDesktopConfig;

const VELVA_LOGO_BYTES: &[u8] = include_bytes!("../assets/velva_logo.jpg");
pub const AMBIENT_CROSSFADE_MS: u64 = 800;
const MAX_CACHED_THUMBS: usize = 192;
const MAX_CACHED_FULL: usize = 4;
const MAX_COVER_BYTES: usize = 10 * 1024 * 1024;
const MAX_COVER_DIMENSION: u32 = 4096;
const MAX_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IN_FLIGHT: usize = 12;

fn decode_image_safely(bytes: &[u8]) -> Option<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_COVER_DIMENSION);
    limits.max_image_height = Some(MAX_COVER_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);
    reader.decode().ok()
}

pub fn load_velva_window_icon() -> Option<IconData> {
    let img = image::load_from_memory(VELVA_LOGO_BYTES).ok()?;
    let resized = img
        .resize_to_fill(128, 128, FilterType::Lanczos3)
        .to_rgba8();
    let (width, height) = resized.dimensions();
    Some(IconData {
        rgba: resized.into_raw(),
        width,
        height,
    })
}

pub fn load_velva_logo_texture(ctx: &egui::Context) -> Option<TextureHandle> {
    let img = image::load_from_memory(VELVA_LOGO_BYTES).ok()?;
    let resized = img.resize_to_fill(96, 96, FilterType::Triangle).to_rgba8();
    let (w, h) = resized.dimensions();
    let color_img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &resized);
    Some(ctx.load_texture("velva_brand_logo", color_img, TextureOptions::LINEAR))
}

#[derive(Clone)]
pub struct CachedCover {
    pub texture: TextureHandle,
    pub kawarp_blur: TextureHandle,
    pub dominant_color: Color32,
    pub secondary_color: Color32,
}

enum DecodedMedia {
    Thumb {
        url: String,
        img: ColorImage,
    },
    Full {
        url: String,
        cover_img: ColorImage,
        blur_img: ColorImage,
        dominant_color: Color32,
        secondary_color: Color32,
    },
    FailedThumb(String),
    FailedFull(String),
}

pub struct AmbientCrossfadeState {
    pub current_url: Option<String>,
    pub prev_blur: Option<TextureHandle>,
    pub curr_blur: Option<TextureHandle>,
    pub prev_color: Color32,
    pub curr_color: Color32,
    pub prev_secondary: Color32,
    pub curr_secondary: Color32,
    pub started_at: Option<Instant>,
}

impl Default for AmbientCrossfadeState {
    fn default() -> Self {
        Self {
            current_url: None,
            prev_blur: None,
            curr_blur: None,
            prev_color: Color32::from_rgb(0x27, 0x27, 0x2A),
            curr_color: Color32::from_rgb(0x27, 0x27, 0x2A),
            prev_secondary: Color32::from_rgb(0x14, 0x14, 0x1A),
            curr_secondary: Color32::from_rgb(0x14, 0x14, 0x1A),
            started_at: None,
        }
    }
}

impl AmbientCrossfadeState {
    pub fn progress(&self, power_saver: bool) -> f32 {
        if power_saver {
            return 1.0;
        }
        let Some(start) = self.started_at else {
            return 1.0;
        };
        let t = (start.elapsed().as_secs_f32() / (AMBIENT_CROSSFADE_MS as f32 / 1000.0))
            .clamp(0.0, 1.0);
        if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
        }
    }

    pub fn blended_color(&self, power_saver: bool) -> Color32 {
        let t = self.progress(power_saver);
        lerp_color(self.prev_color, self.curr_color, t)
    }

    pub fn blended_secondary_color(&self, power_saver: bool) -> Color32 {
        let t = self.progress(power_saver);
        lerp_color(self.prev_secondary, self.curr_secondary, t)
    }
}

pub struct VelvaMediaCache {
    thumbs: HashMap<String, TextureHandle>,
    thumb_order: VecDeque<String>,
    thumbs_in_flight: HashSet<String>,
    thumbs_failed: HashSet<String>,

    full_covers: HashMap<String, CachedCover>,
    full_order: VecDeque<String>,
    full_in_flight: HashSet<String>,
    full_failed: HashSet<String>,

    tx: Sender<DecodedMedia>,
    rx: Receiver<DecodedMedia>,
    http: Client,
    pub ambient: AmbientCrossfadeState,
    repaint_ctx: Option<egui::Context>,
}

impl Default for VelvaMediaCache {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .read_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            thumbs: HashMap::new(),
            thumb_order: VecDeque::new(),
            thumbs_in_flight: HashSet::new(),
            thumbs_failed: HashSet::new(),
            full_covers: HashMap::new(),
            full_order: VecDeque::new(),
            full_in_flight: HashSet::new(),
            full_failed: HashSet::new(),
            tx,
            rx,
            http,
            ambient: AmbientCrossfadeState::default(),
            repaint_ctx: None,
        }
    }
}

impl VelvaMediaCache {
    pub fn set_repaint_ctx(&mut self, ctx: egui::Context) {
        self.repaint_ctx = Some(ctx);
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut updated = false;
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                DecodedMedia::Thumb { url, img } => {
                    self.thumbs_in_flight.remove(&url);
                    if !self.thumbs.contains_key(&url) {
                        while self.thumbs.len() >= MAX_CACHED_THUMBS {
                            if let Some(oldest) = self.thumb_order.pop_front() {
                                self.thumbs.remove(&oldest);
                            } else {
                                break;
                            }
                        }
                        self.thumb_order.push_back(url.clone());
                    }
                    let tex = ctx.load_texture(format!("thumb_{url}"), img, TextureOptions::LINEAR);
                    self.thumbs.insert(url, tex);
                    updated = true;
                }
                DecodedMedia::Full {
                    url,
                    cover_img,
                    blur_img,
                    dominant_color,
                    secondary_color,
                } => {
                    self.full_in_flight.remove(&url);
                    if !self.full_covers.contains_key(&url) {
                        while self.full_covers.len() >= MAX_CACHED_FULL {
                            if let Some(oldest) = self.full_order.pop_front() {
                                self.full_covers.remove(&oldest);
                            } else {
                                break;
                            }
                        }
                        self.full_order.push_back(url.clone());
                    }
                    let tex =
                        ctx.load_texture(format!("cover_{url}"), cover_img, TextureOptions::LINEAR);
                    let blur_tex =
                        ctx.load_texture(format!("kawarp_{url}"), blur_img, TextureOptions::LINEAR);
                    let entry = CachedCover {
                        texture: tex,
                        kawarp_blur: blur_tex,
                        dominant_color,
                        secondary_color,
                    };
                    if self.ambient.current_url.as_deref() == Some(url.as_str()) {
                        self.ambient.curr_blur = Some(entry.kawarp_blur.clone());
                        self.ambient.curr_color = entry.dominant_color;
                        self.ambient.curr_secondary = entry.secondary_color;
                        self.ambient.started_at = Some(Instant::now());
                    }
                    self.full_covers.insert(url, entry);
                    updated = true;
                }
                DecodedMedia::FailedThumb(url) => {
                    self.thumbs_in_flight.remove(&url);
                    self.thumbs_failed.insert(url);
                }
                DecodedMedia::FailedFull(url) => {
                    self.full_in_flight.remove(&url);
                    self.full_failed.insert(url);
                }
            }
        }
        updated
    }

    /// Miniatura ultra ligera (128x128, sin blur) para filas, mixes, búsqueda y mini player.
    pub fn get_thumb(&mut self, rt: &tokio::runtime::Runtime, url: &str) -> Option<TextureHandle> {
        let clean = url.trim();
        if clean.is_empty() {
            return None;
        }
        if let Some(tex) = self.thumbs.get(clean).cloned() {
            if let Some(pos) = self.thumb_order.iter().position(|key| key == clean) {
                self.thumb_order.remove(pos);
            }
            self.thumb_order.push_back(clean.to_string());
            return Some(tex);
        }
        if let Some(full) = self.full_covers.get(clean) {
            return Some(full.texture.clone());
        }
        if !self.thumbs_in_flight.contains(clean)
            && !self.thumbs_failed.contains(clean)
            && (self.thumbs_in_flight.len() + self.full_in_flight.len()) < MAX_IN_FLIGHT
        {
            self.thumbs_in_flight.insert(clean.to_string());
            let url_owned = clean.to_string();
            let http = self.http.clone();
            let tx = self.tx.clone();
            let ctx_opt = self.repaint_ctx.clone();
            rt.spawn(async move {
                let res = fetch_and_decode_thumb(&http, &url_owned).await;
                let msg = match res {
                    Some(img) => DecodedMedia::Thumb {
                        url: url_owned,
                        img,
                    },
                    None => DecodedMedia::FailedThumb(url_owned),
                };
                let _ = tx.send(msg);
                if let Some(ctx) = ctx_opt {
                    ctx.request_repaint();
                }
            });
        }
        None
    }

    /// Portada HD (420x420) + blur esmerilado 360x360 únicamente para la pista activa / Hero / Fullscreen.
    pub fn get_full(&mut self, rt: &tokio::runtime::Runtime, url: &str) -> Option<&CachedCover> {
        let clean = url.trim();
        if clean.is_empty() {
            return None;
        }
        if self.full_covers.contains_key(clean) {
            return self.full_covers.get(clean);
        }
        if !self.full_in_flight.contains(clean)
            && !self.full_failed.contains(clean)
            && (self.thumbs_in_flight.len() + self.full_in_flight.len()) < MAX_IN_FLIGHT
        {
            self.full_in_flight.insert(clean.to_string());
            let url_owned = clean.to_string();
            let http = self.http.clone();
            let tx = self.tx.clone();
            let ctx_opt = self.repaint_ctx.clone();
            rt.spawn(async move {
                let res = fetch_and_decode_full(&http, &url_owned).await;
                let msg = match res {
                    Some((cover_img, blur_img, dominant_color, secondary_color)) => {
                        DecodedMedia::Full {
                            url: url_owned,
                            cover_img,
                            blur_img,
                            dominant_color,
                            secondary_color,
                        }
                    }
                    None => DecodedMedia::FailedFull(url_owned),
                };
                let _ = tx.send(msg);
                if let Some(ctx) = ctx_opt {
                    ctx.request_repaint();
                }
            });
        }
        None
    }

    pub fn sync_ambient_target(
        &mut self,
        rt: &tokio::runtime::Runtime,
        cover_url: Option<&str>,
        power_saver: bool,
    ) {
        let normalized = cover_url.map(|s| s.trim()).filter(|s| !s.is_empty());
        if self.ambient.current_url.as_deref() == normalized {
            return;
        }
        let prev_t = self.ambient.progress(power_saver);
        self.ambient.prev_color =
            lerp_color(self.ambient.prev_color, self.ambient.curr_color, prev_t);
        self.ambient.prev_secondary = lerp_color(
            self.ambient.prev_secondary,
            self.ambient.curr_secondary,
            prev_t,
        );
        self.ambient.prev_blur = self.ambient.curr_blur.clone();
        self.ambient.current_url = normalized.map(|s| s.to_string());
        self.ambient.started_at = Some(Instant::now());

        if let Some(u) = normalized {
            if let Some(entry) = self.get_full(rt, u).cloned() {
                self.ambient.curr_blur = Some(entry.kawarp_blur);
                self.ambient.curr_color = entry.dominant_color;
                self.ambient.curr_secondary = entry.secondary_color;
            }
        } else {
            self.ambient.curr_blur = None;
            self.ambient.curr_color = Color32::from_rgb(0x27, 0x27, 0x2A);
            self.ambient.curr_secondary = Color32::from_rgb(0x14, 0x14, 0x1A);
        }
    }

    pub fn disk_cache_bytes() -> u64 {
        let Some(dir) = cover_cache_dir() else {
            return 0;
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut total = 0u64;
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
        total
    }

    pub fn clear_disk_cache(&mut self) {
        if let Some(dir) = cover_cache_dir() {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        self.thumbs.clear();
        self.thumb_order.clear();
        self.thumbs_failed.clear();
        self.full_covers.clear();
        self.full_order.clear();
        self.full_failed.clear();
    }

    /// Limpia con política LRU los archivos más antiguos en disco si superan `limit_mb`.
    pub fn enforce_disk_cache_limit(limit_mb: u64) {
        let max_bytes = limit_mb.saturating_mul(1024 * 1024);
        let Some(dir) = cover_cache_dir() else {
            return;
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
        let mut total_bytes = 0u64;
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    let len = meta.len();
                    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    total_bytes = total_bytes.saturating_add(len);
                    files.push((entry.path(), len, mtime));
                }
            }
        }
        if total_bytes <= max_bytes {
            return;
        }
        files.sort_by_key(|(_, _, mtime)| *mtime);
        for (path, len, _) in files {
            if total_bytes <= max_bytes {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
            }
        }
    }
}

fn cover_cache_dir() -> Option<PathBuf> {
    Some(VelvaDesktopConfig::cache_dir()?.join("covers"))
}

fn fnv1a_hex(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn upgrade_thumb_url(raw: &str) -> String {
    let mut url = if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_string()
    };
    if url.contains("googleusercontent.com") || url.contains("ggpht.com") {
        if let Some(eq_idx) = url.rfind('=') {
            let suffix = &url[eq_idx..];
            if suffix.starts_with("=w") || suffix.starts_with("=s") {
                url.truncate(eq_idx);
                url.push_str("=w180-h180-l80-rj");
            }
        }
    } else if url.contains("i.ytimg.com/vi/") {
        url = url
            .replace("maxresdefault.jpg", "mqdefault.jpg")
            .replace("sddefault.jpg", "mqdefault.jpg");
    }
    url
}

fn upgrade_full_url(raw: &str) -> String {
    let mut url = if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        raw.to_string()
    };
    if url.contains("googleusercontent.com") || url.contains("ggpht.com") {
        if let Some(eq_idx) = url.rfind('=') {
            let suffix = &url[eq_idx..];
            if suffix.starts_with("=w") || suffix.starts_with("=s") {
                url.truncate(eq_idx);
                url.push_str("=w544-h544-l90-rj");
            }
        }
    } else if url.contains("i.ytimg.com/vi/") {
        url = url
            .replace("mqdefault.jpg", "hqdefault.jpg")
            .replace("default.jpg", "hqdefault.jpg");
    }
    url
}

async fn fetch_bytes_with_disk_cache(
    http: &Client,
    primary_url: &str,
    fallback_url: &str,
    cache_prefix: &str,
) -> Option<Vec<u8>> {
    let cache_path =
        cover_cache_dir().map(|d| d.join(format!("{cache_prefix}_{}.img", fnv1a_hex(primary_url))));

    if let Some(ref path) = cache_path {
        let p = path.clone();
        if let Ok(Some(bytes)) =
            tokio::task::spawn_blocking(move || std::fs::read(&p).ok().filter(|b| b.len() > 64))
                .await
        {
            return Some(bytes);
        }
    }

    let bytes = if primary_url.starts_with("http://") || primary_url.starts_with("https://") {
        let mut data = None;
        if let Ok(resp) = http.get(primary_url).send().await {
            if resp.status().is_success()
                && !resp
                    .content_length()
                    .is_some_and(|len| len > MAX_COVER_BYTES as u64)
            {
                if let Ok(b) = resp.bytes().await {
                    if b.len() <= MAX_COVER_BYTES {
                        data = Some(b.to_vec());
                    }
                }
            }
        }
        if data.is_none() && primary_url != fallback_url {
            if let Ok(resp) = http.get(fallback_url).send().await {
                if resp.status().is_success()
                    && !resp
                        .content_length()
                        .is_some_and(|len| len > MAX_COVER_BYTES as u64)
                {
                    if let Ok(b) = resp.bytes().await {
                        if b.len() <= MAX_COVER_BYTES {
                            data = Some(b.to_vec());
                        }
                    }
                }
            }
        }
        data?
    } else {
        let p = PathBuf::from(primary_url);
        let ext_ok = p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp"));
        if !ext_ok {
            return None;
        }
        tokio::task::spawn_blocking(move || {
            let meta = std::fs::metadata(&p).ok()?;
            if meta.len() > MAX_COVER_BYTES as u64 {
                return None;
            }
            std::fs::read(&p).ok()
        })
        .await
        .ok()
        .flatten()?
    };

    if let Some(path) = cache_path {
        let to_write = bytes.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, to_write);
        });
    }

    Some(bytes)
}

async fn fetch_and_decode_thumb(http: &Client, url: &str) -> Option<ColorImage> {
    let target = upgrade_thumb_url(url);
    let fallback = if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    };
    let bytes = fetch_bytes_with_disk_cache(http, &target, &fallback, "t").await?;
    tokio::task::spawn_blocking(move || {
        let img = decode_image_safely(&bytes)?;
        let resized = img
            .resize_to_fill(128, 128, FilterType::Triangle)
            .to_rgba8();
        let (w, h) = resized.dimensions();
        Some(ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize],
            &resized,
        ))
    })
    .await
    .ok()
    .flatten()
}

async fn fetch_and_decode_full(
    http: &Client,
    url: &str,
) -> Option<(ColorImage, ColorImage, Color32, Color32)> {
    let target = upgrade_full_url(url);
    let fallback = if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_string()
    };
    let bytes = fetch_bytes_with_disk_cache(http, &target, &fallback, "f").await?;
    tokio::task::spawn_blocking(move || {
        let img = decode_image_safely(&bytes)?;
        let main_rgba = img
            .resize_to_fill(420, 420, FilterType::Lanczos3)
            .to_rgba8();
        let (mw, mh) = main_rgba.dimensions();
        let cover_img = ColorImage::from_rgba_unmultiplied([mw as usize, mh as usize], &main_rgba);

        // Fondo esmerilado 360x360 preservando siluetas completas de carátula
        let mut frosted = img
            .resize_to_fill(360, 360, FilterType::CatmullRom)
            .to_rgba8();
        let (dominant_color, secondary_color) = extract_palette_colors(&frosted);
        saturate_in_place(&mut frosted, 1.16);
        let mut total_luma = 0.0_f64;
        let px_count = (frosted.width() * frosted.height()).max(1) as f64;
        for px in frosted.pixels() {
            let l = (0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64) / 255.0;
            total_luma += l;
        }
        let avg_luma = (total_luma / px_count) as f32;
        if avg_luma > 0.82 {
            for px in frosted.pixels_mut() {
                px[0] = (px[0] as f32 * 0.90).clamp(0.0, 255.0) as u8;
                px[1] = (px[1] as f32 * 0.90).clamp(0.0, 255.0) as u8;
                px[2] = (px[2] as f32 * 0.90).clamp(0.0, 255.0) as u8;
            }
        }
        let blurred = fast_frosted_blur(&frosted, 6);
        let blur_img = ColorImage::from_rgba_unmultiplied([360, 360], &blurred);

        Some((cover_img, blur_img, dominant_color, secondary_color))
    })
    .await
    .ok()
    .flatten()
}

#[inline]
fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn oklab_to_linear_rgb(l_ok: f64, a_ok: f64, b_ok: f64) -> (f64, f64, f64) {
    let l_ = l_ok + 0.3963377774 * a_ok + 0.2158037573 * b_ok;
    let m_ = l_ok - 0.1055613458 * a_ok - 0.0638541728 * b_ok;
    let s_ = l_ok - 0.0894841775 * a_ok - 1.2914855480 * b_ok;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let r_lin = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
    let g_lin = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
    let b_lin = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
    (r_lin, g_lin, b_lin)
}

fn oklab_to_srgb_gamut(l_ok: f64, a_ok: f64, b_ok: f64) -> Color32 {
    let c = (a_ok * a_ok + b_ok * b_ok).sqrt();
    if c <= 1e-6 {
        let l_t = l_ok.clamp(0.42, 0.86);
        let (rl, gl, bl) = oklab_to_linear_rgb(l_t, 0.0, 0.0);
        return Color32::from_rgb(
            (linear_to_srgb(rl) * 255.0).round().clamp(0.0, 255.0) as u8,
            (linear_to_srgb(gl) * 255.0).round().clamp(0.0, 255.0) as u8,
            (linear_to_srgb(bl) * 255.0).round().clamp(0.0, 255.0) as u8,
        );
    }

    let h = b_ok.atan2(a_ok);
    let ch = h.cos();
    let sh = h.sin();
    let l_t = l_ok.clamp(0.56, 0.85);
    let c_t = (c * 1.12).min(0.32);

    let in_gamut = |rl: f64, gl: f64, bl: f64| -> bool {
        (-1e-4..=1.0001).contains(&rl)
            && (-1e-4..=1.0001).contains(&gl)
            && (-1e-4..=1.0001).contains(&bl)
    };

    let (rl, gl, bl) = oklab_to_linear_rgb(l_t, c_t * ch, c_t * sh);
    let (rl, gl, bl) = if in_gamut(rl, gl, bl) {
        (rl, gl, bl)
    } else {
        // Búsqueda binaria preservando tono y luminosidad OKLCH dentro del gamut sRGB
        let mut lo = 0.0_f64;
        let mut hi = c_t;
        for _ in 0..16 {
            let mid = 0.5 * (lo + hi);
            let (r, g, b) = oklab_to_linear_rgb(l_t, mid * ch, mid * sh);
            if in_gamut(r, g, b) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        oklab_to_linear_rgb(l_t, lo * ch, lo * sh)
    };

    Color32::from_rgb(
        (linear_to_srgb(rl) * 255.0).round().clamp(0.0, 255.0) as u8,
        (linear_to_srgb(gl) * 255.0).round().clamp(0.0, 255.0) as u8,
        (linear_to_srgb(bl) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn gather_hue_cluster(
    bins: &[[f64; 4]; 36],
    center: usize,
    exclude_near: Option<usize>,
) -> [f64; 4] {
    let mut acc = [0.0_f64; 4];
    for offset in [-1isize, 0, 1] {
        let idx = (center as isize + offset).rem_euclid(36) as usize;
        if let Some(ex) = exclude_near {
            let dist = (idx as isize - ex as isize).unsigned_abs();
            if dist.min(36 - dist) <= 1 {
                continue;
            }
        }
        acc[0] += bins[idx][0];
        acc[1] += bins[idx][1];
        acc[2] += bins[idx][2];
        acc[3] += bins[idx][3];
    }
    acc
}

fn extract_palette_colors(img: &RgbaImage) -> (Color32, Color32) {
    let w_f = img.width().max(1) as f64;
    let h_f = img.height().max(1) as f64;
    // 36 cubetas de tono en OKLCH (10° cada una): [L*w, a*w, b*w, w]
    let mut bins = [[0.0_f64; 4]; 36];
    let mut neutral_l_sum = 0.0_f64;
    let mut neutral_w_sum = 0.0_f64;

    for (x, y, px) in img.enumerate_pixels() {
        if px[3] < 16 {
            continue;
        }
        let r_lin = srgb_to_linear(px[0] as f64 / 255.0);
        let g_lin = srgb_to_linear(px[1] as f64 / 255.0);
        let b_lin = srgb_to_linear(px[2] as f64 / 255.0);

        let l = 0.412221 * r_lin + 0.536332 * g_lin + 0.051445 * b_lin;
        let m = 0.211903 * r_lin + 0.680699 * g_lin + 0.107396 * b_lin;
        let s = 0.088302 * r_lin + 0.281718 * g_lin + 0.629978 * b_lin;

        let l_ = l.cbrt();
        let m_ = m.cbrt();
        let s_ = s.cbrt();

        let l_ok = 0.210454 * l_ + 0.793617 * m_ - 0.004072 * s_;
        let a_ok = 1.977998 * l_ - 2.428592 * m_ + 0.450593 * s_;
        let b_ok = 0.025904 * l_ + 0.782771 * m_ - 0.808675 * s_;

        let dx = (x as f64 / w_f) - 0.5;
        let dy = (y as f64 / h_f) - 0.5;
        let g_spatial = (-2.2 * (dx * dx + dy * dy)).exp();

        let nw = 1.0 + 0.35 * g_spatial;
        neutral_l_sum += l_ok * nw;
        neutral_w_sum += nw;

        let c_ok = (a_ok * a_ok + b_ok * b_ok).sqrt();
        if !(0.18..=0.92).contains(&l_ok) || c_ok < 0.038 {
            continue;
        }

        let h_rad = b_ok.atan2(a_ok);
        let hue_norm = h_rad.rem_euclid(std::f64::consts::TAU) / std::f64::consts::TAU;
        let bin_idx = ((hue_norm * 36.0).floor() as usize).min(35);

        let l_gauss = (-((l_ok - 0.62).powi(2)) / (2.0 * 0.22 * 0.22)).exp();
        let w = c_ok.powi(2) * l_gauss * (1.0 + 0.35 * g_spatial);

        bins[bin_idx][0] += l_ok * w;
        bins[bin_idx][1] += a_ok * w;
        bins[bin_idx][2] += b_ok * w;
        bins[bin_idx][3] += w;
    }

    let mut best_idx = 0usize;
    let mut best_score = 0.0_f64;
    for i in 0..36 {
        if bins[i][3] <= 0.0 {
            continue;
        }
        let prev = (i + 35) % 36;
        let next = (i + 1) % 36;
        let score = bins[prev][3] * 0.5 + bins[i][3] + bins[next][3] * 0.5;
        if score > best_score {
            best_score = score;
            best_idx = i;
        }
    }

    // Fallback neutral/escala de grises si ningún píxel supera el umbral de croma
    if best_score <= 1e-6 {
        let l_neut = if neutral_w_sum > 1e-6 {
            (neutral_l_sum / neutral_w_sum).clamp(0.58, 0.85)
        } else {
            0.68
        };
        let l_sec = (l_neut - 0.14).clamp(0.42, 0.72);
        return (
            oklab_to_srgb_gamut(l_neut, 0.0, 0.0),
            oklab_to_srgb_gamut(l_sec, 0.0, 0.0),
        );
    }

    let primary_acc = gather_hue_cluster(&bins, best_idx, None);
    let l_prim = primary_acc[0] / primary_acc[3];
    let a_prim = primary_acc[1] / primary_acc[3];
    let b_prim = primary_acc[2] / primary_acc[3];
    let primary = oklab_to_srgb_gamut(l_prim, a_prim, b_prim);

    let mut sec_idx = best_idx;
    let mut sec_score = 0.0_f64;
    for i in 0..36 {
        let dist = (i as isize - best_idx as isize).unsigned_abs();
        let circ_dist = dist.min(36 - dist);
        if circ_dist < 3 || bins[i][3] <= 0.0 {
            continue;
        }
        let prev = (i + 35) % 36;
        let next = (i + 1) % 36;
        let score = bins[prev][3] * 0.5 + bins[i][3] + bins[next][3] * 0.5;
        if score > sec_score {
            sec_score = score;
            sec_idx = i;
        }
    }

    let sec_acc = if sec_idx != best_idx {
        gather_hue_cluster(&bins, sec_idx, Some(best_idx))
    } else {
        [0.0; 4]
    };

    let secondary = if sec_acc[3] > primary_acc[3] * 0.015 {
        oklab_to_srgb_gamut(
            sec_acc[0] / sec_acc[3],
            sec_acc[1] / sec_acc[3],
            sec_acc[2] / sec_acc[3],
        )
    } else {
        oklab_to_srgb_gamut((l_prim - 0.10).clamp(0.46, 0.78), a_prim, b_prim)
    };

    (primary, secondary)
}

fn saturate_in_place(img: &mut RgbaImage, factor: f32) {
    for px in img.pixels_mut() {
        let r = px[0] as f32;
        let g = px[1] as f32;
        let b = px[2] as f32;
        let gray = 0.299 * r + 0.587 * g + 0.114 * b;
        px[0] = (gray + (r - gray) * factor).clamp(0.0, 255.0) as u8;
        px[1] = (gray + (g - gray) * factor).clamp(0.0, 255.0) as u8;
        px[2] = (gray + (b - gray) * factor).clamp(0.0, 255.0) as u8;
    }
}

#[inline]
fn interleaved_gradient_noise(x: usize, y: usize) -> f32 {
    let inner = 0.06711056_f32 * (x as f32) + 0.00583715_f32 * (y as f32);
    let inner_fract = inner - inner.floor();
    let outer = 52.9829189_f32 * inner_fract;
    outer - outer.floor()
}

/// Box blur de 2 pasadas en O(W * H) real en coma flotante con dithering IGN azul en la salida final.
fn fast_frosted_blur(src: &RgbaImage, radius: usize) -> Vec<u8> {
    let w = src.width() as usize;
    let h = src.height() as usize;
    let raw = src.as_raw();
    if w == 0 || h == 0 || radius == 0 {
        return raw.clone();
    }
    let mut buf_a: Vec<f32> = raw.iter().map(|&b| b as f32).collect();
    let mut buf_b = vec![0.0_f32; buf_a.len()];
    for _ in 0..2 {
        sliding_box_blur_1d_f32(&buf_a, &mut buf_b, h, w, w * 4, 4, radius);
        sliding_box_blur_1d_f32(&buf_b, &mut buf_a, w, h, 4, w * 4, radius);
    }

    let mut out = vec![0u8; raw.len()];
    for y in 0..h {
        let row = y * w * 4;
        for x in 0..w {
            let idx = row + x * 4;
            let dither = interleaved_gradient_noise(x, y) - 0.5_f32;
            out[idx] = (buf_a[idx] + dither).round().clamp(0.0, 255.0) as u8;
            out[idx + 1] = (buf_a[idx + 1] + dither).round().clamp(0.0, 255.0) as u8;
            out[idx + 2] = (buf_a[idx + 2] + dither).round().clamp(0.0, 255.0) as u8;
            out[idx + 3] = buf_a[idx + 3].round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn sliding_box_blur_1d_f32(
    src: &[f32],
    dst: &mut [f32],
    outer_len: usize,
    inner_len: usize,
    outer_stride: usize,
    inner_stride: usize,
    r: usize,
) {
    let inv_diam = 1.0_f64 / (2 * r + 1) as f64;
    let r_i = r as isize;
    let max_i = inner_len as isize - 1;
    for outer in 0..outer_len {
        let base = outer * outer_stride;
        let (mut sr, mut sg, mut sb, mut sa) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
        for k in -r_i..=r_i {
            let si = k.clamp(0, max_i) as usize;
            let idx = base + si * inner_stride;
            sr += src[idx] as f64;
            sg += src[idx + 1] as f64;
            sb += src[idx + 2] as f64;
            sa += src[idx + 3] as f64;
        }
        for inner in 0..inner_len {
            let out = base + inner * inner_stride;
            dst[out] = (sr * inv_diam) as f32;
            dst[out + 1] = (sg * inv_diam) as f32;
            dst[out + 2] = (sb * inv_diam) as f32;
            dst[out + 3] = (sa * inv_diam) as f32;

            let rem_pos = (inner as isize - r_i).clamp(0, max_i) as usize;
            let add_pos = (inner as isize + r_i + 1).clamp(0, max_i) as usize;
            let rem_i = base + rem_pos * inner_stride;
            let add_i = base + add_pos * inner_stride;
            sr += src[add_i] as f64 - src[rem_i] as f64;
            sg += src[add_i + 1] as f64 - src[rem_i + 1] as f64;
            sb += src[add_i + 2] as f64 - src[rem_i + 2] as f64;
            sa += src[add_i + 3] as f64 - src[rem_i + 3] as f64;
        }
    }
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
        (a.a() as f32 + (b.a() as f32 - a.a() as f32) * t) as u8,
    )
}
