use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rand::Rng;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VelvaQrAuthPayload {
    pub session: Option<VelvaSession>,
    pub snapshot: VelvaSnapshot,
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
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl VelvaLanSyncServer {
    /// Starts a lightweight local Wi-Fi pairing & QR Auth HTTP server on `0.0.0.0:port`.
    pub async fn start(
        port: u16,
        device_name: String,
        pin: String,
        shared_snapshot: Arc<Mutex<VelvaSnapshot>>,
    ) -> Result<Self, VelvaSyncError> {
        let listener = TcpListener::bind(("0.0.0.0", port)).await?;
        let local_port = listener.local_addr()?.port();
        let lan_ip = detect_local_lan_ip();
        let addr = format!("{lan_ip}:{local_port}");
        let qr_uri = format!("velva://auth?host={lan_ip}:{local_port}&pin={pin}");
        let pending_auth: Arc<Mutex<Option<VelvaQrAuthPayload>>> = Arc::new(Mutex::new(None));
        let pending_auth_clone = Arc::clone(&pending_auth);
        let pending_playback: Arc<Mutex<Option<VelvaPlaybackState>>> =
            Arc::new(Mutex::new(None));
        let pending_playback_clone = Arc::clone(&pending_playback);
        let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();

        let pin_clone = pin.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accept_res = listener.accept() => {
                        let Ok((mut stream, _)) = accept_res else {
                            continue;
                        };
                        let dev = device_name.clone();
                        let expected_pin = pin_clone.clone();
                        let snap_arc = Arc::clone(&shared_snapshot);
                        let auth_arc = Arc::clone(&pending_auth_clone);
                        let playback_arc = Arc::clone(&pending_playback_clone);

                        tokio::spawn(async move {
                            let mut buf = vec![0_u8; 512 * 1024];
                            let Ok(n) = stream.read(&mut buf).await else {
                                return;
                            };
                            if n == 0 {
                                return;
                            }
                            let req_str = String::from_utf8_lossy(&buf[..n]);
                            let mut lines = req_str.lines();
                            let first_line = lines.next().unwrap_or("");
                            let parts: Vec<&str> = first_line.split_whitespace().collect();
                            let method = parts.first().copied().unwrap_or("");
                            let raw_path = parts.get(1).copied().unwrap_or("");
                            let path = raw_path.split('?').next().unwrap_or(raw_path);

                            let mut pin_header = "";
                            for line in &req_str.lines().collect::<Vec<_>>() {
                                if line.trim().is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("x-velva-pin") {
                                        pin_header = v.trim();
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

                            let (status, resp_body) = if method == "GET" && path == "/velva/pair/info" {
                                let info = VelvaPairInfo {
                                    app: "Velva".to_string(),
                                    device_name: dev,
                                    port: local_port,
                                };
                                ("200 OK", serde_json::to_string(&info).unwrap_or_default())
                            } else if method == "POST" && path == "/velva/pair/auth" {
                                if pin_header != expected_pin {
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else if let Ok(payload) = serde_json::from_str::<VelvaQrAuthPayload>(body) {
                                    let mut guard = snap_arc.lock().await;
                                    let merged = VelvaSnapshot::merge(guard.clone(), payload.snapshot.clone());
                                    *guard = merged.clone();
                                    drop(guard);

                                    let mut auth_guard = auth_arc.lock().await;
                                    *auth_guard = Some(VelvaQrAuthPayload {
                                        session: payload.session,
                                        snapshot: merged.clone(),
                                    });
                                    let resp = VelvaPairSyncResponse {
                                        merged_snapshot: merged,
                                    };
                                    ("200 OK", serde_json::to_string(&resp).unwrap_or_default())
                                } else if let Ok(incoming_snap) = serde_json::from_str::<VelvaSnapshot>(body) {
                                    let mut guard = snap_arc.lock().await;
                                    let merged = VelvaSnapshot::merge(guard.clone(), incoming_snap);
                                    *guard = merged.clone();
                                    drop(guard);

                                    let mut auth_guard = auth_arc.lock().await;
                                    *auth_guard = Some(VelvaQrAuthPayload {
                                        session: None,
                                        snapshot: merged.clone(),
                                    });
                                    let resp = VelvaPairSyncResponse {
                                        merged_snapshot: merged,
                                    };
                                    ("200 OK", serde_json::to_string(&resp).unwrap_or_default())
                                } else {
                                    ("400 Bad Request", r#"{"error":"Invalid auth JSON"}"#.to_string())
                                }
                            } else if method == "POST" && path == "/velva/pair/sync" {
                                if pin_header != expected_pin {
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else if let Ok(incoming) = serde_json::from_str::<VelvaSnapshot>(body) {
                                    let mut guard = snap_arc.lock().await;
                                    let merged = VelvaSnapshot::merge(guard.clone(), incoming);
                                    *guard = merged.clone();
                                    drop(guard);

                                    let mut auth_guard = auth_arc.lock().await;
                                    *auth_guard = Some(VelvaQrAuthPayload {
                                        session: None,
                                        snapshot: merged.clone(),
                                    });
                                    let resp = VelvaPairSyncResponse {
                                        merged_snapshot: merged,
                                    };
                                    ("200 OK", serde_json::to_string(&resp).unwrap_or_default())
                                } else {
                                    ("400 Bad Request", r#"{"error":"Invalid snapshot JSON"}"#.to_string())
                                }
                            } else if method == "POST" && path == "/velva/playback/push" {
                                if pin_header != expected_pin {
                                    ("401 Unauthorized", r#"{"error":"Invalid pairing PIN"}"#.to_string())
                                } else if let Ok(state) = serde_json::from_str::<VelvaPlaybackState>(body) {
                                    let mut guard = playback_arc.lock().await;
                                    *guard = Some(state);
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
