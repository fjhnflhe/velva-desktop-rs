use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

use crate::models::{
    VelvaArtistAlbumItem, VelvaArtistProfile, VelvaAudioQuality, VelvaCover, VelvaPlaylistDetail,
    VelvaRelatedArtistItem, VelvaTrack, VelvaTrackAlbum, VelvaTrackArtist,
};

const YTM_SONGS_FILTER_PARAMS: &str = "EgWKAQIIAWoKEAMQBBAJEAoQBQ%3D%3D";
const YTM_ARTISTS_FILTER_PARAMS: &str = "EgWKAQIgAWoKEAMQBBAJEAoQBQ%3D%3D";
const YTM_WEB_REMIX_VERSION: &str = "1.20250303.01.00";

const TRENDING_QUERIES: [&str; 5] = [
    "Top Hits 2026",
    "Latin Top Songs 2026",
    "Global Top Charts",
    "Éxitos del momento música",
    "Trending Pop Urban Hits",
];

const VISITOR_DATA_TTL: Duration = Duration::from_secs(19_800);
const VISITOR_FAILURE_COOLDOWN: Duration = Duration::from_secs(60);
const STREAM_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const STREAM_CACHE_MAX_ENTRIES: usize = 16;
const INITIAL_PREFETCH_BYTES: usize = 256 * 1024;

fn visitor_data_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"Cg[s-v][A-Za-z0-9_-]{20,}(?:%3D|=){0,2}").expect("visitor regex")
    })
}

