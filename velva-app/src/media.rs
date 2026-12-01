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

    /// Portada HD (420x420) + blur Kawarp 96x96 únicamente para la pista activa / Hero / Fullscreen.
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

        // Fondo esmerilado vivo de carátula con oscurecimiento adaptativo para portadas blancas/pastel (luma máx ~0.55)
        let mut frosted = img
            .resize_to_fill(160, 160, FilterType::Triangle)
            .to_rgba8();
        let (dominant_color, secondary_color) = extract_palette_colors(&frosted);
        saturate_in_place(&mut frosted, 1.28);
        let mut total_luma = 0.0_f64;
        let px_count = (frosted.width() * frosted.height()).max(1) as f64;
        for px in frosted.pixels() {
            let l = (0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64) / 255.0;
            total_luma += l;
        }
        let avg_luma = (total_luma / px_count) as f32;
        let adaptive_dim = if avg_luma > 0.65 {
            (0.90 - ((avg_luma - 0.65) / 0.35) * 0.18).clamp(0.72, 0.90)
        } else {
            0.92_f32
        };
        for px in frosted.pixels_mut() {
            px[0] = (px[0] as f32 * adaptive_dim).clamp(0.0, 255.0) as u8;
            px[1] = (px[1] as f32 * adaptive_dim).clamp(0.0, 255.0) as u8;
            px[2] = (px[2] as f32 * adaptive_dim).clamp(0.0, 255.0) as u8;
        }
        let blurred = fast_frosted_blur(&frosted, 12);
        let blur_img = ColorImage::from_rgba_unmultiplied([160, 160], &blurred);

        Some((cover_img, blur_img, dominant_color, secondary_color))
    })
    .await
    .ok()
    .flatten()
}

fn extract_palette_colors(img: &RgbaImage) -> (Color32, Color32) {
    // 36 cubetas de tono (Hue 10° cada una) estilo Vibrant.js / ColorThief
    let mut bins = [[0.0f64; 4]; 36];

    for px in img.pixels() {
        let r = px[0] as f64 / 255.0;
        let g = px[1] as f64 / 255.0;
        let b = px[2] as f64 / 255.0;

        let max_c = r.max(g).max(b);
        let min_c = r.min(g).min(b);
        let delta = max_c - min_c;
        let luma = 0.299 * r + 0.587 * g + 0.114 * b;

        // Ignorar colores muy oscuros, blancos puros o grises neutros
        if max_c < 0.16 || luma < 0.12 || (luma > 0.88 && delta < 0.22) || delta < 0.14 {
            continue;
        }

        let sat = delta / max_c.max(0.001);
        if sat < 0.18 {
            continue;
        }

        // Calcular Hue [0..360)
        let mut hue = if (max_c - r).abs() < 1e-5 {
            60.0 * (((g - b) / delta).rem_euclid(6.0))
        } else if (max_c - g).abs() < 1e-5 {
            60.0 * (((b - r) / delta) + 2.0)
        } else {
            60.0 * (((r - g) / delta) + 4.0)
        };
        if hue < 0.0 {
            hue += 360.0;
        }
        let bin_idx = ((hue / 10.0).floor() as usize).min(35);

        // Priorizar fuertemente alta saturación y luminancia media-viva
        let luma_curve = (1.0 - (luma - 0.56).abs() * 1.45).clamp(0.15, 1.0);
        let weight = (sat * sat * sat) * luma_curve * (0.4 + 0.6 * max_c);

        bins[bin_idx][0] += (px[0] as f64) * weight;
        bins[bin_idx][1] += (px[1] as f64) * weight;
        bins[bin_idx][2] += (px[2] as f64) * weight;
        bins[bin_idx][3] += weight;
    }

    // Buscar la cubeta más vibrante (dominante) y la segunda cubeta distinta (secundaria)
    let mut best_idx = 0usize;
    let mut best_w = 0.0f64;
    for (i, b) in bins.iter().enumerate() {
        if b[3] > best_w {
            best_w = b[3];
            best_idx = i;
        }
    }

    let mut sec_idx = best_idx;
    let mut sec_w = 0.0f64;
    for (i, b) in bins.iter().enumerate() {
        let dist = (i as isize - best_idx as isize).unsigned_abs();
        let circ_dist = dist.min(36 - dist);
        if circ_dist >= 3 && b[3] > sec_w {
            sec_w = b[3];
            sec_idx = i;
        }
    }

    let primary = finalize_palette_color(bins[best_idx], Color32::from_rgb(78, 145, 245));
    let secondary = if sec_w > 0.0 {
        finalize_palette_color(bins[sec_idx], primary)
    } else {
        primary
    };
    (primary, secondary)
}

