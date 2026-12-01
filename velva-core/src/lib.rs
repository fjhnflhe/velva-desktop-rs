pub mod audio;
pub mod catalog;
pub mod intelligence;
pub mod lyrics;
pub mod models;
pub mod supabase;
pub mod sync;

pub use audio::{
    snap_playback_speed, VelvaAudioEngine, VelvaAudioError, VelvaEqPreset, VelvaMixCurve,
    SUPPORTED_PLAYBACK_SPEEDS, VELVA_EQ_BAND_FREQS, VELVA_EQ_BAND_LABELS,
};
pub use catalog::{
    VelvaCatalogClient, VelvaCatalogError, VelvaResolvedStream, VelvaStreamSource,
};
pub use intelligence::{
    normalize_track_title, VelvaRecommendationEngine, VelvaSeedArtist, VelvaTasteProfile,
    VELVA_TASTE_LAMBDA,
};
pub use lyrics::{VelvaLyricsEngine, VelvaLyricsFrameState};
pub use models::{
    VelvaArtistAlbumItem, VelvaArtistProfile, VelvaArtistTransition, VelvaAudioQuality,
    VelvaAudioVariant, VelvaCover, VelvaLyricsSyncLevel, VelvaParsedLyrics, VelvaPlayEventRecord,
    VelvaPlaybackState, VelvaPlaybackStatus, VelvaPlaylist, VelvaPlaylistDetail,
    VelvaRecommendationBundle, VelvaRelatedArtistItem, VelvaRepeatMode, VelvaSession,
    VelvaSnapshot, VelvaSyncedLine, VelvaTrack, VelvaTrackAlbum, VelvaTrackArtist, VelvaWordData,
};
pub use supabase::{
    VelvaSupabaseClient, VelvaSupabaseError, VelvaUser, VELVA_MAX_SNAPSHOT_BYTES,
    VELVA_SUPABASE_KEY, VELVA_SUPABASE_URL,
};
pub use sync::{
    detect_local_lan_ip, generate_device_id, generate_pairing_pin, pair_and_sync_with_peer,
    VelvaArchive, VelvaLanSyncServer, VelvaPairInfo, VelvaPairSyncResponse, VelvaQrAuthPayload,
    VelvaSyncError, VELVA_ARCHIVE_VERSION,
};
