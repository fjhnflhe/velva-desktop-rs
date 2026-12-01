use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rand::Rng;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, Semaphore};

use crate::models::{VelvaArtistTransition, VelvaPlaybackState, VelvaSession, VelvaSnapshot};

pub const VELVA_ARCHIVE_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum VelvaSyncError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Pairing rejected: {0}")]
    PairingRejected(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VelvaArchive {
    pub version: u32,
    pub exported_at: DateTime<Utc>,
    pub device_name: String,
    pub snapshot: VelvaSnapshot,
    #[serde(default)]
    pub transitions: Vec<VelvaArtistTransition>,
}

impl VelvaArchive {
    pub fn new(
        device_name: impl Into<String>,
        snapshot: VelvaSnapshot,
        transitions: Vec<VelvaArtistTransition>,
    ) -> Self {
        Self {
            version: VELVA_ARCHIVE_VERSION,
            exported_at: Utc::now(),
            device_name: device_name.into(),
            snapshot,
            transitions,
        }
    }

    pub fn export_to_file(&self, path: impl AsRef<Path>) -> Result<(), VelvaSyncError> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn import_from_file(path: impl AsRef<Path>) -> Result<Self, VelvaSyncError> {
        let path = path.as_ref();
        let meta = std::fs::metadata(path)?;
        if meta.len() > 16 * 1024 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "Archive file exceeds 16 MiB limit",
            )
            .into());
        }
        let raw = std::fs::read_to_string(path)?;
        let archive = serde_json::from_str::<Self>(&raw)?;
        Ok(archive)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VelvaPairInfo {
    pub app: String,
    pub device_name: String,
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VelvaPairSyncResponse {
    pub merged_snapshot: VelvaSnapshot,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "playbackState",
        alias = "playback_state"
    )]
    pub playback_state: Option<VelvaPlaybackState>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "peerIp",
        alias = "peer_ip"
    )]
    pub peer_ip: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VelvaQrAuthPayload {
    #[serde(default)]
    pub session: Option<VelvaSession>,
    #[serde(default)]
    pub snapshot: VelvaSnapshot,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "playbackState",
        alias = "playback_state"
    )]
    pub playback_state: Option<VelvaPlaybackState>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "peerIp",
        alias = "peer_ip"
    )]
    pub peer_ip: Option<String>,
}