fn finalize_palette_color(acc: [f64; 4], fallback: Color32) -> Color32 {
    if acc[3] <= 1e-5 {
        return fallback;
    }
    let mut r = (acc[0] / acc[3]) as f32;
    let mut g = (acc[1] / acc[3]) as f32;
    let mut b = (acc[2] / acc[3]) as f32;

    // Garantizar saturación y brillo vivos estilo Vibrant swatch
    let gray = 0.299 * r + 0.587 * g + 0.114 * b;
    r = gray + (r - gray) * 1.32;
    g = gray + (g - gray) * 1.32;
    b = gray + (b - gray) * 1.32;

    let peak = r.max(g).max(b).max(1.0);
    let scale = (peak.clamp(195.0, 242.0)) / peak;
    Color32::from_rgb(
        (r * scale).clamp(32.0, 250.0) as u8,
        (g * scale).clamp(32.0, 250.0) as u8,
        (b * scale).clamp(32.0, 250.0) as u8,
    )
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

/// Box blur de 3 pasadas en O(W * H) real con ventana deslizante (aproximación Gaussiana rápida).
fn fast_frosted_blur(src: &RgbaImage, radius: usize) -> Vec<u8> {
    let w = src.width() as usize;
    let h = src.height() as usize;
    let mut buf_a = src.as_raw().clone();
    if w == 0 || h == 0 || radius == 0 {
        return buf_a;
    }
    let mut buf_b = vec![0u8; buf_a.len()];
    for _ in 0..3 {
        sliding_box_blur_h(&buf_a, &mut buf_b, w, h, radius);
        sliding_box_blur_v(&buf_b, &mut buf_a, w, h, radius);
    }
    buf_a
}

fn sliding_box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let diam = (2 * r + 1) as u32;
    let r_i = r as isize;
    let max_x = w as isize - 1;
    for y in 0..h {
        let row = y * w * 4;
        let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
        for k in -r_i..=r_i {
            let sx = k.clamp(0, max_x) as usize;
            let idx = row + sx * 4;
            sr += src[idx] as u32;
            sg += src[idx + 1] as u32;
            sb += src[idx + 2] as u32;
        }
        for x in 0..w {
            let out = row + x * 4;
            dst[out] = (sr / diam) as u8;
            dst[out + 1] = (sg / diam) as u8;
            dst[out + 2] = (sb / diam) as u8;
            dst[out + 3] = 255;

            let rem_x = (x as isize - r_i).clamp(0, max_x) as usize;
            let add_x = (x as isize + r_i + 1).clamp(0, max_x) as usize;
            let rem_i = row + rem_x * 4;
            let add_i = row + add_x * 4;
            sr = sr + src[add_i] as u32 - src[rem_i] as u32;
            sg = sg + src[add_i + 1] as u32 - src[rem_i + 1] as u32;
            sb = sb + src[add_i + 2] as u32 - src[rem_i + 2] as u32;
        }
    }
}

fn sliding_box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let diam = (2 * r + 1) as u32;
    let r_i = r as isize;
    let max_y = h as isize - 1;
    for x in 0..w {
        let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
        for k in -r_i..=r_i {
            let sy = k.clamp(0, max_y) as usize;
            let idx = (sy * w + x) * 4;
            sr += src[idx] as u32;
            sg += src[idx + 1] as u32;
            sb += src[idx + 2] as u32;
        }
        for y in 0..h {
            let out = (y * w + x) * 4;
            dst[out] = (sr / diam) as u8;
            dst[out + 1] = (sg / diam) as u8;
            dst[out + 2] = (sb / diam) as u8;
            dst[out + 3] = 255;

            let rem_y = (y as isize - r_i).clamp(0, max_y) as usize;
            let add_y = (y as isize + r_i + 1).clamp(0, max_y) as usize;
            let rem_i = (rem_y * w + x) * 4;
            let add_i = (add_y * w + x) * 4;
            sr = sr + src[add_i] as u32 - src[rem_i] as u32;
            sg = sg + src[add_i + 1] as u32 - src[rem_i + 1] as u32;
            sb = sb + src[add_i + 2] as u32 - src[rem_i + 2] as u32;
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
