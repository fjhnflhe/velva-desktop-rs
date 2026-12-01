use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VelvaTrackArtist {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browse_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VelvaTrackAlbum {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VelvaCover {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub small: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub medium: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub large: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "dominantColor"
    )]
    pub dominant_color: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VelvaAudioVariant {
    Stream,
    Offline,
    Lossless,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum VelvaAudioQuality {
    Standard,
    #[default]
    High,
    Lossless,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct VelvaTrack {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub artists: Vec<VelvaTrackArtist>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<VelvaTrackAlbum>,
    #[serde(default, rename = "durationMs")]
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<VelvaCover>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "audioVariant"
    )]
    pub audio_variant: Option<VelvaAudioVariant>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "streamUrl")]
    pub stream_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "isLiked")]
    pub is_liked: Option<bool>,
}

impl VelvaTrack {
    pub fn primary_artist_name(&self) -> &str {
        self.artists
            .first()
            .map(|a| a.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown Artist")
    }

    pub fn primary_artist_id(&self) -> &str {
        self.artists.first().map(|a| a.id.as_str()).unwrap_or("")
    }

    pub fn best_cover_url(&self) -> Option<&str> {
        let cover = self.cover.as_ref()?;
        cover
            .large
            .as_deref()
            .or(cover.medium.as_deref())
            .or(cover.small.as_deref())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum VelvaPlaybackStatus {
    #[default]
    Idle,
    Loading,
    Playing,
    Paused,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum VelvaRepeatMode {
    #[default]
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VelvaWordData {
    #[serde(rename = "timeMs")]
    pub time_ms: u64,
    #[serde(rename = "endMs")]
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VelvaSyncedLine {
    #[serde(rename = "timeMs")]
    pub time_ms: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "durationMs"
    )]
    pub duration_ms: Option<u64>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Vec<VelvaWordData>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VelvaLyricsSyncLevel {
    #[default]
    Plain,
    LineLevel,
    WordLevel,
    SyllableLevel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VelvaParsedLyrics {
    #[serde(rename = "syncedLines")]
    pub synced_lines: Vec<VelvaSyncedLine>,
    #[serde(rename = "plainLyrics")]
    pub plain_lyrics: Option<String>,
    #[serde(rename = "syncLevel")]
    pub sync_level: VelvaLyricsSyncLevel,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct VelvaPlaylistDetail {
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "coverUrl")]
    pub cover_url: Option<String>,
    pub tracks: Vec<VelvaTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VelvaPlaylist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, rename = "coverUri")]
    pub cover_uri: String,
    #[serde(default, rename = "trackIds")]
    pub track_ids: Vec<String>,
    #[serde(default, rename = "trackCount")]
    pub track_count: usize,
    #[serde(default = "Utc::now", rename = "createdAt")]
    pub created_at: DateTime<Utc>,
    #[serde(default = "Utc::now", rename = "updatedAt")]
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VelvaPlayEventRecord {
    #[serde(rename = "trackId")]
    pub track_id: String,
    #[serde(rename = "artistId")]
    pub artist_id: String,
    #[serde(rename = "artistName")]
    pub artist_name: String,
    #[serde(rename = "completionRatio")]
    pub completion_ratio: f64,
    pub liked: bool,
    #[serde(rename = "playlistAdded")]
    pub playlist_added: bool,
    pub skipped: bool,
    pub timestamp: i64,
    #[serde(rename = "timeSlot")]
    pub time_slot: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VelvaArtistTransition {
    #[serde(default, rename = "fromArtistId", alias = "from_artist_id")]
    pub from_artist_id: String,
    #[serde(default, rename = "toArtistId", alias = "to_artist_id")]
    pub to_artist_id: String,
    #[serde(default)]
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VelvaArtistAlbumItem {
    pub id: String,
    pub title: String,
    pub year: String,
    #[serde(rename = "coverUrl")]
    pub cover_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "browseId")]
    pub browse_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VelvaRelatedArtistItem {
    pub id: String,
    pub name: String,
    #[serde(rename = "avatarUrl")]
    pub avatar_url: String,
    pub subscribers: String,
    #[serde(rename = "browseId")]
    pub browse_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct VelvaArtistProfile {
    pub id: String,
    pub name: String,
    #[serde(rename = "browseId")]
    pub browse_id: String,
    #[serde(rename = "avatarUrl")]
    pub avatar_url: String,
    #[serde(rename = "bannerUrl")]
    pub banner_url: String,
    pub subscribers: String,
    pub description: String,
    #[serde(rename = "topTracks")]
    pub top_tracks: Vec<VelvaTrack>,
    pub albums: Vec<VelvaArtistAlbumItem>,
    #[serde(rename = "relatedArtists")]
    pub related_artists: Vec<VelvaRelatedArtistItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct VelvaRecommendationBundle {
    #[serde(rename = "forYou")]
    pub for_you: Vec<VelvaTrack>,
    #[serde(rename = "becauseArtistName")]
    pub because_artist_name: String,
    #[serde(rename = "becauseArtistBrowseId")]
    pub because_artist_browse_id: String,
    #[serde(rename = "becauseArtistTracks")]
    pub because_artist_tracks: Vec<VelvaTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VelvaTrackMix {
    pub from_track_id: String,
    pub to_track_id: String,
    pub overlap_secs: f32,
    pub entry_offset_ms: i64,
    pub volume_mode: String,
    pub eq_mode: String,
    pub effect_mode: String,
    pub preset: String,
}

impl Default for VelvaTrackMix {
    fn default() -> Self {
        Self {
            from_track_id: String::new(),
            to_track_id: String::new(),
            overlap_secs: 4.0,
            entry_offset_ms: 0,
            volume_mode: "Overlap".to_string(),
            eq_mode: "Flat".to_string(),
            effect_mode: "None".to_string(),
            preset: "Auto".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VelvaSnapshot {
    #[serde(default)]
    pub favorites: Vec<VelvaTrack>,
    #[serde(default)]
    pub playlists: Vec<VelvaPlaylist>,
    #[serde(default)]
    pub history: Vec<VelvaPlayEventRecord>,
    #[serde(default)]
    pub transitions: Vec<VelvaArtistTransition>,
    #[serde(default, rename = "trackMixes")]
    pub track_mixes: Vec<VelvaTrackMix>,
    #[serde(default, rename = "tasteProfile")]
    pub taste_profile: HashMap<String, f64>,
    #[serde(default = "Utc::now", rename = "updatedAt")]
    pub updated_at: DateTime<Utc>,
}

impl Default for VelvaSnapshot {
    fn default() -> Self {
        Self {
            favorites: Vec::new(),
            playlists: Vec::new(),
            history: Vec::new(),
            transitions: Vec::new(),
            track_mixes: Vec::new(),
            taste_profile: HashMap::new(),
            updated_at: Utc::now(),
        }
    }
}

impl VelvaSnapshot {
    /// Fusión inteligente sin pérdida (set-union por ID) entre dispositivos.
    pub fn merge(local: VelvaSnapshot, remote: VelvaSnapshot) -> VelvaSnapshot {
        let updated_at = local.updated_at.max(remote.updated_at);
        let (newer, older) = if remote.updated_at >= local.updated_at {
            (remote, local)
        } else {
            (local, remote)
        };

        let mut track_mix_map = HashMap::new();
        for mix in newer.track_mixes.iter().chain(older.track_mixes.iter()) {
            if !mix.from_track_id.is_empty() && !mix.to_track_id.is_empty() {
                track_mix_map
                    .entry((mix.from_track_id.clone(), mix.to_track_id.clone()))
                    .or_insert_with(|| mix.clone());
            }
        }
        let mut track_mixes: Vec<_> = track_mix_map.into_values().collect();
        track_mixes.sort_by(|a, b| {
            (&a.from_track_id, &a.to_track_id).cmp(&(&b.from_track_id, &b.to_track_id))
        });
        track_mixes.truncate(200);

        // 1. Favoritos: unión deduplicada preservando el orden del más reciente
        let mut fav_seen = HashSet::new();
        let mut favorites = Vec::with_capacity(newer.favorites.len() + older.favorites.len());
        for t in newer
            .favorites
            .into_iter()
            .chain(older.favorites.into_iter())
        {
            if !t.id.is_empty() && fav_seen.insert(t.id.clone()) {
                favorites.push(t);
            }
        }
        favorites.truncate(300);

        // 2. Playlists: unión por ID conservando metadatos del más reciente y uniendo track_ids
        let mut pl_map: HashMap<String, VelvaPlaylist> = HashMap::new();
        let mut pl_order: Vec<String> = Vec::new();
        for pl in newer.playlists {
            if !pl.id.is_empty() {
                pl_order.push(pl.id.clone());
                pl_map.insert(pl.id.clone(), pl);
            }
        }
        for old_pl in older.playlists {
            if old_pl.id.is_empty() {
                continue;
            }
            if let Some(existing) = pl_map.get_mut(&old_pl.id) {
                let mut seen: HashSet<String> = existing.track_ids.iter().cloned().collect();
                for tid in old_pl.track_ids {
                    if existing.track_ids.len() >= 2000 {
                        break;
                    }
                    if seen.insert(tid.clone()) {
                        existing.track_ids.push(tid);
                    }
                }
                existing.track_ids.truncate(2000);
                existing.track_count = existing.track_ids.len().max(existing.track_count);
            } else {
                let mut pl = old_pl;
                pl.track_ids.truncate(2000);
                pl_order.push(pl.id.clone());
                pl_map.insert(pl.id.clone(), pl);
            }
        }
        let playlists = pl_order
            .into_iter()
            .filter_map(|id| pl_map.remove(&id))
            .take(80)
            .collect();

        // 3. Historial: unión deduplicada por (track_id, timestamp), ordenado de más reciente a más antiguo
        let mut hist_seen = HashSet::new();
        let mut history = Vec::with_capacity(newer.history.len() + older.history.len());
        for ev in newer.history.into_iter().chain(older.history.into_iter()) {
            if !ev.track_id.is_empty() && hist_seen.insert((ev.track_id.clone(), ev.timestamp)) {
                history.push(ev);
            }
        }
        history.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
        history.truncate(300);

        // 4. Transiciones de Markov: conserva el máximo conteo por arista
        let mut trans_map: HashMap<(String, String), u64> = HashMap::new();
        for tr in newer
            .transitions
            .into_iter()
            .chain(older.transitions.into_iter())
        {
            if !tr.from_artist_id.is_empty() && !tr.to_artist_id.is_empty() && tr.count > 0 {
                trans_map
                    .entry((tr.from_artist_id, tr.to_artist_id))
                    .and_modify(|c| *c = (*c).max(tr.count))
                    .or_insert(tr.count);
            }
        }
        let mut transitions: Vec<VelvaArtistTransition> = trans_map
            .into_iter()
            .map(
                |((from_artist_id, to_artist_id), count)| VelvaArtistTransition {
                    from_artist_id,
                    to_artist_id,
                    count,
                },
            )
            .collect();
        transitions.sort_by(|a, b| b.count.cmp(&a.count));
        transitions.truncate(200);

        // 5. Taste profile: prioriza el más reciente
        let mut taste_profile = older.taste_profile;
        for (k, v) in newer.taste_profile {
            taste_profile.insert(k, v);
        }
        if taste_profile.len() > 500 {
            let mut entries: Vec<(String, f64)> = taste_profile.into_iter().collect();
            entries.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            entries.truncate(500);
            taste_profile = entries.into_iter().collect();
        }

        VelvaSnapshot {
            favorites,
            playlists,
            history,
            transitions,
            track_mixes,
            taste_profile,
            updated_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VelvaSession {
    #[serde(default, rename = "accessToken", alias = "access_token")]
    pub access_token: String,
    #[serde(default, rename = "refreshToken", alias = "refresh_token")]
    pub refresh_token: Option<String>,
    #[serde(default, rename = "userId", alias = "user_id")]
    pub user_id: String,
    #[serde(default)]
    pub email: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VelvaPlaybackState {
    pub user_id: String,
    pub device_id: String,
    pub device_name: String,
    pub track_json: Option<String>,
    pub position_ms: u64,
    pub is_playing: bool,
    pub speed: f32,
    #[serde(default)]
    pub queue: Vec<VelvaTrack>,
    #[serde(default)]
    pub queue_index: usize,
    #[serde(default)]
    pub target_device_id: Option<String>,
    pub updated_at: DateTime<Utc>,
}
