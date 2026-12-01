use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::models::{VelvaPlaybackState, VelvaSession, VelvaSnapshot};

pub const VELVA_SUPABASE_URL: &str = "https://bdzttfbnhpuqmshnijov.supabase.co";
pub const VELVA_SUPABASE_KEY: &str = "sb_publishable_R3HdjD1P2qi7gJxEUpCwQQ_J-4MvawZ";
pub const VELVA_MAX_SNAPSHOT_BYTES: usize = 100 * 1024;

#[derive(Debug, Error)]
pub enum VelvaSupabaseError {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("API error ({status}): {message}")]
    Api { status: u16, message: String },
    #[error("Missing session data in auth response")]
    MissingSession,
    #[error("Sync payload exceeds 100KB limit ({0} bytes)")]
    PayloadTooLarge(usize),
}

#[derive(Debug, Clone, Deserialize)]
pub struct VelvaUser {
    pub id: String,
    pub email: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AuthResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    user: Option<VelvaUser>,
}

#[derive(Debug, Serialize, Deserialize)]
struct SnapshotRow {
    user_id: String,
    snapshot: VelvaSnapshot,
    updated_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct VelvaSupabaseClient {
    http: Client,
    base_url: String,
    api_key: String,
}

impl Default for VelvaSupabaseClient {
    fn default() -> Self {
        Self::new(VELVA_SUPABASE_URL, VELVA_SUPABASE_KEY)
    }
}

impl VelvaSupabaseClient {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let http = Client::builder()
            .connect_timeout(std::time::Duration::from_secs(8))
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| Client::new());
        let resolved_url = std::env::var("VELVA_SUPABASE_URL")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| base_url.into());
        let resolved_key = std::env::var("VELVA_SUPABASE_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| api_key.into());
        Self {
            http,
            base_url: resolved_url.trim_end_matches('/').to_string(),
            api_key: resolved_key,
        }
    }

    pub async fn sign_in(
        &self,
        email: &str,
        password: &str,
    ) -> Result<VelvaSession, VelvaSupabaseError> {
        let url = format!("{}/auth/v1/token?grant_type=password", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header("apikey", &self.api_key)
            .json(&serde_json::json!({ "email": email, "password": password }))
            .send()
            .await?;

        Self::parse_auth_response(resp).await
    }

    pub async fn sign_up(
        &self,
        email: &str,
        password: &str,
    ) -> Result<VelvaSession, VelvaSupabaseError> {
        let url = format!("{}/auth/v1/signup", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header("apikey", &self.api_key)
            .json(&serde_json::json!({ "email": email, "password": password }))
            .send()
            .await?;

        Self::parse_auth_response(resp).await
    }

    pub async fn get_user(&self, access_token: &str) -> Result<VelvaUser, VelvaSupabaseError> {
        let url = format!("{}/auth/v1/user", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("apikey", &self.api_key)
            .bearer_auth(access_token)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let message = resp.text().await.unwrap_or_default();
            return Err(VelvaSupabaseError::Api { status, message });
        }

        Ok(resp.json::<VelvaUser>().await?)
    }

    pub async fn pull_snapshot(
        &self,
        session: &VelvaSession,
    ) -> Result<Option<VelvaSnapshot>, VelvaSupabaseError> {
        let encoded_user_id = urlencoding::encode(&session.user_id);
        let url = format!(
            "{}/rest/v1/user_sync_snapshots?user_id=eq.{}&select=user_id,snapshot,updated_at",
            self.base_url, encoded_user_id
        );
        let resp = self
            .http
            .get(&url)
            .header("apikey", &self.api_key)
            .bearer_auth(&session.access_token)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let message = resp.text().await.unwrap_or_default();
            return Err(VelvaSupabaseError::Api { status, message });
        }

        let mut rows = resp.json::<Vec<SnapshotRow>>().await?;
        Ok(rows.pop().map(|r| r.snapshot))
    }

    pub async fn push_snapshot(
        &self,
        session: &VelvaSession,
        snapshot: &VelvaSnapshot,
    ) -> Result<(), VelvaSupabaseError> {
        let compact = Self::enforce_size_limit(snapshot);
        let url = format!("{}/rest/v1/user_sync_snapshots", self.base_url);
        let row = SnapshotRow {
            user_id: session.user_id.clone(),
            snapshot: compact.clone(),
            updated_at: compact.updated_at,
        };

        let serialized = serde_json::to_string(&row).unwrap_or_default();
        if serialized.len() > VELVA_MAX_SNAPSHOT_BYTES {
            return Err(VelvaSupabaseError::PayloadTooLarge(serialized.len()));
        }

        let resp = self
            .http
            .post(&url)
            .header("apikey", &self.api_key)
            .bearer_auth(&session.access_token)
            .header("Prefer", "resolution=merge-duplicates")
            .json(&row)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let message = resp.text().await.unwrap_or_default();
            return Err(VelvaSupabaseError::Api { status, message });
        }

        Ok(())
    }

    pub async fn pull_playback_state(
        &self,
        session: &VelvaSession,
    ) -> Result<Option<VelvaPlaybackState>, VelvaSupabaseError> {
        let encoded_user_id = urlencoding::encode(&session.user_id);
        let url = format!(
            "{}/rest/v1/user_playback_state?user_id=eq.{}&select=user_id,device_id,device_name,track_json,position_ms,is_playing,speed,queue,queue_index,target_device_id,updated_at&order=updated_at.desc&limit=1",
            self.base_url, encoded_user_id
        );
        let resp = self
            .http
            .get(&url)
            .header("apikey", &self.api_key)
            .bearer_auth(&session.access_token)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let message = resp.text().await.unwrap_or_default();
            return Err(VelvaSupabaseError::Api { status, message });
        }

        let mut rows = resp.json::<Vec<VelvaPlaybackState>>().await?;
        Ok(rows.pop())
    }

    pub async fn push_playback_state(
        &self,
        session: &VelvaSession,
        state: &VelvaPlaybackState,
    ) -> Result<(), VelvaSupabaseError> {
        let url = format!("{}/rest/v1/user_playback_state", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header("apikey", &self.api_key)
            .bearer_auth(&session.access_token)
            .header("Prefer", "resolution=merge-duplicates")
            .json(state)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let message = resp.text().await.unwrap_or_default();
            return Err(VelvaSupabaseError::Api { status, message });
        }

        Ok(())
    }

    async fn parse_auth_response(
        resp: reqwest::Response,
    ) -> Result<VelvaSession, VelvaSupabaseError> {
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let message = resp.text().await.unwrap_or_default();
            return Err(VelvaSupabaseError::Api { status, message });
        }

        let body = resp.json::<AuthResponse>().await?;
        let access_token = body
            .access_token
            .ok_or(VelvaSupabaseError::MissingSession)?;
        let user = body.user.ok_or(VelvaSupabaseError::MissingSession)?;

        Ok(VelvaSession {
            access_token,
            refresh_token: body.refresh_token,
            user_id: user.id,
            email: user.email,
        })
    }

    fn enforce_size_limit(snapshot: &VelvaSnapshot) -> VelvaSnapshot {
        let mut taste_profile = snapshot.taste_profile.clone();
        if taste_profile.len() > 200 {
            let mut entries: Vec<(String, f64)> = taste_profile.into_iter().collect();
            entries.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            entries.truncate(200);
            taste_profile = entries.into_iter().collect();
        }
        let mut trimmed = VelvaSnapshot {
            favorites: snapshot.favorites.iter().take(200).cloned().collect(),
            playlists: snapshot.playlists.iter().take(50).cloned().collect(),
            history: snapshot.history.iter().take(100).cloned().collect(),
            transitions: snapshot.transitions.iter().take(100).cloned().collect(),
            track_mixes: snapshot.track_mixes.iter().take(100).cloned().collect(),
            taste_profile,
            updated_at: snapshot.updated_at,
        };
        let mut size = serde_json::to_string(&trimmed)
            .map(|s| s.len())
            .unwrap_or(0);
        while size > VELVA_MAX_SNAPSHOT_BYTES && !trimmed.history.is_empty() {
            let half = trimmed.history.len() / 2;
            trimmed.history.truncate(half);
            size = serde_json::to_string(&trimmed)
                .map(|s| s.len())
                .unwrap_or(0);
        }
        while size > VELVA_MAX_SNAPSHOT_BYTES && !trimmed.playlists.is_empty() {
            let half = trimmed.playlists.len() / 2;
            trimmed.playlists.truncate(half);
            size = serde_json::to_string(&trimmed)
                .map(|s| s.len())
                .unwrap_or(0);
        }
        while size > VELVA_MAX_SNAPSHOT_BYTES && !trimmed.favorites.is_empty() {
            let half = trimmed.favorites.len() / 2;
            trimmed.favorites.truncate(half);
            size = serde_json::to_string(&trimmed)
                .map(|s| s.len())
                .unwrap_or(0);
        }
        trimmed
    }
}