#[derive(Debug, Error)]
pub enum VelvaCatalogError {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("No playable stream found for track {0}")]
    StreamNotFound(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VelvaStreamSource {
    Direct,
    Youtube,
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VelvaResolvedStream {
    pub url: String,
    pub headers: Option<HashMap<String, String>>,
    pub mime_type: Option<String>,
    pub source: VelvaStreamSource,
    #[serde(skip)]
    pub initial_chunk: Option<Vec<u8>>,
    #[serde(skip)]
    pub content_length: Option<u64>,
}

#[derive(Debug, Clone)]
struct CachedStreamEntry {
    stream: VelvaResolvedStream,
    expires_at: Instant,
}

#[derive(Debug, Clone)]
struct VisitorCache {
    value: String,
    expires_at: Option<Instant>,
    failed_at: Option<Instant>,
}

#[derive(Debug, Clone)]
struct InnerTubePlaybackProfile {
    client_name: &'static str,
    client_version: &'static str,
    client_id_header: &'static str,
    endpoint: &'static str,
    origin: &'static str,
    user_agent: &'static str,
    device_make: Option<&'static str>,
    device_model: Option<&'static str>,
    os_name: Option<&'static str>,
    os_version: Option<&'static str>,
    android_sdk_version: Option<u32>,
    embed_url: Option<&'static str>,
    include_user_agent_in_context: bool,
}

#[derive(Clone)]
pub struct VelvaCatalogClient {
    http: Client,
    visitor_cache: Arc<Mutex<VisitorCache>>,
    stream_cache: Arc<Mutex<HashMap<String, CachedStreamEntry>>>,
    last_profile_idx: Arc<AtomicUsize>,
}

impl Default for VelvaCatalogClient {
    fn default() -> Self {
        Self::new()
    }
}

impl VelvaCatalogClient {
    pub fn new() -> Self {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(12))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            http,
            visitor_cache: Arc::new(Mutex::new(VisitorCache {
                value: String::new(),
                expires_at: None,
                failed_at: None,
            })),
            stream_cache: Arc::new(Mutex::new(HashMap::new())),
            last_profile_idx: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn http_client(&self) -> &Client {
        &self.http
    }

    /// Precarga silenciosa de `visitorData` al arranque para acelerar el primer Play.
    pub async fn prefetch_visitor_data(&self) {
        let _ = self.get_visitor_data().await;
    }

    fn is_youtube_id(id: &str) -> bool {
        let b = id.as_bytes();
        b.len() == 11
            && b.iter()
                .all(|&c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    }

    fn is_junk_title(title: &str, artist: &str) -> bool {
        let t = title.to_lowercase();
        let a = artist.to_lowercase();
        const JUNK: [&str; 10] = [
            "8-bit",
            "8 bit",
            "karaoke",
            "sped up",
            "slowed",
            "nightcore",
            "1 hour",
            "10 hours",
            "tutorial",
            "backing track",
        ];
        JUNK.iter().any(|k| t.contains(k) || a.contains(k))
    }

    fn filter_clean_music(tracks: Vec<VelvaTrack>) -> Vec<VelvaTrack> {
        let mut seen_ids = HashSet::new();
        let mut out = Vec::with_capacity(tracks.len());
        for t in tracks {
            if t.id.is_empty() || !seen_ids.insert(t.id.clone()) {
                continue;
            }
            if t.duration_ms > 12 * 60 * 1000 {
                continue;
            }
            if Self::is_junk_title(&t.title, t.primary_artist_name()) {
                continue;
            }
            out.push(t);
        }
        out
    }

    pub async fn get_trending_tracks(&self) -> Result<Vec<VelvaTrack>, VelvaCatalogError> {
        let slot =
            ((Utc::now().timestamp() / 10_800).unsigned_abs() as usize) % TRENDING_QUERIES.len();
        let q1 = TRENDING_QUERIES[slot];
        let q2 = TRENDING_QUERIES[(slot + 1) % TRENDING_QUERIES.len()];

        let (r1, r2) = tokio::join!(
            self.search_youtube_tracks(q1),
            self.search_youtube_tracks(q2)
        );
        let mut combined = Vec::new();
        if let Ok(list1) = r1 {
            combined.extend(list1.into_iter().take(12));
        }
        if let Ok(list2) = r2 {
            combined.extend(list2.into_iter().take(12));
        }

        let cleaned = Self::filter_clean_music(combined);
        if !cleaned.is_empty() {
            return Ok(cleaned);
        }
        let fallback = self.search_youtube_tracks("Global Top Songs").await?;
        Ok(Self::filter_clean_music(fallback))
    }

    pub async fn search_tracks(&self, query: &str) -> Result<Vec<VelvaTrack>, VelvaCatalogError> {
        let clean = query.trim();
        if clean.is_empty() {
            return Ok(Vec::new());
        }
        self.search_youtube_tracks(clean).await
    }

    pub async fn get_track_by_id(
        &self,
        track_id: &str,
    ) -> Result<Option<VelvaTrack>, VelvaCatalogError> {
        let clean_id = track_id.trim();
        if clean_id.is_empty() {
            return Ok(None);
        }
        if Self::is_youtube_id(clean_id) {
            return self.fetch_track_by_video_id(clean_id).await;
        }
        Ok(None)
    }

    pub async fn get_playlist_by_id(
        &self,
        playlist_id: &str,
    ) -> Result<Option<VelvaPlaylistDetail>, VelvaCatalogError> {
        let clean_id = playlist_id.trim();
        if clean_id.is_empty() {
            return Ok(None);
        }
        self.fetch_album_or_playlist(clean_id).await
    }

    pub async fn resolve_playback_stream(
        &self,
        track: &VelvaTrack,
        quality: VelvaAudioQuality,
    ) -> Result<VelvaResolvedStream, VelvaCatalogError> {
        if let Some(local_or_direct) = track.stream_url.as_deref().filter(|s| !s.trim().is_empty())
        {
            let trimmed = local_or_direct.trim();
            if trimmed.starts_with("https://") {
                return Ok(VelvaResolvedStream {
                    url: trimmed.to_string(),
                    headers: None,
                    mime_type: None,
                    source: VelvaStreamSource::Direct,
                    initial_chunk: None,
                    content_length: None,
                });
            }
            let is_valid_local = track.id.starts_with("local_")
                && std::path::Path::new(trimmed)
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| matches!(e.to_ascii_lowercase().as_str(), "mp3" | "m4a" | "flac" | "wav" | "aac"))
                    .unwrap_or(false)
                && std::fs::metadata(trimmed).map(|m| m.is_file()).unwrap_or(false);
            if is_valid_local {
                return Ok(VelvaResolvedStream {
                    url: trimmed.to_string(),
                    headers: None,
                    mime_type: None,
                    source: VelvaStreamSource::Local,
                    initial_chunk: None,
                    content_length: None,
                });
            }
        }

        self.resolve_youtube_stream(track, quality).await
    }

    pub fn invalidate_stream_cache(&self, video_id: &str) {
        if let Ok(mut cache) = self.stream_cache.lock() {
            let prefix = format!("{video_id}_");
            cache.retain(|k, _| !k.starts_with(&prefix));
        }
    }

    async fn resolve_youtube_stream(
        &self,
        track: &VelvaTrack,
        quality: VelvaAudioQuality,
    ) -> Result<VelvaResolvedStream, VelvaCatalogError> {
        let raw_id = track.id.trim();
        let video_id = if Self::is_youtube_id(raw_id) {
            raw_id.to_string()
        } else {
            let artist_part = track
                .artists
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let q = format!("{} {}", track.title, artist_part)
                .trim()
                .to_string();
            let found = self.search_youtube_tracks(&q).await?;
            found
                .into_iter()
                .find(|t| Self::is_youtube_id(&t.id))
                .map(|t| t.id)
                .ok_or_else(|| VelvaCatalogError::StreamNotFound(track.id.clone()))?
        };

        let cache_key = format!(
            "{}_{}",
            video_id,
            match quality {
                VelvaAudioQuality::Standard => "standard",
                VelvaAudioQuality::High => "high",
                VelvaAudioQuality::Lossless => "lossless",
            }
        );

        if let Ok(mut cache) = self.stream_cache.lock() {
            let now = Instant::now();
            cache.retain(|_, v| now < v.expires_at);
            if let Some(entry) = cache.get(&cache_key) {
                return Ok(entry.stream.clone());
            }
        }

        let visitor_data = self.get_visitor_data().await;
        let profiles = Self::playback_profiles();
        let preferred_itags = match quality {
            VelvaAudioQuality::Standard => [139_u64, 140_u64],
            _ => [140_u64, 139_u64],
        };
        let start_idx = self.last_profile_idx.load(Ordering::Relaxed) % profiles.len();

        for offset in 0..profiles.len() {
            let p_idx = (start_idx + offset) % profiles.len();
            let profile = &profiles[p_idx];
            let payload = Self::build_player_payload(&video_id, profile, &visitor_data);
            let mut req = self
                .http
                .post(profile.endpoint)
                .header("Content-Type", "application/json")
                .header("User-Agent", profile.user_agent)
                .header("Origin", profile.origin)
                .header("X-YouTube-Client-Name", profile.client_id_header)
                .header("X-YouTube-Client-Version", profile.client_version);
            if !visitor_data.is_empty() {
                req = req.header("X-Goog-Visitor-Id", &visitor_data);
            }

            let Ok(resp) = req.json(&payload).send().await else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(json_val) = resp.json::<Value>().await else {
                continue;
            };

            if let Some((stream_url, mime)) =
                Self::extract_best_audio_stream(&json_val, &preferred_itags, false)
            {
                let headers = HashMap::from([
                    ("User-Agent".to_string(), profile.user_agent.to_string()),
                    ("Origin".to_string(), profile.origin.to_string()),
                ]);

                // Sondeo + precarga de los primeros 256KB en una sola petición HTTP
                let Some((first_bytes, total_len)) =
                    self.probe_and_prefetch_chunk(&stream_url, &headers).await
                else {
                    continue;
                };

                self.last_profile_idx.store(p_idx, Ordering::Relaxed);

                let cacheable_chunk = if first_bytes.len() <= INITIAL_PREFETCH_BYTES + 4096 {
                    Some(first_bytes.clone())
                } else {
                    None
                };

                let cached_copy = VelvaResolvedStream {
                    url: stream_url.clone(),
                    headers: Some(headers.clone()),
                    mime_type: Some(mime.clone()),
                    source: VelvaStreamSource::Youtube,
                    initial_chunk: cacheable_chunk,
                    content_length: total_len,
                };

                if let Ok(mut cache) = self.stream_cache.lock() {
                    if cache.len() >= STREAM_CACHE_MAX_ENTRIES {
                        if let Some(oldest_key) = cache
                            .iter()
                            .min_by_key(|(_, v)| v.expires_at)
                            .map(|(k, _)| k.clone())
                        {
                            cache.remove(&oldest_key);
                        }
                    }
                    cache.insert(
                        cache_key,
                        CachedStreamEntry {
                            stream: cached_copy,
                            expires_at: Instant::now() + STREAM_CACHE_TTL,
                        },
                    );
                }

                return Ok(VelvaResolvedStream {
                    url: stream_url,
                    headers: Some(headers),
                    mime_type: Some(mime),
                    source: VelvaStreamSource::Youtube,
                    initial_chunk: Some(first_bytes),
                    content_length: total_len,
                });
            }
        }

        Err(VelvaCatalogError::StreamNotFound(video_id))
    }

    async fn probe_and_prefetch_chunk(
        &self,
        url: &str,
        headers: &HashMap<String, String>,
    ) -> Option<(Vec<u8>, Option<u64>)> {
        let range_end = INITIAL_PREFETCH_BYTES - 1;
        let mut req = self
            .http
            .get(url)
            .header("Range", format!("bytes=0-{range_end}"));
        for (k, v) in headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = tokio::time::timeout(Duration::from_secs(7), req.send())
            .await
            .ok()?
            .ok()?;
        let code = resp.status().as_u16();
        if code != 200 && code != 206 {
            return None;
        }

        let mut total_len = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .and_then(|cr| cr.split_once('/'))
            .and_then(|(_, tot)| tot.trim().parse::<u64>().ok());

        if total_len.is_none() && code == 200 {
            total_len = resp.content_length();
        }

        let bytes = tokio::time::timeout(Duration::from_secs(8), resp.bytes())
            .await
            .ok()?
            .ok()?
            .to_vec();
        if bytes.is_empty() {
            return None;
        }
        if code == 200 {
            total_len = Some(bytes.len() as u64);
        }
        Some((bytes, total_len))
    }

    fn extract_best_audio_stream(
        player_json: &Value,
        preferred_itags: &[u64],
        allow_hls: bool,
    ) -> Option<(String, String)> {
        let streaming = player_json.get("streamingData")?;
        let adaptive = streaming
            .get("adaptiveFormats")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for &target_itag in preferred_itags {
            for f in &adaptive {
                let itag = f.get("itag").and_then(|v| v.as_u64()).unwrap_or(0);
                let mime = f
                    .get("mimeType")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_lowercase();
                let url = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if itag == target_itag
                    && mime.starts_with("audio/")
                    && !mime.contains("webm")
                    && !url.is_empty()
                {
                    return Some((url.to_string(), "audio/mp4".to_string()));
                }
            }
        }

        for f in &adaptive {
            let mime = f
                .get("mimeType")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            let url = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if mime.contains("audio/mp4") && !url.is_empty() {
                return Some((url.to_string(), "audio/mp4".to_string()));
            }
        }

        for f in &adaptive {
            let mime = f
                .get("mimeType")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_lowercase();
            let url = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if mime.starts_with("audio/") && !mime.contains("webm") && !url.is_empty() {
                let norm = mime
                    .split(';')
                    .next()
                    .unwrap_or("audio/mp4")
                    .trim()
                    .to_string();
                return Some((url.to_string(), norm));
            }
        }

        if allow_hls {
            if let Some(hls) = streaming
                .get("hlsManifestUrl")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                return Some((hls.to_string(), "application/vnd.apple.mpegurl".to_string()));
            }
        }

        None
    }

    async fn get_visitor_data(&self) -> String {
        if let Ok(cache) = self.visitor_cache.lock() {
            let now = Instant::now();
            if !cache.value.is_empty() {
                if let Some(exp) = cache.expires_at {
                    if now < exp {
                        return cache.value.clone();
                    }
                }
            }
            if let Some(failed) = cache.failed_at {
                if now.duration_since(failed) < VISITOR_FAILURE_COOLDOWN {
                    return String::new();
                }
            }
        }

        let resp = self
            .http
            .get("https://www.youtube.com/sw.js_data")
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
            )
            .send()
            .await;

        if let Ok(r) = resp {
            if r.status().is_success() {
                if let Ok(text) = r.text().await {
                    if let Some(m) = visitor_data_regex().find(&text) {
                        let vd = m.as_str().to_string();
                        if let Ok(mut cache) = self.visitor_cache.lock() {
                            cache.value = vd.clone();
                            cache.expires_at = Some(Instant::now() + VISITOR_DATA_TTL);
                            cache.failed_at = None;
                        }
                        return vd;
                    }
                }
            }
        }

        if let Ok(mut cache) = self.visitor_cache.lock() {
            cache.failed_at = Some(Instant::now());
        }
        String::new()
    }

    fn playback_profiles() -> Vec<InnerTubePlaybackProfile> {
        vec![
            InnerTubePlaybackProfile {
                client_name: "VISIONOS",
                client_version: "1.02",
                client_id_header: "101",
                endpoint: "https://www.youtube.com/youtubei/v1/player",
                origin: "https://www.youtube.com",
                user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
                device_make: Some("Apple"),
                device_model: Some("RealityDevice17,1"),
                os_name: Some("visionOS"),
                os_version: Some("26.5.23O471"),
                android_sdk_version: None,
                embed_url: None,
                include_user_agent_in_context: true,
            },
            InnerTubePlaybackProfile {
                client_name: "ANDROID",
                client_version: "20.10.38",
                client_id_header: "3",
                endpoint: "https://www.youtube.com/youtubei/v1/player",
                origin: "https://www.youtube.com",
                user_agent: "com.google.android.youtube/20.10.38 (Linux; U; Android 15; en_US) gzip",
                device_make: None,
                device_model: None,
                os_name: None,
                os_version: None,
                android_sdk_version: Some(35),
                embed_url: None,
                include_user_agent_in_context: false,
            },
            InnerTubePlaybackProfile {
                client_name: "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
                client_version: "2.0",
                client_id_header: "85",
                endpoint: "https://www.youtube.com/youtubei/v1/player",
                origin: "https://www.youtube.com",
                user_agent: "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)",
                device_make: None,
                device_model: None,
                os_name: None,
                os_version: None,
                android_sdk_version: None,
                embed_url: Some("https://www.youtube.com"),
                include_user_agent_in_context: false,
            },
            InnerTubePlaybackProfile {
                client_name: "ANDROID_VR",
                client_version: "1.65.10",
                client_id_header: "28",
                endpoint: "https://www.youtube.com/youtubei/v1/player",
                origin: "https://www.youtube.com",
                user_agent: "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
                device_make: Some("Oculus"),
                device_model: Some("Quest 3"),
                os_name: Some("Android"),
                os_version: Some("12L"),
                android_sdk_version: Some(32),
                embed_url: None,
                include_user_agent_in_context: true,
            },
        ]
    }

    fn build_player_payload(
        video_id: &str,
        profile: &InnerTubePlaybackProfile,
        visitor_data: &str,
    ) -> Value {
        let mut client = json!({
            "clientName": profile.client_name,
            "clientVersion": profile.client_version,
            "hl": "en",
            "gl": "US"
        });
        if let Some(obj) = client.as_object_mut() {
            if let Some(v) = profile.device_make {
                obj.insert("deviceMake".to_string(), json!(v));
            }
            if let Some(v) = profile.device_model {
                obj.insert("deviceModel".to_string(), json!(v));
            }
            if let Some(v) = profile.os_name {
                obj.insert("osName".to_string(), json!(v));
            }
            if let Some(v) = profile.os_version {
                obj.insert("osVersion".to_string(), json!(v));
            }
            if let Some(v) = profile.android_sdk_version {
                obj.insert("androidSdkVersion".to_string(), json!(v));
            }
            if profile.include_user_agent_in_context {
                obj.insert("userAgent".to_string(), json!(profile.user_agent));
            }
            if !visitor_data.is_empty() {
                obj.insert("visitorData".to_string(), json!(visitor_data));
            }
        }

        let mut context = json!({ "client": client });
        if let Some(embed) = profile.embed_url {
            context["thirdParty"] = json!({ "embedUrl": embed });
        }

        json!({
            "context": context,
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true
        })
    }

    fn build_web_remix_context(visitor_data: Option<&str>) -> Value {
        let mut client = json!({
            "clientName": "WEB_REMIX",
            "clientVersion": YTM_WEB_REMIX_VERSION,
            "hl": "en",
            "gl": "US"
        });
        if let Some(vd) = visitor_data.filter(|s| !s.is_empty()) {
            client["visitorData"] = json!(vd);
        }
        json!({ "client": client })
    }

    async fn post_web_remix_json(&self, endpoint_path: &str, body: Value) -> Option<Value> {
        let url = format!(
            "https://music.youtube.com/youtubei/v1/{}?prettyPrint=false",
            endpoint_path
        );
        let resp = self
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
            )
            .header("Origin", "https://music.youtube.com")
            .json(&body)
            .send()
            .await
            .ok()?;

        if !resp.status().is_success() {
            return None;
        }
        resp.json::<Value>().await.ok()
    }

    pub async fn search_youtube_tracks(
        &self,
        query: &str,
    ) -> Result<Vec<VelvaTrack>, VelvaCatalogError> {
        let clean = if query.trim().is_empty() {
            TRENDING_QUERIES[0]
        } else {
            query.trim()
        };

        let payload = json!({
            "context": Self::build_web_remix_context(None),
            "query": clean,
            "params": YTM_SONGS_FILTER_PARAMS
        });

        let Some(data) = self.post_web_remix_json("search", payload).await else {
            return Ok(Vec::new());
        };
        Ok(Self::parse_ytm_search_tracks(&data))
    }

    pub async fn fetch_track_by_video_id(
        &self,
        video_id: &str,
    ) -> Result<Option<VelvaTrack>, VelvaCatalogError> {
        let clean_id = video_id.trim();
        if !Self::is_youtube_id(clean_id) {
            return Ok(None);
        }
        let visitor_data = self.get_visitor_data().await;
        let profiles = Self::playback_profiles();
        for profile in [&profiles[1], &profiles[0]] {
            let payload = Self::build_player_payload(clean_id, profile, &visitor_data);
            let Ok(resp) = self
                .http
                .post(profile.endpoint)
                .header("Content-Type", "application/json")
                .header("User-Agent", profile.user_agent)
                .header("Origin", profile.origin)
                .header("X-YouTube-Client-Name", profile.client_id_header)
                .header("X-YouTube-Client-Version", profile.client_version)
                .json(&payload)
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            if let Ok(v) = resp.json::<Value>().await {
                if let Some(vd) = v.get("videoDetails") {
                    let title = vd
                        .get("title")
                        .and_then(|x| x.as_str())
                        .unwrap_or("Unknown Track")
                        .to_string();
                    let author = vd
                        .get("author")
                        .and_then(|x| x.as_str())
                        .unwrap_or("Unknown Artist")
                        .trim_end_matches(" - Topic")
                        .to_string();
                    let channel_id = vd
                        .get("channelId")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string();
                    let length_sec = vd
                        .get("lengthSeconds")
                        .and_then(|x| x.as_str())
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    let thumb = vd
                        .get("thumbnail")
                        .and_then(|t| t.get("thumbnails"))
                        .and_then(|a| a.as_array())
                        .and_then(|arr| arr.last())
                        .and_then(|t| t.get("url"))
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string());

                    return Ok(Some(VelvaTrack {
                        id: clean_id.to_string(),
                        title,
                        artists: vec![VelvaTrackArtist {
                            id: channel_id.clone(),
                            name: author,
                            browse_id: if channel_id.starts_with("UC") {
                                Some(channel_id)
                            } else {
                                None
                            },
                        }],
                        album: None,
                        duration_ms: length_sec * 1000,
                        cover: thumb.map(|u| VelvaCover {
                            small: Some(u.clone()),
                            medium: Some(u.clone()),
                            large: Some(u),
                            dominant_color: None,
                        }),
                        ..Default::default()
                    }));
                }
            }
        }
        Ok(None)
    }

    pub async fn fetch_radio_candidates(
        &self,
        video_id: &str,
        max: usize,
    ) -> Result<Vec<VelvaTrack>, VelvaCatalogError> {
        let clean_id = video_id.trim();
        if !Self::is_youtube_id(clean_id) || max == 0 {
            return Ok(Vec::new());
        }
        let payload = json!({
            "context": Self::build_web_remix_context(None),
            "playlistId": format!("RDAMVM{clean_id}"),
            "videoId": clean_id
        });
        let Some(data) = self.post_web_remix_json("next", payload).await else {
            return Ok(Vec::new());
        };
        Ok(Self::parse_next_radio_tracks(&data, clean_id, max))
    }

    pub async fn search_artists(
        &self,
        query: &str,
    ) -> Result<Vec<VelvaRelatedArtistItem>, VelvaCatalogError> {
        let clean = query.trim();
        if clean.is_empty() {
            return Ok(Vec::new());
        }
        let payload = json!({
            "context": Self::build_web_remix_context(None),
            "query": clean,
            "params": YTM_ARTISTS_FILTER_PARAMS
        });
        let Some(data) = self.post_web_remix_json("search", payload).await else {
            return Ok(Vec::new());
        };
        Ok(Self::parse_ytm_artist_search(&data))
    }

    pub async fn fetch_artist_profile(
        &self,
        name: &str,
        browse_id: Option<&str>,
    ) -> Result<Option<VelvaArtistProfile>, VelvaCatalogError> {
        let clean_name = name.trim();
        let mut resolved_browse_id = browse_id.unwrap_or("").trim().to_string();
        let mut fallback_artist: Option<VelvaRelatedArtistItem> = None;

        if resolved_browse_id.is_empty() || resolved_browse_id.starts_with("yt_") {
            if clean_name.is_empty() {
                return Ok(None);
            }
            let candidates = self.search_artists(clean_name).await?;
            if let Some(best) = candidates.into_iter().next() {
                resolved_browse_id = best.browse_id.clone();
                fallback_artist = Some(best);
            } else {
                return Ok(None);
            }
        }

        if resolved_browse_id.is_empty() {
            return Ok(None);
        }

        let payload = json!({
            "context": Self::build_web_remix_context(None),
            "browseId": resolved_browse_id
        });
        let Some(data) = self.post_web_remix_json("browse", payload).await else {
            return Ok(None);
        };

        let mut profile = Self::parse_artist_profile(
            &data,
            &resolved_browse_id,
            clean_name,
            fallback_artist.as_ref(),
        );
        if profile.top_tracks.len() < 5 && !profile.name.is_empty() {
            if let Ok(extra) = self.search_youtube_tracks(&profile.name).await {
                let mut seen: HashSet<String> =
                    profile.top_tracks.iter().map(|t| t.id.clone()).collect();
                for t in extra {
                    if seen.insert(t.id.clone()) {
                        profile.top_tracks.push(t);
                    }
                    if profile.top_tracks.len() >= 15 {
                        break;
                    }
                }
            }
        }
        Ok(Some(profile))
    }

    pub async fn fetch_album_or_playlist(
        &self,
        raw_id: &str,
    ) -> Result<Option<VelvaPlaylistDetail>, VelvaCatalogError> {
        let clean_id = raw_id.trim();
        if clean_id.is_empty() {
            return Ok(None);
        }
        let browse_id = if clean_id.starts_with("OLAK") || clean_id.starts_with("PL") {
            format!("VL{clean_id}")
        } else {
            clean_id.to_string()
        };
        let visitor_data = self.get_visitor_data().await;
        let payload = json!({
            "context": Self::build_web_remix_context(Some(&visitor_data)),
            "browseId": browse_id
        });
        let Some(data) = self.post_web_remix_json("browse", payload).await else {
            return Ok(None);
        };
        Ok(Self::parse_browse_playlist(&data, clean_id))
    }

    fn parse_duration_text(text: &str) -> u64 {
        let parts: Vec<u64> = text
            .trim()
            .split(':')
            .filter_map(|p| p.parse::<u64>().ok())
            .collect();
        match parts.len() {
            2 => (parts[0] * 60 + parts[1]) * 1000,
            3 => (parts[0] * 3600 + parts[1] * 60 + parts[2]) * 1000,
            _ => 0,
        }
    }

    fn extract_runs_text(val: &Value) -> String {
        if let Some(simple) = val.get("simpleText").and_then(|s| s.as_str()) {
            return simple.to_string();
        }
        val.get("runs")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("text").and_then(|t| t.as_str()))
                    .collect::<String>()
            })
            .unwrap_or_default()
    }

    fn extract_thumb_url(val: &Value) -> Option<String> {
        let thumbs = val
            .pointer("/musicThumbnailRenderer/thumbnail/thumbnails")
            .or_else(|| val.pointer("/croppedSquareThumbnailRenderer/thumbnail/thumbnails"))
            .or_else(|| val.pointer("/thumbnailRenderer/thumbnail/thumbnails"))
            .or_else(|| val.pointer("/thumbnail/thumbnails"))
            .or_else(|| val.get("thumbnails"))
            .and_then(|v| v.as_array())?;
        thumbs
            .last()
            .and_then(|t| t.get("url"))
            .and_then(|u| u.as_str())
            .map(|s| {
                let trimmed = s.trim();
                if trimmed.starts_with("//") {
                    format!("https:{trimmed}")
                } else {
                    trimmed.to_string()
                }
            })
    }

    fn parse_list_item_track(item: &Value) -> Option<VelvaTrack> {
        let renderer = item.get("musicResponsiveListItemRenderer")?;
        let video_id = renderer
            .pointer("/playlistItemData/videoId")
            .or_else(|| {
                renderer.pointer(
                    "/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId",
                )
            })
            .or_else(|| renderer.pointer("/navigationEndpoint/watchEndpoint/videoId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !Self::is_youtube_id(&video_id) {
            return None;
        }

        let flex = renderer.get("flexColumns").and_then(|v| v.as_array())?;
        let title = flex
            .first()
            .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text"))
            .map(Self::extract_runs_text)
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            return None;
        }

        let mut artists = Vec::new();
        let mut album = None;
        let mut duration_ms = 0_u64;

        if let Some(col2) = flex
            .get(1)
            .and_then(|c| c.pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs"))
            .and_then(|r| r.as_array())
        {
            for run in col2 {
                let text = run
                    .get("text")
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .trim();
                if text.is_empty() || text == "•" || text == "," || text == "&" {
                    continue;
                }
                if let Some(browse_id) = run
                    .pointer("/navigationEndpoint/browseEndpoint/browseId")
                    .and_then(|b| b.as_str())
                {
                    let page_type = run
                        .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                        .and_then(|p| p.as_str())
                        .unwrap_or("");
                    if page_type == "MUSIC_PAGE_TYPE_ALBUM" || browse_id.starts_with("MPRE") {
                        album = Some(VelvaTrackAlbum {
                            id: browse_id.to_string(),
                            title: crate::sanitize_display_text(text),
                        });
                    } else {
                        artists.push(VelvaTrackArtist {
                            id: browse_id.to_string(),
                            name: crate::sanitize_display_text(text),
                            browse_id: Some(browse_id.to_string()),
                        });
                    }
                } else {
                    let dur = Self::parse_duration_text(text);
                    if dur > 0 {
                        duration_ms = dur;
                    } else if artists.is_empty()
                        && !matches!(text.to_lowercase().as_str(), "song" | "video" | "single")
                    {
                        artists.push(VelvaTrackArtist {
                            id: String::new(),
                            name: text.to_string(),
                            browse_id: None,
                        });
                    }
                }
            }
        }

        if duration_ms == 0 {
            if let Some(fixed) = renderer.get("fixedColumns").and_then(|v| v.as_array()) {
                for fc in fixed {
                    if let Some(t) = fc.pointer("/musicResponsiveListItemFixedColumnRenderer/text")
                    {
                        let txt = Self::extract_runs_text(t);
                        let dur = Self::parse_duration_text(&txt);
                        if dur > 0 {
                            duration_ms = dur;
                            break;
                        }
                    }
                }
            }
        }

        let cover_url = renderer.get("thumbnail").and_then(Self::extract_thumb_url);

        Some(VelvaTrack {
            id: video_id,
            title: crate::sanitize_display_text(&title),
            artists,
            album,
            duration_ms,
            cover: cover_url.map(|u| VelvaCover {
                small: Some(u.clone()),
                medium: Some(u.clone()),
                large: Some(u),
                dominant_color: None,
            }),
            ..Default::default()
        })
    }

    fn parse_ytm_search_tracks(data: &Value) -> Vec<VelvaTrack> {
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();

        let tabs = data
            .pointer("/contents/tabbedSearchResultsRenderer/tabs")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for tab in tabs {
            let sections = tab
                .pointer("/tabRenderer/content/sectionListRenderer/contents")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            for sec in sections {
                if let Some(items) = sec
                    .pointer("/musicShelfRenderer/contents")
                    .and_then(|v| v.as_array())
                {
                    for item in items {
                        if let Some(t) = Self::parse_list_item_track(item) {
                            if seen.insert(t.id.clone()) {
                                tracks.push(t);
                            }
                        }
                    }
                }
            }
        }
        tracks
    }

    fn parse_next_radio_tracks(data: &Value, seed_id: &str, max: usize) -> Vec<VelvaTrack> {
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let contents = data
            .pointer(
                "/contents/singleColumnMusicWatchNextResultsRenderer/tabbedRenderer/watchNextTabbedResultsRenderer/tabs/0/tabRenderer/content/musicQueueRenderer/content/playlistPanelRenderer/contents",
            )
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for item in contents {
            let Some(ppr) = item.get("playlistPanelVideoRenderer").or_else(|| {
                item.pointer(
                    "/playlistPanelVideoWrapperRenderer/primaryRenderer/playlistPanelVideoRenderer",
                )
            }) else {
                continue;
            };
            let vid = ppr
                .get("videoId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if !Self::is_youtube_id(&vid) || vid == seed_id || !seen.insert(vid.clone()) {
                continue;
            }
            let title = ppr
                .get("title")
                .map(Self::extract_runs_text)
                .unwrap_or_default();
            if title.is_empty() {
                continue;
            }
            let artist_name = ppr
                .get("longBylineText")
                .or_else(|| ppr.get("shortBylineText"))
                .and_then(|b| b.get("runs"))
                .and_then(|r| r.as_array())
                .and_then(|arr| arr.first())
                .and_then(|r| r.get("text"))
                .and_then(|t| t.as_str())
                .unwrap_or("Unknown Artist")
                .to_string();
            let artist_id = ppr
                .get("longBylineText")
                .or_else(|| ppr.get("shortBylineText"))
                .and_then(|b| b.get("runs"))
                .and_then(|r| r.as_array())
                .and_then(|arr| arr.first())
                .and_then(|r| r.pointer("/navigationEndpoint/browseEndpoint/browseId"))
                .and_then(|b| b.as_str())
                .unwrap_or("")
                .to_string();
            let duration_ms = ppr
                .get("lengthText")
                .map(Self::extract_runs_text)
                .map(|s| Self::parse_duration_text(&s))
                .unwrap_or(0);
            let thumb = ppr
                .pointer("/thumbnail/thumbnails")
                .and_then(|v| v.as_array())
                .and_then(|a| a.last())
                .and_then(|t| t.get("url"))
                .and_then(|u| u.as_str())
                .map(|s| s.to_string());

            tracks.push(VelvaTrack {
                id: vid,
                title,
                artists: vec![VelvaTrackArtist {
                    id: artist_id.clone(),
                    name: artist_name,
                    browse_id: if artist_id.starts_with("UC") {
                        Some(artist_id)
                    } else {
                        None
                    },
                }],
                duration_ms,
                cover: thumb.map(|u| VelvaCover {
                    small: Some(u.clone()),
                    medium: Some(u.clone()),
                    large: Some(u),
                    dominant_color: None,
                }),
                ..Default::default()
            });

            if tracks.len() >= max {
                break;
            }
        }
        tracks
    }

    fn parse_ytm_artist_search(data: &Value) -> Vec<VelvaRelatedArtistItem> {
        let mut artists = Vec::new();
        let tabs = data
            .pointer("/contents/tabbedSearchResultsRenderer/tabs")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for tab in tabs {
            let sections = tab
                .pointer("/tabRenderer/content/sectionListRenderer/contents")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            for sec in sections {
                if let Some(items) = sec
                    .pointer("/musicShelfRenderer/contents")
                    .and_then(|v| v.as_array())
                {
                    for item in items {
                        let Some(r) = item.get("musicResponsiveListItemRenderer") else {
                            continue;
                        };
                        let browse_id = r
                            .pointer("/navigationEndpoint/browseEndpoint/browseId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if browse_id.is_empty() {
                            continue;
                        }
                        let flex = r.get("flexColumns").and_then(|v| v.as_array());
                        let name = flex
                            .and_then(|f| f.first())
                            .and_then(|c| {
                                c.pointer("/musicResponsiveListItemFlexColumnRenderer/text")
                            })
                            .map(Self::extract_runs_text)
                            .unwrap_or_default();
                        let subs = flex
                            .and_then(|f| f.get(1))
                            .and_then(|c| {
                                c.pointer("/musicResponsiveListItemFlexColumnRenderer/text")
                            })
                            .map(Self::extract_runs_text)
                            .unwrap_or_default();
                        let avatar = r
                            .get("thumbnail")
                            .and_then(Self::extract_thumb_url)
                            .unwrap_or_default();
                        artists.push(VelvaRelatedArtistItem {
                            id: browse_id.clone(),
                            name,
                            avatar_url: avatar,
                            subscribers: subs,
                            browse_id,
                        });
                    }
                }
            }
        }
        artists
    }

    fn parse_artist_profile(
        data: &Value,
        browse_id: &str,
        fallback_name: &str,
        fallback_artist: Option<&VelvaRelatedArtistItem>,
    ) -> VelvaArtistProfile {
        let header = data
            .pointer("/header/musicImmersiveHeaderRenderer")
            .or_else(|| data.pointer("/header/musicVisualHeaderRenderer"))
            .or_else(|| data.pointer("/header/musicHeaderRenderer"));
        let name = header
            .and_then(|h| h.get("title"))
            .map(Self::extract_runs_text)
            .filter(|s| !s.is_empty())
            .or_else(|| fallback_artist.map(|a| a.name.clone()))
            .unwrap_or_else(|| fallback_name.to_string());
        let description = header
            .and_then(|h| h.get("description"))
            .map(Self::extract_runs_text)
            .unwrap_or_default();
        let banner_url = header
            .and_then(|h| h.get("thumbnail"))
            .and_then(Self::extract_thumb_url)
            .unwrap_or_default();
        let avatar_url = header
            .and_then(|h| h.get("foregroundThumbnail"))
            .and_then(Self::extract_thumb_url)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fallback_artist
                    .map(|a| a.avatar_url.clone())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| banner_url.clone());

        let mut top_tracks = Vec::new();
        let mut albums = Vec::new();
        let mut related_artists = Vec::new();

        let sections = data
            .pointer("/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for sec in sections {
            if let Some(items) = sec
                .pointer("/musicShelfRenderer/contents")
                .and_then(|v| v.as_array())
            {
                for item in items {
                    if let Some(t) = Self::parse_list_item_track(item) {
                        top_tracks.push(t);
                    }
                }
            }
            if let Some(carousel) = sec.get("musicCarouselShelfRenderer") {
                if let Some(items) = carousel.get("contents").and_then(|v| v.as_array()) {
                    for item in items {
                        let Some(two) = item.get("musicTwoRowItemRenderer") else {
                            continue;
                        };
                        let item_title = two
                            .get("title")
                            .map(Self::extract_runs_text)
                            .unwrap_or_default();
                        let sub = two
                            .get("subtitle")
                            .map(Self::extract_runs_text)
                            .unwrap_or_default();
                        let bid = two
                            .pointer("/navigationEndpoint/browseEndpoint/browseId")
                            .and_then(|b| b.as_str())
                            .unwrap_or("")
                            .to_string();
                        let thumb = two
                            .get("thumbnailRenderer")
                            .and_then(Self::extract_thumb_url)
                            .unwrap_or_default();
                        if bid.starts_with("UC") {
                            related_artists.push(VelvaRelatedArtistItem {
                                id: bid.clone(),
                                name: item_title,
                                avatar_url: thumb,
                                subscribers: sub,
                                browse_id: bid,
                            });
                        } else if !bid.is_empty() {
                            albums.push(VelvaArtistAlbumItem {
                                id: bid.clone(),
                                title: item_title,
                                year: sub,
                                cover_url: thumb,
                                browse_id: Some(bid),
                            });
                        }
                    }
                }
            }
        }

        VelvaArtistProfile {
            id: browse_id.to_string(),
            name,
            browse_id: browse_id.to_string(),
            avatar_url,
            banner_url,
            subscribers: fallback_artist
                .map(|a| a.subscribers.clone())
                .unwrap_or_default(),
            description,
            top_tracks,
            albums,
            related_artists,
        }
    }

    fn parse_browse_playlist(data: &Value, id: &str) -> Option<VelvaPlaylistDetail> {
        let header = data
            .pointer("/header/musicDetailHeaderRenderer")
            .or_else(|| data.pointer("/header/musicResponsiveHeaderRenderer"));
        let title = header
            .and_then(|h| h.get("title"))
            .map(Self::extract_runs_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Playlist".to_string());
        let description = header
            .and_then(|h| h.get("description"))
            .map(Self::extract_runs_text)
            .unwrap_or_default();
        let cover_url = header
            .and_then(|h| h.get("thumbnail"))
            .and_then(Self::extract_thumb_url);

        let mut tracks = Vec::new();
        let sections = data
            .pointer("/contents/twoColumnBrowseResultsRenderer/secondaryContents/sectionListRenderer/contents")
            .or_else(|| {
                data.pointer(
                    "/contents/singleColumnBrowseResultsRenderer/tabs/0/tabRenderer/content/sectionListRenderer/contents",
                )
            })
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for sec in sections {
            let items = sec
                .pointer("/musicShelfRenderer/contents")
                .or_else(|| sec.pointer("/musicPlaylistShelfRenderer/contents"))
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            for item in items {
                if let Some(t) = Self::parse_list_item_track(&item) {
                    tracks.push(t);
                }
            }
        }

        Some(VelvaPlaylistDetail {
            id: id.to_string(),
            title,
            description,
            cover_url,
            tracks,
        })
    }

    /// Importa cualquier playlist/álbum público de Spotify, Apple Music o YouTube Music sin API key,
    /// resolviendo las pistas con concurrencia de 6 en `JoinSet` y reportando progreso `(actual, total)`.
    pub async fn import_external_playlist_url<F>(
        &self,
        raw_url: &str,
        mut on_progress: F,
    ) -> Result<VelvaPlaylistDetail, String>
    where
        F: FnMut(usize, usize),
    {
        let url = raw_url.trim();
        if url.is_empty() {
            return Err("Ingresa un enlace de Spotify, Apple Music o YouTube Music".to_string());
        }

        // 1. YouTube / YouTube Music
        if url.contains("youtube.com")
            || url.contains("youtu.be")
            || url.starts_with("PL")
            || url.starts_with("OLAK")
            || url.starts_with("VL")
        {
            let list_id = if let Some((_, tail)) = url.split_once("list=") {
                tail.split('&').next().unwrap_or(tail).trim().to_string()
            } else if let Some((_, tail)) = url.split_once("browse/") {
                tail.split(['?', '/'])
                    .next()
                    .unwrap_or(tail)
                    .trim()
                    .to_string()
            } else {
                url.to_string()
            };
            on_progress(0, 1);
            let detail = self
                .fetch_album_or_playlist(&list_id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "No se pudo abrir la playlist de YouTube Music".to_string())?;
            let total = detail.tracks.len();
            on_progress(total, total.max(1));
            return Ok(detail);
        }

        // 2. Spotify (Playlist o Álbum público vía Embed JSON sin login ni API Key)
        let (title, cover_url, queries) =
            if url.contains("spotify.com") || url.starts_with("spotify:") {
                self.extract_spotify_embed_queries(url).await?
            } else if url
                .strip_prefix("https://")
                .and_then(|rest| rest.split(['/', '?', '#']).next())
                .map(|host| {
                    matches!(
                        host.to_ascii_lowercase().as_str(),
                        "music.apple.com" | "embed.music.apple.com" | "itunes.apple.com"
                    )
                })
                .unwrap_or(false)
            {
                // 3. Apple Music (ld+json / serialized-server-data)
                self.extract_apple_music_queries(url).await?
            } else {
                return Err(
                    "URL no reconocida. Usa un enlace de Spotify, Apple Music o YouTube Music."
                        .to_string(),
                );
            };

        if queries.is_empty() {
            return Err("No se encontraron canciones públicas en ese enlace.".to_string());
        }

        let total = queries.len();
        on_progress(0, total);

        let mut join_set: tokio::task::JoinSet<(usize, Option<VelvaTrack>)> =
            tokio::task::JoinSet::new();
        let mut next_to_spawn = 0usize;
        let mut completed = 0usize;
        let mut ordered_results: Vec<(usize, VelvaTrack)> = Vec::with_capacity(total);

        // Sembrar hasta 6 búsquedas concurrentes
        while next_to_spawn < total && join_set.len() < 6 {
            let idx = next_to_spawn;
            let q = queries[idx].clone();
            let cat = self.clone();
            join_set.spawn(async move {
                let found = cat
                    .search_tracks(&q)
                    .await
                    .ok()
                    .and_then(|v| v.into_iter().next());
                (idx, found)
            });
            next_to_spawn += 1;
        }

        while let Some(res) = join_set.join_next().await {
            if let Ok((idx, Some(track))) = res {
                ordered_results.push((idx, track));
            }
            completed += 1;
            on_progress(completed, total);

            if next_to_spawn < total {
                let idx = next_to_spawn;
                let q = queries[idx].clone();
                let cat = self.clone();
                join_set.spawn(async move {
                    let found = cat
                        .search_tracks(&q)
                        .await
                        .ok()
                        .and_then(|v| v.into_iter().next());
                    (idx, found)
                });
                next_to_spawn += 1;
            }
        }

        ordered_results.sort_by_key(|(idx, _)| *idx);
        let tracks: Vec<VelvaTrack> = ordered_results.into_iter().map(|(_, t)| t).collect();
        if tracks.is_empty() {
            return Err("No se pudieron resolver las pistas en el catálogo.".to_string());
        }

        let final_cover = cover_url.or_else(|| {
            tracks
                .first()
                .and_then(|t| t.best_cover_url().map(|s| s.to_string()))
        });

        Ok(VelvaPlaylistDetail {
            id: format!("ext_{}", Utc::now().timestamp_millis()),
            title,
            description: format!("Importada ({} canciones)", tracks.len()),
            cover_url: final_cover,
            tracks,
        })
    }

    async fn extract_spotify_embed_queries(
        &self,
        raw_url: &str,
    ) -> Result<(String, Option<String>, Vec<String>), String> {
        let mut kind = "playlist";
        let mut item_id = String::new();
        for k in ["playlist", "album", "track"] {
            let token = format!("{k}/");
            if let Some((_, tail)) = raw_url.split_once(&token) {
                kind = k;
                item_id = tail
                    .split(['?', '/', '&'])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                break;
            }
            let colon_token = format!("spotify:{k}:");
            if let Some((_, tail)) = raw_url.split_once(&colon_token) {
                kind = k;
                item_id = tail.trim().to_string();
                break;
            }
        }
        if item_id.is_empty() {
            return Err("No se pudo extraer el ID de Spotify del enlace.".to_string());
        }

        let embed_url = format!("https://open.spotify.com/embed/{kind}/{item_id}");
        let resp = self
            .http
            .get(&embed_url)
            .header(
                "User-Agent",
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
            )
            .send()
            .await
            .map_err(|e| format!("Error descargando Spotify Embed: {e}"))?;
        let html = Self::read_response_text_capped(resp, 4 * 1024 * 1024).await?;

        // Extraer bloque <script id="__NEXT_DATA__" type="application/json">...</script>
        let json_str = html
            .split_once(r#"id="__NEXT_DATA__""#)
            .and_then(|(_, rest)| rest.split_once('>'))
            .and_then(|(_, body)| body.split_once("</script>"))
            .map(|(j, _)| j.trim())
            .ok_or_else(|| "No se encontró __NEXT_DATA__ en la respuesta de Spotify".to_string())?;

        let root: Value = serde_json::from_str(json_str).map_err(|e| e.to_string())?;
        let entity = root
            .pointer("/props/pageProps/state/data/entity")
            .unwrap_or(&root);

        let title = entity
            .get("name")
            .or_else(|| entity.get("title"))
            .and_then(|v| v.as_str())
            .unwrap_or("Playlist de Spotify")
            .to_string();

        let cover_url = entity
            .pointer("/coverArt/sources/0/url")
            .or_else(|| entity.pointer("/visualIdentity/image/0/url"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let mut queries = Vec::new();
        if let Some(list) = entity.get("trackList").and_then(|v| v.as_array()) {
            for item in list.iter().take(80) {
                let t = item
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let sub = item
                    .get("subtitle")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .replace('\u{a0}', " ")
                    .trim()
                    .to_string();
                if !t.is_empty() {
                    queries.push(format!("{t} {sub}").trim().to_string());
                }
            }
        } else if kind == "track" && !title.is_empty() {
            let sub = entity
                .get("subtitle")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            queries.push(format!("{title} {sub}").trim().to_string());
        }

        Ok((title, cover_url, queries))
    }

    async fn read_response_text_capped(
        mut resp: reqwest::Response,
        max_bytes: usize,
    ) -> Result<String, String> {
        let mut buf = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err("La respuesta excede el tamaño máximo permitido (4 MiB).".to_string());
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    async fn extract_apple_music_queries(
        &self,
        raw_url: &str,
    ) -> Result<(String, Option<String>, Vec<String>), String> {
        let resp = self
            .http
            .get(raw_url)
            .header(
                "User-Agent",
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36",
            )
            .send()
            .await
            .map_err(|e| format!("Error descargando Apple Music: {e}"))?;
        let html = Self::read_response_text_capped(resp, 4 * 1024 * 1024).await?;

        let mut title = "Playlist de Apple Music".to_string();
        let mut cover_url: Option<String> = None;
        let mut queries: Vec<String> = Vec::new();

        // 1. Intentar bloques <script type="application/ld+json">
        for chunk in html.split(r#"type="application/ld+json""#).skip(1) {
            if let Some((_, after_gt)) = chunk.split_once('>') {
                if let Some((json_raw, _)) = after_gt.split_once("</script>") {
                    if let Ok(val) = serde_json::from_str::<Value>(json_raw.trim()) {
                        if let Some(name) = val.get("name").and_then(|v| v.as_str()) {
                            if !name.trim().is_empty() {
                                title = name.trim().to_string();
                            }
                        }
                        if cover_url.is_none() {
                            cover_url = val
                                .get("image")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                        }
                        if let Some(tracks) = val.get("track").and_then(|v| v.as_array()) {
                            for tr in tracks.iter().take(80) {
                                let t_name =
                                    tr.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                                let by = tr
                                    .pointer("/byArtist/name")
                                    .or_else(|| tr.get("author"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .trim();
                                if !t_name.is_empty() {
                                    queries.push(format!("{t_name} {by}").trim().to_string());
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Fallback: serialized-server-data de Apple Music
        if queries.is_empty() {
            if let Some((_, rest)) = html.split_once(r#"id="serialized-server-data""#) {
                if let Some((_, after_gt)) = rest.split_once('>') {
                    if let Some((json_raw, _)) = after_gt.split_once("</script>") {
                        if let Ok(val) = serde_json::from_str::<Value>(json_raw.trim()) {
                            Self::collect_apple_tracks_recursive(&val, &mut queries);
                        }
                    }
                }
            }
        }

        queries.dedup();
        queries.truncate(80);
        Ok((title, cover_url, queries))
    }

    fn collect_apple_tracks_recursive(val: &Value, out: &mut Vec<String>) {
        if out.len() >= 80 {
            return;
        }
        match val {
            Value::Object(map) => {
                if let (Some(t), Some(a)) = (
                    map.get("title").and_then(|v| v.as_str()),
                    map.get("artistName")
                        .or_else(|| map.get("subtitle"))
                        .and_then(|v| v.as_str()),
                ) {
                    let t_clean = t.trim();
                    let a_clean = a.trim();
                    if !t_clean.is_empty() && !a_clean.is_empty() && t_clean.len() < 120 {
                        out.push(format!("{t_clean} {a_clean}"));
                    }
                }
                for v in map.values() {
                    Self::collect_apple_tracks_recursive(v, out);
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    Self::collect_apple_tracks_recursive(v, out);
                }
            }
            _ => {}
        }
    }
}