pub fn parse_qr_auth_payload(body: &str) -> Result<VelvaQrAuthPayload, String> {
    let mut value: serde_json::Value =
        serde_json::from_str(body).map_err(|error| error.to_string())?;
    normalize_epoch_timestamps(&mut value);

    let session = value
        .get("session")
        .and_then(|session| session.as_object())
        .filter(|session| {
            let access_token = session
                .get("accessToken")
                .or_else(|| session.get("access_token"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let user_id = session
                .get("userId")
                .or_else(|| session.get("user_id"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            !access_token.trim().is_empty() && !user_id.trim().is_empty()
        })
        .map(|session| {
            serde_json::from_value(serde_json::Value::Object(session.clone()))
                .map_err(|error| error.to_string())
        })
        .transpose()?;

    let playback_state = extract_playback_state(&value)?;
    let snapshot_value = value
        .get("snapshot")
        .filter(|snapshot| !snapshot.is_null())
        .cloned()
        .unwrap_or_else(|| value.clone());
    let snapshot = serde_json::from_value(snapshot_value).map_err(|error| error.to_string())?;

    Ok(VelvaQrAuthPayload {
        session,
        snapshot,
        playback_state,
        peer_ip: None,
    })
}

fn sanitize_track_json(raw: &str) -> String {
    let Ok(mut track_val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return raw.to_string();
    };
    if let Some(obj) = track_val.as_object_mut() {
        for key in ["streamUrl", "stream_url"] {
            if let Some(val) = obj.get(key) {
                let is_https = val.as_str().map(|s| s.starts_with("https://")).unwrap_or(false);
                if !is_https {
                    obj.remove(key);
                }
            }
        }
    }
    serde_json::to_string(&track_val).unwrap_or_else(|_| raw.to_string())
}

fn constant_time_pin_eq(a: &str, b: &str) -> bool {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    let max_len = a_bytes.len().max(b_bytes.len());
    let mut diff = (a_bytes.len() ^ b_bytes.len()) as u8;
    for i in 0..max_len {
        let ab = a_bytes.get(i).copied().unwrap_or(0);
        let bb = b_bytes.get(i).copied().unwrap_or(0);
        diff |= ab ^ bb;
    }
    diff == 0
}

fn extract_playback_state(value: &serde_json::Value) -> Result<Option<VelvaPlaybackState>, String> {
    let state_value = value
        .get("playback_state")
        .or_else(|| value.get("playbackState"))
        .filter(|state| !state.is_null())
        .or_else(|| value.get("track").map(|_| value))
        .or_else(|| {
            ["track_json", "trackJson"]
                .iter()
                .any(|key| value.get(key).is_some())
                .then_some(value)
        });
    let Some(state_value) = state_value else {
        return Ok(None);
    };

    let mut state_value = state_value.clone();
    let is_track_handoff = state_value.get("track").is_some();
    if let Some(fields) = state_value.as_object_mut() {
        if !fields.contains_key("track_json") && !fields.contains_key("trackJson") {
            if let Some(track) = fields.remove("track") {
                let track_json = match track {
                    serde_json::Value::String(track_json) => track_json,
                    track => serde_json::to_string(&track).map_err(|error| error.to_string())?,
                };
                fields.insert(
                    "track_json".to_string(),
                    serde_json::Value::String(track_json),
                );
            }
        }
        if is_track_handoff {
            fields.insert("is_playing".to_string(), serde_json::Value::Bool(true));
            fields.insert(
                "target_device_id".to_string(),
                serde_json::Value::String("velva-desktop".to_string()),
            );
        }
    }
    normalize_epoch_timestamps(&mut state_value);
    let Some(fields) = state_value.as_object_mut() else {
        return Ok(None);
    };
    for (camel, snake) in [
        ("userId", "user_id"),
        ("deviceId", "device_id"),
        ("deviceName", "device_name"),
        ("trackJson", "track_json"),
        ("positionMs", "position_ms"),
        ("isPlaying", "is_playing"),
        ("queueIndex", "queue_index"),
        ("targetDeviceId", "target_device_id"),
        ("updatedAt", "updated_at"),
    ] {
        if !fields.contains_key(snake) {
            if let Some(value) = fields.remove(camel) {
                fields.insert(snake.to_string(), value);
            }
        }
    }
    if let Some(serde_json::Value::String(track_json)) = fields.get_mut("track_json") {
        *track_json = sanitize_track_json(track_json);
    }

    fields
        .entry("user_id")
        .or_insert_with(|| serde_json::Value::String(String::new()));
    fields
        .entry("device_id")
        .or_insert_with(|| serde_json::Value::String("velva-harmonyos-lan".to_string()));
    fields
        .entry("device_name")
        .or_insert_with(|| serde_json::Value::String("Velva HarmonyOS".to_string()));
    fields
        .entry("track_json")
        .or_insert(serde_json::Value::Null);
    fields
        .entry("position_ms")
        .or_insert(serde_json::Value::from(0));
    fields
        .entry("is_playing")
        .or_insert(serde_json::Value::Bool(false));
    fields
        .entry("speed")
        .or_insert(serde_json::Value::from(1.0));
    fields
        .entry("queue")
        .or_insert_with(|| serde_json::Value::Array(Vec::new()));
    fields
        .entry("queue_index")
        .or_insert(serde_json::Value::from(0));
    fields
        .entry("updated_at")
        .or_insert_with(|| serde_json::Value::String(Utc::now().to_rfc3339()));
    fields
        .entry("target_device_id")
        .or_insert(serde_json::Value::Null);

    serde_json::from_value(state_value)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn should_preserve_pending_transfer(
    pending: Option<&VelvaPlaybackState>,
    incoming: &VelvaPlaybackState,
) -> bool {
    pending.is_some_and(|pending| {
        pending.target_device_id.is_some() && incoming.target_device_id.is_none()
    })
}

fn normalize_epoch_timestamps(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            let mut invalid_timestamps = Vec::new();
            for (key, field) in fields.iter_mut() {
                if matches!(
                    key.as_str(),
                    "updatedAt" | "updated_at" | "createdAt" | "created_at"
                ) {
                    if let Some(epoch_ms) = field.as_i64() {
                        if let Some(timestamp) = chrono::DateTime::from_timestamp_millis(epoch_ms) {
                            *field = serde_json::Value::String(timestamp.to_rfc3339());
                        } else {
                            invalid_timestamps.push(key.clone());
                        }
                    }
                } else {
                    normalize_epoch_timestamps(field);
                }
            }
            for key in invalid_timestamps {
                fields.remove(&key);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                normalize_epoch_timestamps(item);
            }
        }
        _ => {}
    }
}

async fn read_full_http_request(stream: &mut TcpStream) -> Option<String> {
    const MAX_REQUEST_BYTES: usize = 512 * 1024;
    let request = tokio::time::timeout(Duration::from_secs(5), async {
        let mut bytes = Vec::new();
        let mut chunk = [0_u8; 8192];
        let (header_end, separator_len) = loop {
            if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break (end, 4);
            }
            if let Some(end) = bytes.windows(2).position(|window| window == b"\n\n") {
                break (end, 2);
            }
            if bytes.len() >= MAX_REQUEST_BYTES {
                return None;
            }
            let read = stream.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            bytes.extend_from_slice(&chunk[..read]);
        };

        let headers = String::from_utf8_lossy(&bytes[..header_end]);
        let content_length = headers.lines().skip(1).find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        });
        if headers.lines().any(|line| {
            line.split_once(':')
                .map(|(name, value)| {
                    name.trim().eq_ignore_ascii_case("content-length")
                        && value.trim().parse::<usize>().is_err()
                })
                .unwrap_or(false)
        }) {
            return None;
        }
        let is_post = headers
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().next())
            .map(|m| m.eq_ignore_ascii_case("POST"))
            .unwrap_or(false);
        if is_post && content_length.is_none() {
            return None;
        }

        if let Some(content_length) = content_length {
            let body_start = header_end + separator_len;
            let request_end = body_start.checked_add(content_length)?;
            if request_end > MAX_REQUEST_BYTES {
                return None;
            }
            while bytes.len() < request_end {
                let read = stream.read(&mut chunk).await.ok()?;
                if read == 0 {
                    return None;
                }
                bytes.extend_from_slice(&chunk[..read]);
            }
            bytes.truncate(request_end);
        }

        Some(String::from_utf8_lossy(&bytes).into_owned())
    })
    .await
    .ok()?;
    request
}

/// Detecta la IP local de la tarjeta Wi-Fi/Ethernet en Linux usando un socket UDP sin enviar tráfico.
pub fn detect_local_lan_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_string())
}

pub fn generate_pairing_pin() -> String {
    let pin: u32 = rand::thread_rng().gen_range(100_000..1_000_000);
    pin.to_string()
}

pub fn generate_device_id() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let chars: Vec<char> = "0123456789abcdef".chars().collect();
    let rand_hex: String = (0..16)
        .map(|_| chars[rng.gen_range(0..chars.len())])
        .collect();
    format!("velva-desktop-{}", rand_hex)
}

pub struct VelvaLanSyncServer {
    pub addr: String,
    pub port: u16,
    pub pin: String,
    pub qr_uri: String,
    pub pending_auth: Arc<Mutex<Option<VelvaQrAuthPayload>>>,
    pub pending_playback: Arc<Mutex<Option<VelvaPlaybackState>>>,
    pub local_playback: Arc<Mutex<Option<VelvaPlaybackState>>>,
    pub last_peer_ip: Arc<Mutex<Option<String>>>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl VelvaLanSyncServer {
    /// Starts a lightweight local Wi-Fi pairing & QR Auth HTTP server on `0.0.0.0:port`.
    pub async fn start(
        port: u16,
        device_name: String,
        pin: String,
        shared_snapshot: Arc<Mutex<VelvaSnapshot>>,
        on_activity: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, VelvaSyncError> {
        let listener = match TcpListener::bind(("0.0.0.0", port)).await {
            Ok(listener) => listener,
            Err(error) if port == 7474 && error.kind() == std::io::ErrorKind::AddrInUse => {
                let mut fallback = None;
                for fallback_port in 7475..=7484 {
                    match TcpListener::bind(("0.0.0.0", fallback_port)).await {
                        Ok(listener) => {
                            fallback = Some(listener);
                            break;
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                            continue;
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                match fallback {
                    Some(listener) => listener,
                    None => TcpListener::bind(("0.0.0.0", 0)).await?,
                }
            }
            Err(error) => return Err(error.into()),
        };
        let local_port = listener.local_addr()?.port();
        let lan_ip = detect_local_lan_ip();
        let addr = format!("{lan_ip}:{local_port}");
        let qr_uri = format!("velva://auth?host={lan_ip}:{local_port}&pin={pin}");
        let pending_auth: Arc<Mutex<Option<VelvaQrAuthPayload>>> = Arc::new(Mutex::new(None));
        let pending_auth_clone = Arc::clone(&pending_auth);
        let pending_playback: Arc<Mutex<Option<VelvaPlaybackState>>> = Arc::new(Mutex::new(None));
        let pending_playback_clone = Arc::clone(&pending_playback);
        let local_playback: Arc<Mutex<Option<VelvaPlaybackState>>> = Arc::new(Mutex::new(None));
        let local_playback_clone = Arc::clone(&local_playback);
        let last_peer_ip: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let last_peer_ip_clone = Arc::clone(&last_peer_ip);
        let conn_semaphore = Arc::new(Semaphore::new(16));
        let failed_pin_attempts = Arc::new(AtomicU32::new(0));
        let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();

        let pin_clone = pin.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accept_res = listener.accept() => {
                        let Ok((mut stream, peer_addr)) = accept_res else {
                            continue;
                        };
                        let Ok(permit) = Arc::clone(&conn_semaphore).try_acquire_owned() else {
                            continue;
                        };
                        let peer_ip = peer_addr.ip().to_string();
                        let dev = device_name.clone();
                        let expected_pin = pin_clone.clone();
                        let snap_arc = Arc::clone(&shared_snapshot);
                        let auth_arc = Arc::clone(&pending_auth_clone);
                        let playback_arc = Arc::clone(&pending_playback_clone);
                        let local_playback_arc = Arc::clone(&local_playback_clone);
                        let last_peer_ip_arc = Arc::clone(&last_peer_ip_clone);
                        let failed_attempts_arc = Arc::clone(&failed_pin_attempts);
                        let on_activity = on_activity.clone();

                        tokio::spawn(async move {
                            let _permit = permit;
                            let Some(req_str) = read_full_http_request(&mut stream).await else {
                                return;
                            };
                            let mut lines = req_str.lines();
                            let first_line = lines.next().unwrap_or("");
                            let parts: Vec<&str> = first_line.split_whitespace().collect();
                            let method = parts.first().copied().unwrap_or("");
                            let raw_path = parts.get(1).copied().unwrap_or("");
                            let path = raw_path.split('?').next().unwrap_or(raw_path);
                            if method == "POST"
                                && matches!(
                                    path,
                                    "/velva/pair/auth"
                                        | "/velva/pair/sync"
                                        | "/velva/handoff"
                                        | "/velva/playback/push"
                                )
                            {
                                if let Some(on_activity) = &on_activity {
                                    on_activity();
                                }
                            }

                            let mut pin_header = "";
                            let mut has_browser_origin = false;
                            for line in &req_str.lines().collect::<Vec<_>>() {
                                if line.trim().is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = line.split_once(':') {
                                    let key = k.trim();
                                    if key.eq_ignore_ascii_case("x-velva-pin") {
                                        pin_header = v.trim();
                                    } else if key.eq_ignore_ascii_case("origin")
                                        || key.eq_ignore_ascii_case("sec-fetch-mode")
                                    {
                                        has_browser_origin = true;
                                    }
                                }
                            }
                            if pin_header.is_empty() {
                                if let Some((_, q)) = raw_path.split_once("pin=") {
                                    pin_header = q.split('&').next().unwrap_or("");
                                }
                            }

                            let body = req_str
                                .split_once("\r\n\r\n")
                                .or_else(|| req_str.split_once("\n\n"))
                                .map(|(_, b)| b)
                                .unwrap_or("");

                            let (status, resp_body) = if has_browser_origin {
                                ("403 Forbidden", r#"{"error":"Cross-origin requests are forbidden"}"#.to_string())
                            } else if method == "GET" && path == "/velva/pair/info" {
                                let info = VelvaPairInfo {
                                    app: "Velva".to_string(),
                                    device_name: dev,
                                    port: local_port,
                                };
                                ("200 OK", serde_json::to_string(&info).unwrap_or_default())
                            } else if method == "GET"
                                && matches!(path, "/velva/playback/state" | "/velva/pair/playback")
                            {
                                let is_known_peer = last_peer_ip_arc
                                    .lock()
                                    .await
                                    .as_deref()
                                    .map(|ip| ip == peer_ip)
                                    .unwrap_or(false);
                                if failed_attempts_arc.load(Ordering::Relaxed) >= 5 && !is_known_peer {
                                    ("429 Too Many Requests", r#"{"error":"Too many failed PIN attempts"}"#.to_string())
                                } else if !is_known_peer && !constant_time_pin_eq(pin_header, &expected_pin) {
                                    if !pin_header.is_empty() {
                                        failed_attempts_arc.fetch_add(1, Ordering::Relaxed);
                                    }
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else {
                                    if constant_time_pin_eq(pin_header, &expected_pin) {
                                        failed_attempts_arc.store(0, Ordering::Relaxed);
                                    }
                                    let mut guard = local_playback_arc.lock().await;
                                    let sanitized = guard.as_ref().map(|state| {
                                        let mut s = state.clone();
                                        s.user_id.clear();
                                        s.track_json = s.track_json.as_deref().map(sanitize_track_json);
                                        s
                                    });
                                    let response = serde_json::to_string(&sanitized).unwrap_or_default();
                                    if let Some(state) = guard.as_mut() {
                                        if state.target_device_id.is_some() {
                                            state.target_device_id = None;
                                            state.is_playing = false;
                                        }
                                    }
                                    ("200 OK", response)
                                }
                            } else if method == "POST" && path == "/velva/pair/auth" {
                                if failed_attempts_arc.load(Ordering::Relaxed) >= 5 {
                                    ("429 Too Many Requests", r#"{"error":"Too many failed PIN attempts"}"#.to_string())
                                } else if !constant_time_pin_eq(pin_header, &expected_pin) {
                                    failed_attempts_arc.fetch_add(1, Ordering::Relaxed);
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else if let Ok(payload) = parse_qr_auth_payload(body) {
                                    failed_attempts_arc.store(0, Ordering::Relaxed);
                                    *last_peer_ip_arc.lock().await = Some(peer_ip.clone());
                                    if let Some(state) = payload.playback_state.clone() {
                                        *playback_arc.lock().await = Some(state);
                                    }
                                    let mut guard = snap_arc.lock().await;
                                    let merged = VelvaSnapshot::merge(guard.clone(), payload.snapshot.clone());
                                    *guard = merged.clone();
                                    drop(guard);

                                    let local_state = local_playback_arc.lock().await.clone();
                                    let mut auth_guard = auth_arc.lock().await;
                                    *auth_guard = Some(VelvaQrAuthPayload {
                                        session: payload.session,
                                        snapshot: merged.clone(),
                                        playback_state: payload.playback_state,
                                        peer_ip: Some(peer_ip.clone()),
                                    });
                                    let resp = VelvaPairSyncResponse {
                                        merged_snapshot: merged,
                                        playback_state: local_state,
                                        peer_ip: Some(peer_ip.clone()),
                                    };
                                    ("200 OK", serde_json::to_string(&resp).unwrap_or_default())
                                } else if let Ok(incoming_snap) = serde_json::from_str::<VelvaSnapshot>(body) {
                                    let playback_state = serde_json::from_str::<serde_json::Value>(body)
                                        .ok()
                                        .and_then(|value| extract_playback_state(&value).ok().flatten());
                                    if let Some(state) = playback_state.clone() {
                                        *playback_arc.lock().await = Some(state);
                                    }
                                    let mut guard = snap_arc.lock().await;
                                    let merged = VelvaSnapshot::merge(guard.clone(), incoming_snap);
                                    *guard = merged.clone();
                                    drop(guard);

                                    let local_state = local_playback_arc.lock().await.clone();
                                    let mut auth_guard = auth_arc.lock().await;
                                    *auth_guard = Some(VelvaQrAuthPayload {
                                        session: None,
                                        snapshot: merged.clone(),
                                        playback_state,
                                        peer_ip: Some(peer_ip.clone()),
                                    });
                                    let resp = VelvaPairSyncResponse {
                                        merged_snapshot: merged,
                                        playback_state: local_state,
                                        peer_ip: Some(peer_ip.clone()),
                                    };
                                    ("200 OK", serde_json::to_string(&resp).unwrap_or_default())
                                } else {
                                    ("400 Bad Request", r#"{"error":"Invalid auth JSON"}"#.to_string())
                                }
                            } else if method == "POST" && path == "/velva/pair/sync" {
                                if failed_attempts_arc.load(Ordering::Relaxed) >= 5 {
                                    ("429 Too Many Requests", r#"{"error":"Too many failed PIN attempts"}"#.to_string())
                                } else if !constant_time_pin_eq(pin_header, &expected_pin) {
                                    failed_attempts_arc.fetch_add(1, Ordering::Relaxed);
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else if let Ok(payload) = parse_qr_auth_payload(body) {
                                    failed_attempts_arc.store(0, Ordering::Relaxed);
                                    *last_peer_ip_arc.lock().await = Some(peer_ip.clone());
                                    let playback_state = payload.playback_state.clone();
                                    if let Some(state) = playback_state.clone() {
                                        *playback_arc.lock().await = Some(state);
                                    }
                                    let mut guard = snap_arc.lock().await;
                                    let merged = VelvaSnapshot::merge(guard.clone(), payload.snapshot);
                                    *guard = merged.clone();
                                    drop(guard);

                                    let local_state = local_playback_arc.lock().await.clone();
                                    let mut auth_guard = auth_arc.lock().await;
                                    *auth_guard = Some(VelvaQrAuthPayload {
                                        session: payload.session,
                                        snapshot: merged.clone(),
                                        playback_state,
                                        peer_ip: Some(peer_ip.clone()),
                                    });
                                    let resp = VelvaPairSyncResponse {
                                        merged_snapshot: merged,
                                        playback_state: local_state,
                                        peer_ip: Some(peer_ip.clone()),
                                    };
                                    ("200 OK", serde_json::to_string(&resp).unwrap_or_default())
                                } else {
                                    ("400 Bad Request", r#"{"error":"Invalid snapshot JSON"}"#.to_string())
                                }
                            } else if method == "POST" && path == "/velva/handoff" {
                                if failed_attempts_arc.load(Ordering::Relaxed) >= 5 {
                                    ("429 Too Many Requests", r#"{"error":"Too many failed PIN attempts"}"#.to_string())
                                } else if !constant_time_pin_eq(pin_header, &expected_pin) {
                                    failed_attempts_arc.fetch_add(1, Ordering::Relaxed);
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else if let Ok(Some(mut state)) =
                                    serde_json::from_str::<serde_json::Value>(body)
                                        .map_err(|error| error.to_string())
                                        .and_then(|value| extract_playback_state(&value))
                                {
                                    failed_attempts_arc.store(0, Ordering::Relaxed);
                                    state.is_playing = true;
                                    state.target_device_id = Some("velva-desktop".to_string());
                                    *last_peer_ip_arc.lock().await = Some(peer_ip.clone());
                                    let mut guard = playback_arc.lock().await;
                                    *guard = Some(state);
                                    ("200 OK", r#"{"ok":true}"#.to_string())
                                } else {
                                    ("400 Bad Request", r#"{"error":"Invalid handoff JSON"}"#.to_string())
                                }
                            } else if method == "POST" && path == "/velva/playback/push" {
                                if failed_attempts_arc.load(Ordering::Relaxed) >= 5 {
                                    ("429 Too Many Requests", r#"{"error":"Too many failed PIN attempts"}"#.to_string())
                                } else if !constant_time_pin_eq(pin_header, &expected_pin) {
                                    failed_attempts_arc.fetch_add(1, Ordering::Relaxed);
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else if let Ok(Some(mut state)) = serde_json::from_str::<serde_json::Value>(body)
                                    .map_err(|error| error.to_string())
                                    .and_then(|value| extract_playback_state(&value))
                                {
                                    failed_attempts_arc.store(0, Ordering::Relaxed);
                                    *last_peer_ip_arc.lock().await = Some(peer_ip.clone());
                                    if state.target_device_id.is_some() {
                                        state.is_playing = true;
                                        state.target_device_id = Some("velva-desktop".to_string());
                                    }
                                    let mut guard = playback_arc.lock().await;
                                    if !should_preserve_pending_transfer(guard.as_ref(), &state) {
                                        *guard = Some(state);
                                    }
                                    ("200 OK", r#"{"ok":true}"#.to_string())
                                } else {
                                    ("400 Bad Request", r#"{"error":"Invalid playback JSON"}"#.to_string())
                                }
                            } else {
                                ("404 Not Found", r#"{"error":"Not found"}"#.to_string())
                            };

                            let http_resp = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                                resp_body.len()
                            );
                            let _ = stream.write_all(http_resp.as_bytes()).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            addr,
            port: local_port,
            pin,
            qr_uri,
            pending_auth,
            pending_playback,
            local_playback,
            last_peer_ip,
            shutdown_tx: Some(tx),
        })
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl VelvaLanSyncServer {
    pub async fn push_playback_to_peer(
        peer_host_port: &str,
        pin: &str,
        state: &VelvaPlaybackState,
    ) -> Result<(), VelvaSyncError> {
        let client = Client::new();
        let url = format!(
            "http://{}/velva/playback/push",
            peer_host_port.trim().trim_start_matches("http://")
        );
        let resp = client
            .post(url)
            .header("X-Velva-Pin", pin.trim())
            .json(state)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(VelvaSyncError::PairingRejected(format!(
                "HTTP {status}: {text}"
            )));
        }

        Ok(())
    }
}

pub async fn pair_and_sync_with_peer(
    peer_host_port: &str,
    pin: &str,
    local_snapshot: &VelvaSnapshot,
) -> Result<VelvaSnapshot, VelvaSyncError> {
    let client = Client::new();
    let url = format!(
        "http://{}/velva/pair/sync",
        peer_host_port.trim().trim_start_matches("http://")
    );
    let resp = client
        .post(&url)
        .header("X-Velva-Pin", pin.trim())
        .json(local_snapshot)
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(VelvaSyncError::PairingRejected(format!(
            "HTTP {status}: {text}"
        )));
    }

    let parsed = resp.json::<VelvaPairSyncResponse>().await?;
    Ok(parsed.merged_snapshot)
}

#[cfg(test)]
mod tests {
    use super::{
        extract_playback_state, parse_qr_auth_payload, read_full_http_request,
        should_preserve_pending_transfer,
    };
    use crate::models::VelvaPlaybackState;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn qr_auth_payload_accepts_empty_session_and_epoch_timestamps() {
        let payload = parse_qr_auth_payload(
            r#"{"session":null,"snapshot":{"updatedAt":1700000000000,"playlists":[{"id":"p","name":"Playlist","createdAt":1700000000000,"updatedAt":1700000001000}]}}"#,
        )
        .expect("valid QR auth payload");

        assert!(payload.session.is_none());
        assert_eq!(
            payload.snapshot.updated_at.timestamp_millis(),
            1_700_000_000_000
        );
        assert_eq!(
            payload.snapshot.playlists[0].created_at.timestamp_millis(),
            1_700_000_000_000
        );
    }

    #[test]
    fn qr_auth_payload_accepts_snake_case_session_and_root_snapshot() {
        let payload = parse_qr_auth_payload(
            r#"{"session":{"access_token":"access","refresh_token":"refresh","user_id":"user"},"favorites":[],"playlists":[]}"#,
        )
        .expect("valid QR auth payload");

        let session = payload.session.expect("non-empty session");
        assert_eq!(session.access_token, "access");
        assert_eq!(session.refresh_token.as_deref(), Some("refresh"));
        assert_eq!(session.user_id, "user");
        assert!(payload.snapshot.favorites.is_empty());
    }

    #[test]
    fn qr_auth_payload_reads_camel_case_mobile_playback_state() {
        let payload = parse_qr_auth_payload(
            r#"{"session":{"accessToken":"","refreshToken":"","userId":""},"playbackState":{"userId":"user","deviceId":"velva-harmonyos-lan","deviceName":"Velva HarmonyOS","trackJson":"{\"id\":\"track\"}","positionMs":1200,"isPlaying":true,"speed":1.0,"updatedAt":1700000000000}}"#,
        )
        .expect("valid mobile playback payload");

        assert!(payload.session.is_none());
        let playback = payload.playback_state.expect("playback state");
        assert_eq!(playback.device_id, "velva-harmonyos-lan");
        assert!(playback.is_playing);
        assert_eq!(playback.updated_at.timestamp_millis(), 1_700_000_000_000);
    }

    #[test]
    fn track_wrapper_becomes_a_direct_desktop_handoff() {
        let value = serde_json::json!({
            "track": {"id": "track-1", "title": "Track"},
            "deviceId": "velva-harmonyos-lan"
        });
        let state = extract_playback_state(&value)
            .expect("valid playback wrapper")
            .expect("playback state");

        assert!(state.is_playing);
        assert_eq!(state.target_device_id.as_deref(), Some("velva-desktop"));
        assert!(state.track_json.as_deref().unwrap().contains("track-1"));
    }

    #[test]
    fn pause_packet_does_not_replace_pending_transfer() {
        let pending = VelvaPlaybackState {
            user_id: String::new(),
            device_id: String::new(),
            device_name: String::new(),
            track_json: None,
            position_ms: 0,
            is_playing: true,
            speed: 1.0,
            queue: Vec::new(),
            queue_index: 0,
            target_device_id: Some("velva-desktop".to_string()),
            updated_at: chrono::Utc::now(),
        };
        let mut incoming = pending.clone();
        incoming.is_playing = false;
        incoming.target_device_id = None;
        assert!(should_preserve_pending_transfer(Some(&pending), &incoming));
        assert!(!should_preserve_pending_transfer(Some(&pending), &pending));
        assert!(!should_preserve_pending_transfer(None, &incoming));
    }

    #[tokio::test]
    async fn http_reader_waits_for_the_complete_content_length_body() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind test listener");
        let addr = listener.local_addr().expect("listener address");
        let body = r#"{"ok":"complete"}"#;
        let client = tokio::spawn(async move {
            let mut stream = tokio::net::TcpStream::connect(addr)
                .await
                .expect("connect test server");
            let headers = format!(
                "POST /auth HTTP/1.1\r\ncontent-length: {}\r\n\r\n",
                body.len()
            );
            stream
                .write_all(format!("{headers}{{\"ok\":").as_bytes())
                .await
                .expect("write partial body");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            stream
                .write_all(b"\"complete\"}")
                .await
                .expect("write remaining body");
        });

        let (mut stream, _) = listener.accept().await.expect("accept client");
        let request = read_full_http_request(&mut stream)
            .await
            .expect("complete request");
        client.await.expect("client task");
        assert!(request.ends_with(body));
    }
}
