#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod icons;
mod media;
mod player_ui;
mod theme;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Local, Timelike, Utc};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke,
    TextureHandle, Ui, Vec2,
};
use tokio::sync::Mutex as AsyncMutex;
use velva_core::models::VelvaTrackMix;
use velva_core::{
    generate_pairing_pin, pair_and_sync_with_peer, VelvaArchive, VelvaArtistProfile,
    VelvaArtistTransition, VelvaAudioEngine, VelvaAudioQuality, VelvaCatalogClient, VelvaEqPreset,
    VelvaLanSyncServer, VelvaLyricsEngine, VelvaMixCurve, VelvaParsedLyrics, VelvaPlayEventRecord,
    VelvaPlaybackState, VelvaPlaybackStatus, VelvaPlaylist, VelvaPlaylistDetail,
    VelvaQrAuthPayload, VelvaRecommendationBundle, VelvaRecommendationEngine,
    VelvaRelatedArtistItem, VelvaRepeatMode, VelvaSession, VelvaSnapshot, VelvaSupabaseClient,
    VelvaTrack, VelvaTrackArtist, VELVA_EQ_BAND_LABELS,
};

use crate::config::{AccentTintMode, VelvaDesktopConfig, VelvaFontFamily, VelvaHomeCache};
use crate::icons::{paint_icon, VelvaIcon};
use crate::media::{load_velva_logo_texture, load_velva_window_icon, VelvaMediaCache};
use crate::player_ui::{
    format_duration, render_fullscreen_player, render_mini_player_dock, PlayerAction, PlayerUiState,
};
use crate::theme::{Spring1D, VelvaTheme};

fn ease_out_cubic_bezier(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(4)
}

fn current_time_slot() -> u8 {
    let hour = Local::now().hour();
    if (5..=11).contains(&hour) {
        0
    } else if (12..=17).contains(&hour) {
        1
    } else {
        2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Home,
    Search,
    Library,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibrarySection {
    Favorites,
    Playlists,
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncModalTab {
    Supabase,
    WifiPin,
    Archive,
}

#[derive(Debug, Clone)]
enum DrilldownPage {
    Artist(VelvaArtistProfile),
    Playlist(VelvaPlaylistDetail),
}

struct HomeMixDef {
    number: u8,
    title: &'static str,
    subtitle: &'static str,
    query: Option<&'static str>,
    tint: Color32,
}

// Colores exactos de mixes en Index.ets (HarmonyOS)
const HOME_MIXES: [HomeMixDef; 5] = [
    HomeMixDef {
        number: 1,
        title: "Tendencias",
        subtitle: "Lo más escuchado ahora",
        query: None,
        tint: Color32::from_rgb(48, 56, 92),
    },
    HomeMixDef {
        number: 2,
        title: "Top Global",
        subtitle: "Éxitos alrededor del mundo",
        query: Some("Global Top Hits 2026"),
        tint: Color32::from_rgb(32, 74, 72),
    },
    HomeMixDef {
        number: 3,
        title: "Electrónica",
        subtitle: "Synth, house y club",
        query: Some("Electronic Dance House"),
        tint: Color32::from_rgb(76, 46, 112),
    },
    HomeMixDef {
        number: 4,
        title: "Lofi",
        subtitle: "Beats para concentrarte",
        query: Some("Lofi Chill Beats"),
        tint: Color32::from_rgb(92, 62, 38),
    },
    HomeMixDef {
        number: 5,
        title: "Favoritos",
        subtitle: "Tus temas guardados",
        query: None,
        tint: Color32::from_rgb(104, 34, 58),
    },
];

#[derive(Clone, Default)]
pub struct BgQueueState {
    pub queue: Vec<VelvaTrack>,
    pub queue_index: usize,
    pub is_shuffle: bool,
    pub repeat_mode: VelvaRepeatMode,
    pub audio_quality: VelvaAudioQuality,
    pub next_shuffle_idx: Option<usize>,
}

#[derive(Clone)]
struct RepaintSender {
    tx: Sender<VelvaAppEvent>,
    ctx: egui::Context,
}

impl RepaintSender {
    fn send(&self, msg: VelvaAppEvent) -> Result<(), std::sync::mpsc::SendError<VelvaAppEvent>> {
        let res = self.tx.send(msg);
        self.ctx.request_repaint();
        res
    }
}

enum VelvaAppEvent {
    TrendingLoaded(Vec<VelvaTrack>),
    MixLoaded(u8, Vec<VelvaTrack>),
    SearchLoaded(Vec<VelvaTrack>, Vec<VelvaRelatedArtistItem>),
    RecommendationsLoaded(VelvaRecommendationBundle),
    RadioLoaded(Vec<VelvaTrack>),
    AutoplayAppended(String, Vec<VelvaTrack>),
    ArtistLoaded(Option<VelvaArtistProfile>),
    PlaylistLoaded(Option<VelvaPlaylistDetail>),
    LyricsLoaded(String, VelvaParsedLyrics),
    PlaybackStarted(VelvaTrack),
    BackgroundTrackAdvanced(usize, VelvaTrack),
    TrackEnded,
    SignedIn(VelvaSession),
    SyncPulled(Option<VelvaSnapshot>),
    SyncPushed(String),
    LanHostStarted(VelvaLanSyncServer),
    LanSynced(VelvaSnapshot),
    QrAuthReceived(VelvaQrAuthPayload),
    ExternalImportProgress(usize, usize),
    ExternalPlaylistImported(VelvaPlaylistDetail),
    ArchiveExported(String),
    ArchiveImported(VelvaArchive),
    RemotePlaybackPulled(Option<VelvaPlaybackState>, bool),
    Error(String),
}

enum DeferredAction {
    PlayTrackInList(VelvaTrack, Vec<VelvaTrack>),
    PlayFromSearchAutoplay(VelvaTrack),
    StartRadio(VelvaTrack),
    ToggleLike(VelvaTrack),
    OpenArtist(String, Option<String>),
    OpenRemotePlaylist(String),
    OpenUserPlaylist(VelvaPlaylist),
    AddTrackToPlaylist(String, VelvaTrack),
}

struct VelvaDesktopApp {
    rt: tokio::runtime::Runtime,
    supabase: VelvaSupabaseClient,
    catalog: VelvaCatalogClient,
    audio: Arc<VelvaAudioEngine>,
    rec_engine: Arc<AsyncMutex<VelvaRecommendationEngine>>,
    shared_snapshot: Arc<AsyncMutex<VelvaSnapshot>>,
    snapshot_revision: Arc<AtomicU64>,
    snapshot_sync_lock: Arc<AsyncMutex<()>>,
    lan_server: Option<VelvaLanSyncServer>,
    tx: Sender<VelvaAppEvent>,
    rx: Receiver<VelvaAppEvent>,

    media: VelvaMediaCache,
    logo_tex: Option<TextureHandle>,
    player_ui: PlayerUiState,
    sidebar_pill_spring: Spring1D,
    fullscreen_spring: Spring1D,
    parallax_x_spring: Spring1D,
    parallax_y_spring: Spring1D,
    spectrum: (f32, f32, f32),

    tab: NavTab,
    drilldown: Option<DrilldownPage>,
    selected_mix: u8,
    mix_cache: HashMap<u8, Vec<VelvaTrack>>,
    cached_wave: Vec<VelvaTrack>,

    search_query: String,
    search_history: Vec<String>,
    search_debounce_at: Option<Instant>,
    last_live_query: String,
    search_loaded_at: Option<Instant>,
    trending: Vec<VelvaTrack>,
    search_results: Arc<Vec<VelvaTrack>>,
    artist_results: Vec<VelvaRelatedArtistItem>,
    recommendations: Option<Arc<VelvaRecommendationBundle>>,

    library_section: LibrarySection,
    favorite_ids: HashSet<String>,
    local_tracks: Arc<Vec<VelvaTrack>>,
    local_import_path: String,
    new_playlist_name: String,
    new_playlist_desc: String,
    quick_menu_playlist_name: String,
    external_playlist_url: String,
    external_import_progress: Option<(usize, usize)>,
    qr_texture: Option<TextureHandle>,
    qr_encoded_uri: String,
    show_password: bool,
    sleep_timer_until: Option<Instant>,
    sleep_timer_mins: u32,
    playlist_picker_track: Option<VelvaTrack>,
    playlist_picker_anchor: Pos2,
    playlist_picker_opened: Option<Instant>,

    queue: Vec<VelvaTrack>,
    queue_index: usize,
    is_shuffle: bool,
    repeat_mode: VelvaRepeatMode,
    was_playing: bool,
    prefetched_next_id: String,

    // Telemetría real de escucha (espejo de LinerStore.ets)
    tracked_track: Option<VelvaTrack>,
    active_listen_ms: u64,
    last_listen_tick: Option<Instant>,
    prev_artist_id: String,
    completed_since_rec_refresh: u8,
    last_rec_refresh: Instant,

    lyrics: Option<VelvaParsedLyrics>,
    lyrics_track_id: String,

    audio_quality: VelvaAudioQuality,
    power_saver: bool,
    egui_ctx: egui::Context,
    bg_queue: Arc<std::sync::Mutex<BgQueueState>>,
    playback_gen: Arc<AtomicU64>,
    config: VelvaDesktopConfig,
    pre_mute_volume: Option<f32>,
    focus_search_next_frame: bool,
    last_view_key: u8,
    prev_view_key: u8,
    view_fade_started: Option<Instant>,

    sync_modal_open: bool,
    sync_tab: SyncModalTab,
    email: String,
    password: String,
    is_signup_mode: bool,
    session: Option<VelvaSession>,
    last_sync_at: String,
    sync_error: String,
    snapshot: VelvaSnapshot,
    favorite_tracks_view: Arc<Vec<VelvaTrack>>,
    track_mix_editor: Option<VelvaTrackMix>,

    lan_port_input: String,
    lan_start_attempted: bool,
    lan_peer_input: String,
    lan_pin_input: String,
    archive_path_input: String,

    heart_bounces: HashMap<String, Instant>,
    status: String,
    busy: bool,

    // Handoff (Celular <-> PC)
    last_poll_playback: Instant,
    was_focused: bool,
    remote_playback: Option<VelvaPlaybackState>,
    last_remote_transfer_at: Option<Instant>,
    remote_playback_track: Option<VelvaTrack>,
    dismissed_remote_updated_at: Option<chrono::DateTime<chrono::Utc>>,
    last_local_push_at: Option<chrono::DateTime<chrono::Utc>>,
    last_local_position_ms: u64,
    cached_disk_cache_bytes: Option<(u64, Instant)>,
}

impl VelvaDesktopApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let mut config = VelvaDesktopConfig::load();
        VelvaTheme::apply(&cc.egui_ctx, config.font_family, config.ui_scale);
        let logo_tex = load_velva_logo_texture(&cc.egui_ctx);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("tokio runtime");
        let (tx, rx) = mpsc::channel();
        let catalog = VelvaCatalogClient::default();
        let audio = Arc::new(VelvaAudioEngine::new());
        audio.set_eq_gains(config.eq_gains);

        let mut snapshot = VelvaDesktopConfig::load_snapshot().unwrap_or_default();
        for mix in config.track_mixes.drain(..) {
            if !snapshot.track_mixes.iter().any(|existing| {
                existing.from_track_id == mix.from_track_id
                    && existing.to_track_id == mix.to_track_id
            }) {
                snapshot.track_mixes.push(mix);
            }
        }
        config.track_mixes.clone_from(&snapshot.track_mixes);
        let favorite_ids: HashSet<String> =
            snapshot.favorites.iter().map(|t| t.id.clone()).collect();
        let shared_snapshot = Arc::new(AsyncMutex::new(snapshot.clone()));
        let favorite_tracks_view = Arc::new(snapshot.favorites.clone());
        let saved_session = VelvaDesktopConfig::load_session();

        // Carga instantánea en 0ms desde caché en disco si existe
        let home_cache = VelvaDesktopConfig::load_home_cache().unwrap_or_default();

        let mut player_ui = PlayerUiState::default();
        player_ui.lyrics_offset_ms = config.lyrics_offset_ms;
        player_ui.cover_size_preset = config.cover_size_preset();

        let bg_queue = Arc::new(std::sync::Mutex::new(BgQueueState {
            queue: Vec::new(),
            queue_index: 0,
            is_shuffle: false,
            repeat_mode: VelvaRepeatMode::Off,
            audio_quality: config.audio_quality,
            next_shuffle_idx: None,
        }));

        let playback_gen = Arc::new(AtomicU64::new(0));

        // Hilo vigía en segundo plano: reproducción continua Wayland incluso minimizado
        let watch_audio = Arc::clone(&audio);
        let watch_tx = tx.clone();
        let watch_ctx = cc.egui_ctx.clone();
        let watch_catalog = catalog.clone();
        let watch_rt_handle = rt.handle().clone();
        let watch_bg_queue = Arc::clone(&bg_queue);
        let watch_gen = Arc::clone(&playback_gen);

        std::thread::Builder::new()
            .name("velva-track-watcher".into())
            .spawn(move || {
                struct ResolvingGuard(Arc<AtomicBool>);
                impl Drop for ResolvingGuard {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::SeqCst);
                    }
                }

                let mut playing_seen = false;
                let mut xfade_triggered_gen: u64 = 0;
                let xfade_resolving = Arc::new(AtomicBool::new(false));
                loop {
                    let wait_status = watch_audio.status();
                    std::thread::sleep(if wait_status == VelvaPlaybackStatus::Playing {
                        Duration::from_millis(240)
                    } else {
                        Duration::from_millis(1000)
                    });
                    let st = watch_audio.status();
                    let cur_gen = watch_gen.load(Ordering::SeqCst);
                    let lead_ms = watch_audio.automix_lead_ms();
                    let is_resolving = xfade_resolving.load(Ordering::SeqCst);
                    let near_end_xfade = if !is_resolving
                        && st == VelvaPlaybackStatus::Playing
                        && lead_ms > 0
                        && xfade_triggered_gen != cur_gen
                    {
                        let dur = watch_audio.current_duration_ms();
                        let pos = watch_audio.position_ms();
                        dur > 10_000 && pos > 0 && pos.saturating_add(lead_ms) >= dur
                    } else {
                        false
                    };

                    if !is_resolving && st == VelvaPlaybackStatus::Playing && !near_end_xfade {
                        playing_seen = true;
                        if lead_ms > 0 && xfade_triggered_gen == cur_gen {
                            let dur = watch_audio.current_duration_ms();
                            let pos = watch_audio.position_ms();
                            if dur > 10_000
                                && pos.saturating_add(lead_ms).saturating_add(2000) < dur
                            {
                                xfade_triggered_gen = 0;
                            }
                        }
                    } else if !is_resolving
                        && (near_end_xfade || (playing_seen && st == VelvaPlaybackStatus::Stopped))
                    {
                        playing_seen = false;
                        let next_step = {
                            let mut state = watch_bg_queue.lock().unwrap_or_else(|e| e.into_inner());
                            if state.queue.is_empty() {
                                state.next_shuffle_idx = None;
                                None
                            } else if state.repeat_mode == VelvaRepeatMode::One {
                                state.next_shuffle_idx = None;
                                state
                                    .queue
                                    .get(state.queue_index)
                                    .cloned()
                                    .map(|t| (state.queue_index, t, state.audio_quality))
                            } else {
                                let next_idx = if state.is_shuffle && state.queue.len() > 1 {
                                    let len = state.queue.len();
                                    let cur_idx = state.queue_index;
                                    state
                                        .next_shuffle_idx
                                        .take()
                                        .filter(|&i| i < len && i != cur_idx)
                                        .unwrap_or_else(|| {
                                            let track_id = state
                                                .queue
                                                .get(cur_idx)
                                                .map(|t| t.id.as_str())
                                                .unwrap_or("");
                                            random_shuffle_next_index(cur_idx, len, track_id)
                                        })
                                } else if state.queue_index + 1 < state.queue.len() {
                                    state.next_shuffle_idx = None;
                                    state.queue_index + 1
                                } else if state.repeat_mode == VelvaRepeatMode::All {
                                    state.next_shuffle_idx = None;
                                    0
                                } else {
                                    state.next_shuffle_idx = None;
                                    usize::MAX
                                };
                                if next_idx < state.queue.len() {
                                    state.queue_index = next_idx;
                                    state
                                        .queue
                                        .get(next_idx)
                                        .cloned()
                                        .map(|t| (next_idx, t, state.audio_quality))
                                } else {
                                    None
                                }
                            }
                        };

                        if let Some((next_idx, next_track, quality)) = next_step {
                            let my_gen = watch_gen.fetch_add(1, Ordering::SeqCst) + 1;
                            xfade_triggered_gen = my_gen;
                            xfade_resolving.store(true, Ordering::SeqCst);
                            let resolving_guard = ResolvingGuard(Arc::clone(&xfade_resolving));
                            let gen_ref = Arc::clone(&watch_gen);
                            let cat = watch_catalog.clone();
                            let aud = Arc::clone(&watch_audio);
                            let txx = watch_tx.clone();
                            let ctxx = watch_ctx.clone();
                            let t_lyrics = next_track.clone();
                            let t_play = next_track.clone();

                            watch_rt_handle.spawn(async move {
                                let _resolving_guard = resolving_guard;
                                let lyrics_cat = cat.clone();
                                let lyrics_tx = txx.clone();
                                let lyrics_track = t_lyrics.clone();
                                let lyrics_gen = Arc::clone(&gen_ref);
                                tokio::spawn(async move {
                                    let parsed = VelvaLyricsEngine::fetch_lyrics_for_track(
                                        lyrics_cat.http_client(),
                                        None,
                                        &lyrics_track,
                                    )
                                    .await;
                                    if lyrics_gen.load(Ordering::SeqCst) == my_gen {
                                        let _ = lyrics_tx.send(VelvaAppEvent::LyricsLoaded(
                                            lyrics_track.id,
                                            parsed,
                                        ));
                                    }
                                });

                                match cat.resolve_playback_stream(&t_play, quality).await {
                                    Ok(stream) => {
                                        if gen_ref.load(Ordering::SeqCst) != my_gen {
                                            return;
                                        }
                                        if aud
                                            .play_resolved_at(t_play.clone(), &stream, 0)
                                            .await
                                            .is_ok()
                                        {
                                            if gen_ref.load(Ordering::SeqCst) != my_gen {
                                                return;
                                            }
                                            let started_track =
                                                aud.current_track().unwrap_or(t_play);
                                            let _ =
                                                txx.send(VelvaAppEvent::BackgroundTrackAdvanced(
                                                    next_idx,
                                                    started_track,
                                                ));
                                        }
                                    }
                                    Err(e) => {
                                        if gen_ref.load(Ordering::SeqCst) == my_gen {
                                            let _ = txx.send(VelvaAppEvent::Error(e.to_string()));
                                        }
                                    }
                                }
                                ctxx.request_repaint();
                            });
                        } else {
                            xfade_triggered_gen = cur_gen;
                            let _ = watch_tx.send(VelvaAppEvent::TrackEnded);
                            watch_ctx.request_repaint();
                        }
                    } else if st == VelvaPlaybackStatus::Idle || st == VelvaPlaybackStatus::Error {
                        playing_seen = false;
                    }
                }
            })
            .ok();

        // Precarga silenciosa de visitor_data para que el primer Play sea instantáneo
        let cat_warm = catalog.clone();
        rt.spawn(async move {
            cat_warm.prefetch_visitor_data().await;
        });

        let mut app = Self {
            rt,
            supabase: VelvaSupabaseClient::default(),
            catalog,
            audio,
            rec_engine: Arc::new(AsyncMutex::new(VelvaRecommendationEngine::new())),
            shared_snapshot,
            snapshot_revision: Arc::new(AtomicU64::new(0)),
            snapshot_sync_lock: Arc::new(AsyncMutex::new(())),
            lan_server: None,
            tx,
            rx,
            media: {
                let mut m = VelvaMediaCache::default();
                m.set_repaint_ctx(cc.egui_ctx.clone());
                m
            },
            logo_tex,
            player_ui,
            sidebar_pill_spring: Spring1D::harmony_snappy(0.0),
            fullscreen_spring: Spring1D::harmony_smooth(0.0),
            parallax_x_spring: Spring1D::harmony_smooth(0.0),
            parallax_y_spring: Spring1D::harmony_smooth(0.0),
            spectrum: (0.0, 0.0, 0.0),
            tab: NavTab::Home,
            drilldown: None,
            selected_mix: 1,
            mix_cache: home_cache.mix_cache,
            cached_wave: Vec::new(),
            search_query: String::new(),
            search_history: Vec::new(),
            search_debounce_at: None,
            last_live_query: String::new(),
            search_loaded_at: None,
            trending: home_cache.trending,
            search_results: Arc::new(Vec::new()),
            artist_results: Vec::new(),
            recommendations: home_cache.recommendations.map(Arc::new),
            library_section: LibrarySection::Favorites,
            favorite_ids,
            local_tracks: Arc::new(Vec::new()),
            local_import_path: dirs_music_fallback(),
            new_playlist_name: String::new(),
            new_playlist_desc: String::new(),
            quick_menu_playlist_name: String::new(),
            external_playlist_url: String::new(),
            external_import_progress: None,
            qr_texture: None,
            qr_encoded_uri: String::new(),
            show_password: false,
            sleep_timer_until: None,
            sleep_timer_mins: 0,
            playlist_picker_track: None,
            playlist_picker_anchor: Pos2::ZERO,
            playlist_picker_opened: None,
            queue: Vec::new(),
            queue_index: 0,
            is_shuffle: false,
            repeat_mode: VelvaRepeatMode::Off,
            was_playing: false,
            prefetched_next_id: String::new(),
            tracked_track: None,
            active_listen_ms: 0,
            last_listen_tick: None,
            prev_artist_id: String::new(),
            completed_since_rec_refresh: 0,
            last_rec_refresh: Instant::now() - Duration::from_secs(120),
            lyrics: None,
            lyrics_track_id: String::new(),
            audio_quality: config.audio_quality,
            power_saver: config.power_saver,
            egui_ctx: cc.egui_ctx.clone(),
            bg_queue,
            playback_gen,
            config,
            pre_mute_volume: None,
            focus_search_next_frame: false,
            last_view_key: 0,
            prev_view_key: 0,
            view_fade_started: None,
            sync_modal_open: false,
            sync_tab: SyncModalTab::Supabase,
            email: String::new(),
            password: String::new(),
            is_signup_mode: false,
            session: saved_session,
            last_sync_at: String::new(),
            sync_error: String::new(),
            snapshot,
            favorite_tracks_view,
            track_mix_editor: None,
            lan_port_input: "7474".to_string(),
            lan_start_attempted: false,
            lan_peer_input: String::new(),
            lan_pin_input: String::new(),
            archive_path_input: VelvaDesktopConfig::config_dir()
                .unwrap_or_else(|| std::path::PathBuf::from("."))
                .join("velva_backup.velva")
                .to_string_lossy()
                .into_owned(),
            heart_bounces: HashMap::new(),
            status: "Listo".to_string(),
            busy: false,
            last_poll_playback: Instant::now() - Duration::from_secs(10),
            was_focused: true,
            remote_playback: None,
            last_remote_transfer_at: None,
            remote_playback_track: None,
            dismissed_remote_updated_at: None,
            last_local_push_at: None,
            last_local_position_ms: 0,
            cached_disk_cache_bytes: None,
        };

        app.audio.set_automix_params(
            app.config.mix_curve,
            app.config.crossfade_secs,
            app.config.trim_silence,
            app.config.volume_normalization,
        );
        VelvaMediaCache::enforce_disk_cache_limit(app.config.cache_limit_mb);
        if !app.config.onboarding_seen && app.session.is_none() && app.config.theme_chosen {
            app.sync_modal_open = true;
        }
        app.rebuild_wave_cache();
        app.load_trending();
        if app.session.is_some() {
            app.poll_playback_state();
        }
        app.start_lan_server();
        app
    }

    fn rebuild_wave_cache(&mut self) {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        if let Some(bundle) = &self.recommendations {
            for t in bundle
                .for_you
                .iter()
                .chain(bundle.because_artist_tracks.iter())
            {
                if seen.insert(t.id.clone()) {
                    out.push(t.clone());
                }
            }
        }
        for t in self.trending.iter().chain(self.snapshot.favorites.iter()) {
            if seen.insert(t.id.clone()) {
                out.push(t.clone());
            }
        }
        self.cached_wave = out;
    }

    fn save_home_cache_bg(&self) {
        static CACHE_SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let cache = VelvaHomeCache {
            trending: self.trending.iter().take(24).cloned().collect(),
            recommendations: self.recommendations.as_deref().cloned(),
            mix_cache: self.mix_cache.clone(),
            saved_at_ms: Utc::now().timestamp_millis(),
        };
        std::thread::spawn(move || {
            let _guard = CACHE_SAVE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            VelvaDesktopConfig::save_home_cache(&cache);
        });
    }

    fn load_trending(&self) {
        let catalog = self.catalog.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        self.rt.spawn(async move {
            match catalog.get_trending_tracks().await {
                Ok(tracks) => {
                    let _ = tx.send(VelvaAppEvent::TrendingLoaded(tracks));
                }
                Err(e) => {
                    let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                }
            }
        });
    }

    fn select_mix(&mut self, mix_num: u8) {
        self.selected_mix = mix_num;
        if mix_num == 1 || mix_num == 5 || self.mix_cache.contains_key(&mix_num) {
            return;
        }
        if let Some(def) = HOME_MIXES.iter().find(|m| m.number == mix_num) {
            if let Some(q) = def.query {
                let catalog = self.catalog.clone();
                let tx = RepaintSender {
                    tx: self.tx.clone(),
                    ctx: self.egui_ctx.clone(),
                };
                let query = q.to_string();
                self.busy = true;
                self.status = format!("Cargando {}...", def.title);
                self.rt.spawn(async move {
                    match catalog.search_tracks(&query).await {
                        Ok(tracks) => {
                            let _ = tx.send(VelvaAppEvent::MixLoaded(mix_num, tracks));
                        }
                        Err(e) => {
                            let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                        }
                    }
                });
            }
        }
    }

    fn active_mix_slice(&self) -> &[VelvaTrack] {
        match self.selected_mix {
            1 => &self.trending,
            5 => &self.snapshot.favorites,
            n => self.mix_cache.get(&n).map(|v| v.as_slice()).unwrap_or(&[]),
        }
    }

    fn mix_slice(&self, mix_num: u8) -> &[VelvaTrack] {
        match mix_num {
            1 => &self.trending,
            5 => &self.snapshot.favorites,
            n => self.mix_cache.get(&n).map(|v| v.as_slice()).unwrap_or(&[]),
        }
    }

    fn mix_cover_url(&self, mix_num: u8) -> Option<&str> {
        let list = self.mix_slice(mix_num);
        if let Some(url) = list.first().and_then(|t| t.best_cover_url()) {
            return Some(url);
        }
        if !self.trending.is_empty() {
            let idx = (mix_num.saturating_sub(1) as usize) % self.trending.len();
            if let Some(url) = self.trending[idx].best_cover_url() {
                return Some(url);
            }
        }
        None
    }

    fn mix_subtitle(&self, def: &HomeMixDef) -> String {
        let list = self.mix_slice(def.number);
        if !list.is_empty() {
            let mut names: Vec<&str> = Vec::with_capacity(3);
            for t in list {
                for a in &t.artists {
                    let n = a.name.trim();
                    if !n.is_empty() && !names.contains(&n) {
                        names.push(n);
                        if names.len() == 3 {
                            return names.join(", ");
                        }
                    }
                }
            }
            if !names.is_empty() {
                return names.join(", ");
            }
        }
        def.subtitle.to_string()
    }

    fn play_my_wave(&mut self, shuffle: bool) {
        if self.cached_wave.is_empty() {
            self.load_trending();
            return;
        }
        let mut wave = self.cached_wave.clone();
        self.is_shuffle = shuffle;
        if shuffle && wave.len() > 1 {
            let len = wave.len();
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos() as usize)
                .unwrap_or(3);
            wave.rotate_left(seed % len);
        }
        let first = wave[0].clone();
        self.play_track_in_context(first, wave);
    }

    fn refresh_recommendations(&mut self) {
        self.last_rec_refresh = Instant::now();
        self.completed_since_rec_refresh = 0;

        let catalog = self.catalog.clone();
        let rec_engine = Arc::clone(&self.rec_engine);
        let events = self.snapshot.history.clone();
        let transitions = self.snapshot.transitions.clone();

        // Mapa real de última reproducción desde el historial
        let mut last_played_ms: HashMap<String, i64> = HashMap::new();
        for ev in &events {
            if !ev.track_id.is_empty() {
                last_played_ms
                    .entry(ev.track_id.clone())
                    .and_modify(|ts| *ts = (*ts).max(ev.timestamp))
                    .or_insert(ev.timestamp);
            }
        }

        // Excluye las canciones ya visibles en "Listening right now" para no repetir arriba y abajo
        let exclude_ids: HashSet<String> = self
            .trending
            .iter()
            .take(10)
            .map(|t| t.id.clone())
            .collect();

        let fallback = self.trending.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };

        self.rt.spawn(async move {
            let mut engine = rec_engine.lock().await;
            let bundle = engine
                .generate_recommendations_excluding(
                    &events,
                    &transitions,
                    last_played_ms,
                    &catalog,
                    &fallback,
                    &exclude_ids,
                )
                .await;
            let _ = tx.send(VelvaAppEvent::RecommendationsLoaded(bundle));
        });
    }

    fn maybe_auto_refresh_recommendations(&mut self, force_soon: bool) {
        let min_cooldown = if force_soon {
            Duration::from_secs(35)
        } else {
            Duration::from_secs(55)
        };
        if self.last_rec_refresh.elapsed() >= min_cooldown {
            self.refresh_recommendations();
        }
    }

    fn run_search(&mut self, raw_query: String) {
        let q = raw_query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.last_live_query = q.clone();
        self.search_debounce_at = None;
        self.search_query = q.clone();
        self.search_history.retain(|h| !h.eq_ignore_ascii_case(&q));
        self.search_history.insert(0, q.clone());
        self.search_history.truncate(8);

        let catalog = self.catalog.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        self.busy = true;
        self.status = format!("Buscando \"{q}\"...");
        self.rt.spawn(async move {
            let (tracks_res, artists_res) =
                tokio::join!(catalog.search_tracks(&q), catalog.search_artists(&q));
            match tracks_res {
                Ok(tracks) => {
                    let artists = artists_res.unwrap_or_default();
                    let _ = tx.send(VelvaAppEvent::SearchLoaded(tracks, artists));
                }
                Err(e) => {
                    let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                }
            }
        });
    }

    fn play_track_in_context(&mut self, track: VelvaTrack, context_list: Vec<VelvaTrack>) {
        if !context_list.is_empty() {
            self.queue = context_list;
            self.queue_index = self
                .queue
                .iter()
                .position(|t| t.id == track.id)
                .unwrap_or(0);
        } else if self.queue.iter().all(|t| t.id != track.id) {
            self.queue.insert(0, track.clone());
            self.queue_index = 0;
        }
        self.play_track(track);
    }

    /// Reproducir desde Búsqueda: suena al instante y arma una Radio estilo Spotify detrás.
    fn play_from_search_with_autoplay(&mut self, track: VelvaTrack) {
        self.queue = vec![track.clone()];
        self.queue_index = 0;
        self.play_track(track.clone());
        self.append_autoplay_radio(track);
    }

    fn append_autoplay_radio(&self, seed: VelvaTrack) {
        let catalog = self.catalog.clone();
        let rec_engine = Arc::clone(&self.rec_engine);
        let events = self.snapshot.history.clone();
        let transitions = self.snapshot.transitions.clone();
        let seed_id = seed.id.clone();
        let bg_queue = Arc::clone(&self.bg_queue);
        let fallback_trending = self.trending.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };

        self.rt.spawn(async move {
            let mut engine = rec_engine.lock().await;
            let radio = engine
                .generate_track_radio(&seed, &events, &transitions, HashMap::new(), &catalog)
                .await;
            drop(engine);

            let mut follow_ups: Vec<VelvaTrack> =
                radio.into_iter().filter(|t| t.id != seed_id).collect();
            if follow_ups.is_empty() {
                if let Ok(extra) = catalog.search_tracks(seed.primary_artist_name()).await {
                    follow_ups = extra
                        .into_iter()
                        .filter(|t| t.id != seed_id)
                        .take(15)
                        .collect();
                }
            }
            if follow_ups.is_empty() {
                follow_ups = fallback_trending
                    .into_iter()
                    .filter(|t| t.id != seed_id)
                    .take(15)
                    .collect();
            }

            if let Ok(mut bg) = bg_queue.lock() {
                let keep_len = bg.queue_index + 1;
                if bg.queue.get(bg.queue_index).map(|t| t.id.as_str()) == Some(seed_id.as_str()) {
                    bg.queue.truncate(keep_len);
                    bg.queue.extend(follow_ups.clone());
                    bg.next_shuffle_idx = None;
                }
            }

            let _ = tx.send(VelvaAppEvent::AutoplayAppended(seed_id, follow_ups));
        });
    }

    fn prefetch_next_track_if_needed(&mut self, current: &VelvaTrack, pos_ms: u64) {
        if self.queue.len() <= 1 || current.duration_ms < 20_000 {
            return;
        }
        let ratio = pos_ms as f64 / current.duration_ms as f64;
        if ratio < 0.72 {
            return;
        }
        let next_idx = if self.is_shuffle && self.queue.len() > 1 {
            let len = self.queue.len();
            let cur_idx = self.queue_index;
            let track_id = self
                .queue
                .get(cur_idx)
                .map(|t| t.id.as_str())
                .unwrap_or("");
            let mut bg = self.bg_queue.lock().unwrap_or_else(|e| e.into_inner());
            if bg.queue_index != cur_idx || bg.queue.len() != len {
                return;
            }
            match bg.next_shuffle_idx.filter(|&i| i < len && i != cur_idx) {
                Some(idx) => idx,
                None => {
                    let idx = random_shuffle_next_index(cur_idx, len, track_id);
                    bg.next_shuffle_idx = Some(idx);
                    idx
                }
            }
        } else if self.queue_index + 1 < self.queue.len() {
            self.queue_index + 1
        } else if self.repeat_mode == VelvaRepeatMode::All {
            0
        } else {
            return;
        };
        let Some(next_track) = self.queue.get(next_idx).cloned() else {
            return;
        };
        if next_track.id == self.prefetched_next_id || next_track.id == current.id {
            return;
        }
        self.prefetched_next_id = next_track.id.clone();
        let catalog = self.catalog.clone();
        let quality = self.audio_quality;
        self.rt.spawn(async move {
            let _ = catalog.resolve_playback_stream(&next_track, quality).await;
        });
    }

    fn sync_bg_queue(&self) {
        self.sync_bg_queue_with_shuffle_reset(true);
    }

    fn sync_bg_queue_with_shuffle_reset(&self, reset_shuffle_next: bool) {
        if let Ok(mut bg) = self.bg_queue.lock() {
            bg.queue = self.queue.clone();
            bg.queue_index = self.queue_index;
            bg.is_shuffle = self.is_shuffle;
            bg.repeat_mode = self.repeat_mode;
            bg.audio_quality = self.audio_quality;
            if reset_shuffle_next || !self.is_shuffle {
                bg.next_shuffle_idx = None;
            }
        }
    }

    fn push_playback_state(&mut self) {
        let session = self.session.clone();
        let user_id = session
            .as_ref()
            .map(|session| session.user_id.clone())
            .unwrap_or_default();
        let device_id = self.config.device_id.clone();
        let device_name = format!("Velva Desktop ({})", whoami_device_name());
        let current_track = self.audio.current_track();
        let track_json = current_track
            .as_ref()
            .and_then(|t| serde_json::to_string(t).ok());
        let position_ms = self.audio.position_ms();
        self.last_local_position_ms = position_ms;
        let is_playing = self.audio.status() == VelvaPlaybackStatus::Playing;
        let speed = self.audio.speed();
        let now = Utc::now();
        self.last_local_push_at = Some(now);

        let state = VelvaPlaybackState {
            user_id,
            device_id,
            device_name,
            track_json,
            position_ms,
            is_playing,
            speed,
            queue: self.queue.clone(),
            queue_index: self.queue_index,
            target_device_id: None,
            updated_at: now,
        };

        if let Some(server) = &self.lan_server {
            let local_playback = Arc::clone(&server.local_playback);
            let local_state = state.clone();
            self.rt.spawn(async move {
                *local_playback.lock().await = Some(local_state);
            });
        }

        let Some(sess) = session else {
            return;
        };
        let client = self.supabase.clone();
        self.rt.spawn(async move {
            let _ = client.push_playback_state(&sess, &state).await;
        });
    }

    fn poll_playback_state(&mut self) {
        let Some(sess) = &self.session else {
            return;
        };
        let client = self.supabase.clone();
        let sess_clone = sess.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        let previous = self.remote_playback.as_ref().map(|state| {
            (
                state.updated_at,
                state.is_playing,
                state.device_id.clone(),
                state.target_device_id.clone(),
            )
        });
        self.last_poll_playback = Instant::now();
        self.rt.spawn(async move {
            if let Ok(state) = client.pull_playback_state(&sess_clone).await {
                let changed = match (state.as_ref(), previous.as_ref()) {
                    (Some(state), Some(previous)) => {
                        state.updated_at != previous.0
                            || state.is_playing != previous.1
                            || state.device_id != previous.2
                            || state.target_device_id != previous.3
                    }
                    (Some(_), None) | (None, Some(_)) => true,
                    (None, None) => false,
                };
                if changed {
                    let _ = tx.send(VelvaAppEvent::RemotePlaybackPulled(state, false));
                }
            }
        });
    }

    fn resume_remote_playback(&mut self, state: &VelvaPlaybackState) {
        self.last_remote_transfer_at = Some(Instant::now());
        let Some(mut track) = state
            .track_json
            .as_deref()
            .and_then(|json| serde_json::from_str::<VelvaTrack>(json).ok())
        else {
            return;
        };
        if track
            .stream_url
            .as_deref()
            .is_some_and(|u| !u.starts_with("https://"))
        {
            track.stream_url = None;
        }

        if !state.queue.is_empty() {
            self.queue.clone_from(&state.queue);
            self.queue_index = state.queue_index.min(self.queue.len() - 1);
        } else if let Some(index) = self.queue.iter().position(|queued| queued.id == track.id) {
            self.queue_index = index;
        } else {
            self.queue.insert(0, track.clone());
            self.queue_index = 0;
        }
        self.sync_bg_queue();

        let elapsed_ms = Utc::now()
            .signed_duration_since(state.updated_at)
            .num_milliseconds()
            .max(0) as u64;
        let speed = if state.speed.is_finite() && state.speed > 0.0 {
            state.speed
        } else {
            1.0
        };
        let position_ms = if state.is_playing {
            state
                .position_ms
                .saturating_add((elapsed_ms as f64 * speed as f64) as u64)
        } else {
            state.position_ms
        };
        self.audio.set_speed(speed);
        self.play_track_at(track, position_ms);
    }

    fn tick_listen_telemetry(&mut self, is_playing: bool) {
        if is_playing {
            let now = Instant::now();
            if let Some(prev) = self.last_listen_tick {
                let delta = now.duration_since(prev).as_millis() as u64;
                self.active_listen_ms = self.active_listen_ms.saturating_add(delta.min(2000));
            }
            self.last_listen_tick = Some(now);
        } else {
            self.last_listen_tick = None;
        }
    }

    /// Registra la telemetría real (completionRatio, skipped, timeSlot y transición Markov) al cambiar/terminar pista.
    fn flush_track_telemetry(&mut self, track_ended: bool) {
        if let Some(prev) = self.last_listen_tick.take() {
            let delta = Instant::now().duration_since(prev).as_millis() as u64;
            self.active_listen_ms = self.active_listen_ms.saturating_add(delta.min(2000));
        }

        let Some(tracked) = self.tracked_track.take() else {
            self.active_listen_ms = 0;
            return;
        };
        let listened_ms = self.active_listen_ms;
        self.active_listen_ms = 0;

        if listened_ms < 1500 && !track_ended {
            return;
        }

        let dur = if tracked.duration_ms > 0 {
            tracked.duration_ms.max(1000)
        } else {
            180_000
        };
        let completion_ratio = if track_ended {
            (listened_ms as f64 / dur as f64).clamp(0.85, 1.0)
        } else {
            (listened_ms as f64 / dur as f64).clamp(0.0, 1.0)
        };
        let skipped = !track_ended && completion_ratio < 0.25 && listened_ms < 25_000;
        let is_liked = self.favorite_ids.contains(&tracked.id);
        let artist_id = tracked.primary_artist_id().to_string();
        let artist_name = tracked.primary_artist_name().to_string();

        self.snapshot.history.insert(
            0,
            VelvaPlayEventRecord {
                track_id: tracked.id.clone(),
                artist_id: artist_id.clone(),
                artist_name,
                completion_ratio,
                liked: is_liked,
                playlist_added: false,
                skipped,
                timestamp: Utc::now().timestamp_millis(),
                time_slot: current_time_slot(),
            },
        );
        self.snapshot.history.truncate(300);

        // Registra transición real de Markov entre artistas consecutivos no saltados
        if !skipped && !artist_id.is_empty() {
            if !self.prev_artist_id.is_empty() && self.prev_artist_id != artist_id {
                if let Some(tr) = self.snapshot.transitions.iter_mut().find(|t| {
                    t.from_artist_id == self.prev_artist_id && t.to_artist_id == artist_id
                }) {
                    tr.count = tr.count.saturating_add(1);
                } else {
                    self.snapshot.transitions.push(VelvaArtistTransition {
                        from_artist_id: self.prev_artist_id.clone(),
                        to_artist_id: artist_id.clone(),
                        count: 1,
                    });
                    if self.snapshot.transitions.len() > 200 {
                        self.snapshot
                            .transitions
                            .sort_by(|a, b| b.count.cmp(&a.count));
                        self.snapshot.transitions.truncate(200);
                    }
                }
            }
            self.prev_artist_id = artist_id;
        }

        self.snapshot.updated_at = Utc::now();
        self.sync_shared_snapshot();

        if !skipped && completion_ratio >= 0.45 {
            self.completed_since_rec_refresh = self.completed_since_rec_refresh.saturating_add(1);
            if self.completed_since_rec_refresh >= 2 {
                self.maybe_auto_refresh_recommendations(false);
            }
        }
    }

    fn record_positive_signal(&mut self, track: &VelvaTrack, liked: bool, playlist_added: bool) {
        self.snapshot.history.insert(
            0,
            VelvaPlayEventRecord {
                track_id: track.id.clone(),
                artist_id: track.primary_artist_id().to_string(),
                artist_name: track.primary_artist_name().to_string(),
                completion_ratio: 1.0,
                liked,
                playlist_added,
                skipped: false,
                timestamp: Utc::now().timestamp_millis(),
                time_slot: current_time_slot(),
            },
        );
        self.snapshot.history.truncate(300);
        self.snapshot.updated_at = Utc::now();
        self.sync_shared_snapshot();
    }

    fn play_track(&mut self, track: VelvaTrack) {
        self.play_track_at(track, 0);
    }

    fn play_track_at(&mut self, track: VelvaTrack, start_pos_ms: u64) {
        self.flush_track_telemetry(false);
        self.sync_bg_queue();
        self.busy = true;
        self.was_playing = false;
        self.prefetched_next_id.clear();
        self.lyrics = None;
        self.lyrics_track_id.clear();
        self.player_ui.reset_for_new_track();
        self.status = format!("Resolviendo {}...", track.title);

        let my_gen = self.playback_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let gen_audio = Arc::clone(&self.playback_gen);
        let gen_lyrics = Arc::clone(&self.playback_gen);
        let catalog = self.catalog.clone();
        let audio = Arc::clone(&self.audio);
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        let track_clone = track.clone();
        let quality = self.audio_quality;

        // Dispara búsqueda de letras en paralelo desde caché/LRCLIB sin esperar el audio
        let http_lyrics = catalog.http_client().clone();
        let tx_lyrics = tx.clone();
        let track_lyrics = track.clone();
        self.rt.spawn(async move {
            let parsed =
                VelvaLyricsEngine::fetch_lyrics_for_track(&http_lyrics, None, &track_lyrics).await;
            if gen_lyrics.load(Ordering::SeqCst) == my_gen {
                let _ = tx_lyrics.send(VelvaAppEvent::LyricsLoaded(track_lyrics.id, parsed));
            }
        });

        self.rt.spawn(async move {
            match catalog.resolve_playback_stream(&track_clone, quality).await {
                Ok(stream) => {
                    if gen_audio.load(Ordering::SeqCst) != my_gen {
                        return;
                    }
                    match audio
                        .play_resolved_at(track_clone.clone(), &stream, start_pos_ms)
                        .await
                    {
                        Ok(()) => {
                            if gen_audio.load(Ordering::SeqCst) != my_gen {
                                return;
                            }
                            let started_track = audio.current_track().unwrap_or(track_clone);
                            let _ = tx.send(VelvaAppEvent::PlaybackStarted(started_track));
                        }
                        Err(e) => {
                            catalog.invalidate_stream_cache(&track_clone.id);
                            if gen_audio.load(Ordering::SeqCst) == my_gen {
                                let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                            }
                        }
                    }
                }
                Err(e) => {
                    if gen_audio.load(Ordering::SeqCst) == my_gen {
                        let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                    }
                }
            }
        });
    }

    fn play_next(&mut self, user_triggered: bool) {
        if self.queue.is_empty() {
            return;
        }
        if !user_triggered {
            self.flush_track_telemetry(true);
        }
        if !user_triggered && self.repeat_mode == VelvaRepeatMode::One {
            if let Ok(mut bg) = self.bg_queue.lock() {
                bg.next_shuffle_idx = None;
            }
            if let Some(cur) = self.queue.get(self.queue_index).cloned() {
                self.play_track(cur);
            }
            return;
        }
        let next_idx = if self.is_shuffle && self.queue.len() > 1 {
            let len = self.queue.len();
            let cur_idx = self.queue_index;
            let preselected = self
                .bg_queue
                .lock()
                .ok()
                .and_then(|mut bg| bg.next_shuffle_idx.take())
                .filter(|&i| i < len && i != cur_idx);
            preselected.unwrap_or_else(|| {
                let track_id = self
                    .queue
                    .get(cur_idx)
                    .map(|t| t.id.as_str())
                    .unwrap_or("");
                random_shuffle_next_index(cur_idx, len, track_id)
            })
        } else if self.queue_index + 1 < self.queue.len() {
            self.queue_index + 1
        } else if self.repeat_mode == VelvaRepeatMode::All || user_triggered {
            0
        } else {
            return;
        };
        self.queue_index = next_idx;
        self.sync_bg_queue();
        if let Some(t) = self.queue.get(next_idx).cloned() {
            self.play_track(t);
        }
    }

    fn play_prev(&mut self) {
        if self.audio.position_ms() > 3500 {
            let _ = self.audio.seek_ms(0);
            return;
        }
        if self.queue.is_empty() {
            return;
        }
        let prev_idx = if self.queue_index > 0 {
            self.queue_index - 1
        } else {
            self.queue.len() - 1
        };
        self.queue_index = prev_idx;
        self.sync_bg_queue();
        if let Some(t) = self.queue.get(prev_idx).cloned() {
            self.play_track(t);
        }
    }

    fn start_radio(&mut self, seed: VelvaTrack) {
        self.busy = true;
        self.status = format!("Creando radio desde {}...", seed.title);
        let catalog = self.catalog.clone();
        let rec_engine = Arc::clone(&self.rec_engine);
        let events = self.snapshot.history.clone();
        let transitions = self.snapshot.transitions.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        self.rt.spawn(async move {
            let mut engine = rec_engine.lock().await;
            let tracks = engine
                .generate_track_radio(&seed, &events, &transitions, HashMap::new(), &catalog)
                .await;
            let _ = tx.send(VelvaAppEvent::RadioLoaded(tracks));
        });
    }

    fn open_artist(&mut self, name: String, browse_id: Option<String>) {
        self.busy = true;
        self.status = format!("Cargando artista {name}...");
        let catalog = self.catalog.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        self.rt.spawn(async move {
            match catalog
                .fetch_artist_profile(&name, browse_id.as_deref())
                .await
            {
                Ok(prof) => {
                    let _ = tx.send(VelvaAppEvent::ArtistLoaded(prof));
                }
                Err(e) => {
                    let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                }
            }
        });
    }

    fn open_remote_playlist(&mut self, playlist_id: String) {
        self.busy = true;
        self.status = "Cargando álbum / playlist...".to_string();
        let catalog = self.catalog.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        self.rt.spawn(async move {
            match catalog.get_playlist_by_id(&playlist_id).await {
                Ok(detail) => {
                    let _ = tx.send(VelvaAppEvent::PlaylistLoaded(detail));
                }
                Err(e) => {
                    let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                }
            }
        });
    }

    fn open_user_playlist(&mut self, playlist: VelvaPlaylist) {
        let mut tracks = Vec::new();
        for tid in &playlist.track_ids {
            if let Some(t) = self
                .snapshot
                .favorites
                .iter()
                .chain(self.trending.iter())
                .chain(self.search_results.iter())
                .chain(self.local_tracks.iter())
                .find(|x| &x.id == tid)
            {
                tracks.push(t.clone());
            }
        }
        self.drilldown = Some(DrilldownPage::Playlist(VelvaPlaylistDetail {
            id: playlist.id,
            title: playlist.name,
            description: playlist.description,
            cover_url: (!playlist.cover_uri.is_empty()).then_some(playlist.cover_uri),
            tracks,
        }));
    }

    fn toggle_like(&mut self, track: &VelvaTrack) {
        if let Some(pos) = self
            .snapshot
            .favorites
            .iter()
            .position(|t| t.id == track.id)
        {
            self.snapshot.favorites.remove(pos);
            self.favorite_ids.remove(&track.id);
            self.snapshot.updated_at = Utc::now();
            self.sync_shared_snapshot();
        } else {
            let mut t = track.clone();
            t.is_liked = Some(true);
            self.snapshot.favorites.insert(0, t);
            self.favorite_ids.insert(track.id.clone());
            self.record_positive_signal(track, true, false);
            self.maybe_auto_refresh_recommendations(true);
        }
        self.favorite_tracks_view = Arc::new(self.snapshot.favorites.clone());
        self.rebuild_wave_cache();
    }

    fn create_user_playlist(&mut self) {
        let name = self.new_playlist_name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let desc = self.new_playlist_desc.trim().to_string();
        let id = format!("pl_{}", Utc::now().timestamp_millis());
        let now = Utc::now();
        self.snapshot.playlists.insert(
            0,
            VelvaPlaylist {
                id,
                name,
                description: desc,
                cover_uri: String::new(),
                track_ids: Vec::new(),
                track_count: 0,
                created_at: now,
                updated_at: now,
            },
        );
        self.snapshot.updated_at = now;
        self.new_playlist_name.clear();
        self.new_playlist_desc.clear();
        self.sync_shared_snapshot();
    }

    fn add_track_to_playlist(&mut self, playlist_id: &str, track: &VelvaTrack) {
        if let Some(pl) = self
            .snapshot
            .playlists
            .iter_mut()
            .find(|p| p.id == playlist_id)
        {
            if !pl.track_ids.contains(&track.id) {
                pl.track_ids.push(track.id.clone());
                pl.track_count = pl.track_ids.len();
                if pl.cover_uri.is_empty() {
                    if let Some(c) = track.best_cover_url() {
                        pl.cover_uri = c.to_string();
                    }
                }
                pl.updated_at = Utc::now();
            }
        }
        self.status = format!("Añadido \"{}\" a la playlist", track.title);
        let is_liked = self.favorite_ids.contains(&track.id);
        self.record_positive_signal(track, is_liked, true);
    }

    fn scan_path_recursively(&mut self, path: &Path, depth: usize) -> usize {
        let mut seen: std::collections::HashSet<String> =
            self.local_tracks.iter().map(|t| t.id.clone()).collect();
        self.scan_path_recursively_with_seen(path, depth, &mut seen)
    }

    fn scan_path_recursively_with_seen(
        &mut self,
        path: &Path,
        depth: usize,
        seen: &mut std::collections::HashSet<String>,
    ) -> usize {
        if depth > 6 {
            return 0;
        }
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return 0;
        };
        if meta.file_type().is_symlink() {
            return 0;
        }
        let mut added = 0usize;
        if meta.is_file() {
            if let Some(t) = local_track_from_path(path) {
                if seen.insert(t.id.clone()) {
                    Arc::make_mut(&mut self.local_tracks).push(t);
                    added += 1;
                }
            }
        } else if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    added += self.scan_path_recursively_with_seen(&entry.path(), depth + 1, seen);
                }
            }
        }
        added
    }

    fn import_local_path(&mut self) {
        let raw = self.local_import_path.trim().to_string();
        if raw.is_empty() {
            return;
        }
        let path = Path::new(&raw);
        let added = self.scan_path_recursively(path, 0);
        self.status = if added > 0 {
            format!("Importadas {added} pistas locales")
        } else {
            "No se encontraron pistas válidas (.mp3, .m4a, .flac, .wav)".to_string()
        };
    }

    fn pick_and_import_local_folder(&mut self) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("Seleccionar carpeta de música local")
            .pick_folder()
        {
            self.local_import_path = folder.to_string_lossy().to_string();
            self.import_local_path();
        }
    }

    fn start_external_playlist_import(&mut self) {
        let url = self.external_playlist_url.trim().to_string();
        if url.is_empty() || self.external_import_progress.is_some() {
            return;
        }
        self.external_import_progress = Some((0, 1));
        self.status = "Analizando enlace externo...".to_string();
        let cat = self.catalog.clone();
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        let tx_prog = tx.clone();
        self.rt.spawn(async move {
            let res = cat
                .import_external_playlist_url(&url, move |cur, tot| {
                    let _ = tx_prog.send(VelvaAppEvent::ExternalImportProgress(cur, tot));
                })
                .await;
            match res {
                Ok(detail) => {
                    let _ = tx.send(VelvaAppEvent::ExternalPlaylistImported(detail));
                }
                Err(err) => {
                    let _ = tx.send(VelvaAppEvent::Error(err));
                }
            }
        });
    }

    fn sync_shared_snapshot(&mut self) {
        if self.favorite_tracks_view.as_slice() != self.snapshot.favorites.as_slice() {
            self.favorite_tracks_view = Arc::new(self.snapshot.favorites.clone());
        }
        if self.config.track_mixes != self.snapshot.track_mixes {
            self.config
                .track_mixes
                .clone_from(&self.snapshot.track_mixes);
            self.config.save();
        }
        let snap = self.snapshot.clone();
        let revision = self.snapshot_revision.fetch_add(1, Ordering::AcqRel) + 1;
        let latest_revision = Arc::clone(&self.snapshot_revision);
        let serial = Arc::clone(&self.snapshot_sync_lock);
        let shared = Arc::clone(&self.shared_snapshot);
        self.rt.spawn(async move {
            let _guard = serial.lock().await;
            if latest_revision.load(Ordering::Acquire) != revision {
                return;
            }
            VelvaDesktopConfig::save_snapshot(&snap);
            let mut guard = shared.lock().await;
            *guard = snap;
        });
    }

    fn open_track_mix_editor(&mut self, from: &VelvaTrack, to: &VelvaTrack) {
        let mut mix = self
            .snapshot
            .track_mixes
            .iter()
            .find(|mix| mix.from_track_id == from.id && mix.to_track_id == to.id)
            .cloned()
            .unwrap_or_default();
        mix.from_track_id.clone_from(&from.id);
        mix.to_track_id.clone_from(&to.id);
        self.track_mix_editor = Some(mix);
    }

    fn save_track_mix(&mut self, mix: VelvaTrackMix) {
        if let Some(existing) = self.snapshot.track_mixes.iter_mut().find(|existing| {
            existing.from_track_id == mix.from_track_id && existing.to_track_id == mix.to_track_id
        }) {
            *existing = mix;
        } else {
            self.snapshot.track_mixes.push(mix);
        }
        self.snapshot.updated_at = Utc::now();
        self.config
            .track_mixes
            .clone_from(&self.snapshot.track_mixes);
        self.config.save();
        self.sync_shared_snapshot();
    }

    fn render_track_mix_modal(&mut self, ctx: &egui::Context) {
        let Some(mut mix) = self.track_mix_editor.clone() else {
            return;
        };
        let mut open = true;
        let mut save = false;
        let mut preview = false;
        let mut cancel = false;
        let from_track = self
            .audio
            .current_track()
            .filter(|track| track.id == mix.from_track_id)
            .or_else(|| {
                self.queue
                    .iter()
                    .chain(self.snapshot.favorites.iter())
                    .chain(self.local_tracks.iter())
                    .chain(self.trending.iter())
                    .chain(self.search_results.iter())
                    .chain(
                        self.drilldown
                            .as_ref()
                            .and_then(|page| match page {
                                DrilldownPage::Playlist(detail) => Some(detail.tracks.as_slice()),
                                DrilldownPage::Artist(_) => None,
                            })
                            .into_iter()
                            .flatten(),
                    )
                    .find(|track| track.id == mix.from_track_id)
                    .cloned()
            });
        let to_track = self
            .queue
            .iter()
            .chain(self.snapshot.favorites.iter())
            .chain(self.local_tracks.iter())
            .chain(self.trending.iter())
            .chain(self.search_results.iter())
            .chain(
                self.drilldown
                    .as_ref()
                    .and_then(|page| match page {
                        DrilldownPage::Playlist(detail) => Some(detail.tracks.as_slice()),
                        DrilldownPage::Artist(_) => None,
                    })
                    .into_iter()
                    .flatten(),
            )
            .find(|track| track.id == mix.to_track_id)
            .cloned();
        let accent = VelvaTheme::vibrant_accent_color(self.media.ambient.blended_color(false));

        egui::Area::new(egui::Id::new("velva_track_mix_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                let screen = ctx.screen_rect();
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    Color32::from_rgba_unmultiplied(0, 0, 0, 175),
                );
                if ui.allocate_rect(screen, Sense::click()).clicked() {
                    open = false;
                }
            });

        let rt = &self.rt;
        let media = &mut self.media;
        egui::Window::new("Editar transición")
            .id(egui::Id::new("velva_track_mix_editor"))
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .frame(VelvaTheme::elevated_modal_frame().inner_margin(egui::Margin::same(22)))
            .min_width(520.0)
            .max_width(520.0)
            .show(ctx, |ui| {
                ui.set_width(476.0);
                let (header_rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
                let cancel_rect = Rect::from_min_size(
                    header_rect.left_top(),
                    Vec2::new(76.0, header_rect.height()),
                );
                if ui
                    .interact(
                        cancel_rect,
                        ui.make_persistent_id("velva_mix_cancel"),
                        Sense::click(),
                    )
                    .clicked()
                {
                    cancel = true;
                }
                ui.painter().text(
                    cancel_rect.left_center() + Vec2::new(2.0, 0.0),
                    egui::Align2::LEFT_CENTER,
                    "Cancelar",
                    FontId::proportional(13.0),
                    VelvaTheme::TEXT_SECONDARY,
                );

                let save_rect = Rect::from_min_size(
                    Pos2::new(header_rect.right() - 78.0, header_rect.top() + 2.0),
                    Vec2::new(78.0, 32.0),
                );
                let save_resp = ui.interact(
                    save_rect,
                    ui.make_persistent_id("velva_mix_save"),
                    Sense::click(),
                );
                ui.painter()
                    .rect_filled(save_rect, CornerRadius::same(16), Color32::WHITE);
                ui.painter().text(
                    save_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Guardar",
                    VelvaTheme::bold_font_id(13.0),
                    Color32::BLACK,
                );
                if save_resp.clicked() {
                    save = true;
                }
                let center_x = (cancel_rect.right() + save_rect.left()) * 0.5;
                let title_pos = Pos2::new(center_x, header_rect.center().y);
                ui.painter().text(
                    title_pos - Vec2::new(28.0, 0.0),
                    egui::Align2::CENTER_CENTER,
                    "Editar transición",
                    VelvaTheme::bold_font_id(17.0),
                    VelvaTheme::TEXT_PRIMARY,
                );
                let auto_badge = mix.preset == "Auto";
                let badge_text = if auto_badge { "AUTO" } else { "CUSTOM" };
                let badge_rect = Rect::from_center_size(
                    Pos2::new(center_x + 91.0, header_rect.center().y),
                    Vec2::new(if auto_badge { 42.0 } else { 54.0 }, 20.0),
                );
                ui.painter().rect_filled(
                    badge_rect,
                    CornerRadius::same(10),
                    if auto_badge {
                        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 45)
                    } else {
                        VelvaTheme::FILL_DEFAULT
                    },
                );
                ui.painter().text(
                    badge_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    badge_text,
                    VelvaTheme::bold_font_id(9.0),
                    if auto_badge {
                        accent
                    } else {
                        VelvaTheme::TEXT_SECONDARY
                    },
                );
                ui.add_space(12.0);

                let mut paint_track_lane =
                    |ui: &mut Ui, track: Option<&VelvaTrack>, label: &str| {
                        ui.horizontal(|ui| {
                            if let Some(track) = track {
                                let thumb = track
                                    .best_cover_url()
                                    .and_then(|url| media.get_thumb(rt, url));
                                let (cover_rect, _) =
                                    ui.allocate_exact_size(Vec2::splat(38.0), Sense::hover());
                                VelvaTheme::paint_cover_art(
                                    ui,
                                    cover_rect,
                                    9.0,
                                    thumb.as_ref(),
                                    false,
                                    None,
                                );
                                ui.add_space(10.0);
                                ui.vertical(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&track.title)
                                                .size(14.5)
                                                .strong()
                                                .color(VelvaTheme::TEXT_PRIMARY),
                                        )
                                        .truncate(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(track.primary_artist_name())
                                                .size(12.5)
                                                .color(VelvaTheme::TEXT_SECONDARY),
                                        )
                                        .truncate(),
                                    );
                                });
                            } else {
                                ui.add_space(48.0);
                                ui.label(
                                    RichText::new(if label.contains("OUT") {
                                        "Pista saliente"
                                    } else {
                                        "Pista entrante"
                                    })
                                    .color(VelvaTheme::TEXT_MUTED),
                                );
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let badge = egui::Frame::new()
                                    .fill(VelvaTheme::FILL_DEFAULT)
                                    .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(egui::Margin::symmetric(8, 4));
                                badge.show(ui, |ui| {
                                    ui.label(
                                        RichText::new(label)
                                            .size(9.5)
                                            .strong()
                                            .color(VelvaTheme::TEXT_SECONDARY),
                                    );
                                });
                            });
                        });
                    };
                paint_track_lane(ui, from_track.as_ref(), "SALIENTE · OUT");
                ui.add_space(8.0);

                let (wave_rect, wave_resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 168.0),
                    Sense::click_and_drag(),
                );
                ui.painter().rect_filled(
                    wave_rect,
                    CornerRadius::same(16),
                    Color32::from_rgba_unmultiplied(10, 12, 18, 230),
                );
                ui.painter().rect_stroke(
                    wave_rect,
                    CornerRadius::same(16),
                    Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
                    egui::StrokeKind::Inside,
                );
                if let Some(pointer) = wave_resp
                    .interact_pointer_pos()
                    .filter(|_| wave_resp.dragged())
                {
                    mix.entry_offset_ms = (((pointer.x - wave_rect.center().x)
                        / wave_rect.width().max(1.0))
                        * 6_000.0)
                        .round()
                        .clamp(-3_000.0, 3_000.0) as i64;
                    mix.preset = "Custom".to_string();
                }
                let overlap_start = 0.22_f32;
                let overlap_end = 0.78_f32;
                let offset_fraction = mix.entry_offset_ms as f32 / 6_000.0;
                let track_seed = |track_id: &str| {
                    track_id.bytes().fold(2_166_136_261_u32, |hash, byte| {
                        (hash ^ byte as u32).wrapping_mul(16_777_619)
                    })
                };
                let seed_out = track_seed(&mix.from_track_id);
                let seed_in = track_seed(&mix.to_track_id);
                let upper_center = wave_rect.top() + wave_rect.height() * 0.31;
                let lower_center = wave_rect.top() + wave_rect.height() * 0.69;
                let lane_amplitude = wave_rect.height() * 0.17;
                let bar_w = 3.2;
                for idx in 0..64 {
                    let t = idx as f32 / 63.0;
                    let out_x = wave_rect.left() + t * overlap_end * wave_rect.width();
                    let in_t = t * (1.0 - overlap_start) + overlap_start + offset_fraction * 0.18;
                    let in_x = wave_rect.left() + in_t * wave_rect.width();
                    let noise_out =
                        ((seed_out.wrapping_add(idx * 0x9E37) >> 8) & 0xFF) as f32 / 255.0;
                    let noise_in =
                        ((seed_in.wrapping_add(idx * 0x85EB) >> 8) & 0xFF) as f32 / 255.0;
                    let pulse_out = (0.28 + noise_out * 0.72)
                        * (0.72
                            + 0.28
                                * ((idx as f32 * 0.43 + seed_out as f32 * 0.000_001)
                                    .sin()
                                    .abs()));
                    let pulse_in = (0.28 + noise_in * 0.72)
                        * (0.72
                            + 0.28
                                * ((idx as f32 * 0.39 + seed_in as f32 * 0.000_001).sin().abs()));
                    let out_fade = if t > 0.72 { (1.0 - t) / 0.28 } else { 1.0 };
                    let in_fade = if t < 0.28 { t / 0.28 } else { 1.0 };
                    let out_h = (pulse_out * out_fade.max(0.10) * lane_amplitude).max(3.0);
                    let in_h = (pulse_in * in_fade.max(0.10) * lane_amplitude).max(3.0);
                    let out_blend = t >= overlap_start;
                    let in_blend = in_t >= overlap_start && in_t <= overlap_end;
                    let out_color = if out_blend {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 210)
                    } else {
                        VelvaTheme::white_alpha(75)
                    };
                    let in_color = if in_blend {
                        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 230)
                    } else {
                        VelvaTheme::white_alpha(75)
                    };
                    let out_rect = Rect::from_center_size(
                        Pos2::new(out_x, upper_center),
                        Vec2::new(bar_w, out_h),
                    );
                    let in_rect = Rect::from_center_size(
                        Pos2::new(in_x, lower_center),
                        Vec2::new(bar_w, in_h),
                    );
                    if wave_rect.contains(out_rect.center()) {
                        ui.painter()
                            .rect_filled(out_rect, CornerRadius::same(2), out_color);
                    }
                    if wave_rect.contains(in_rect.center()) {
                        ui.painter()
                            .rect_filled(in_rect, CornerRadius::same(2), in_color);
                    }
                }

                let volume_curve = |t: f32, incoming: bool| {
                    let mode = mix.volume_mode.as_str();
                    let preset = mix.preset.as_str();
                    let t = t.clamp(0.0, 1.0);
                    if mode == "Fade in / Cut" || mode == "Cut" {
                        if incoming {
                            if t > 0.16 {
                                1.0
                            } else {
                                0.0
                            }
                        } else if t < 0.84 {
                            1.0
                        } else {
                            0.0
                        }
                    } else {
                        let curved = match preset {
                            "Fade" => t,
                            "Rise" => t * t,
                            "Blend" => t * t * (3.0 - 2.0 * t),
                            _ => t,
                        };
                        let amount = if mode == "Overlap" {
                            0.35 + curved * 0.65
                        } else {
                            curved
                        };
                        if incoming {
                            amount
                        } else {
                            1.0 - amount
                        }
                    }
                };
                for idx in 0..32 {
                    let t0 = idx as f32 / 31.0;
                    let t1 = (idx + 1) as f32 / 31.0;
                    let x0 = wave_rect.left()
                        + (overlap_start + t0 * (overlap_end - overlap_start)) * wave_rect.width();
                    let x1 = wave_rect.left()
                        + (overlap_start + t1 * (overlap_end - overlap_start)) * wave_rect.width();
                    let out_y0 =
                        upper_center + (0.5 - volume_curve(t0, false)) * lane_amplitude * 1.65;
                    let out_y1 =
                        upper_center + (0.5 - volume_curve(t1, false)) * lane_amplitude * 1.65;
                    let in_y0 =
                        lower_center + (0.5 - volume_curve(t0, true)) * lane_amplitude * 1.65;
                    let in_y1 =
                        lower_center + (0.5 - volume_curve(t1, true)) * lane_amplitude * 1.65;
                    ui.painter().line_segment(
                        [Pos2::new(x0, out_y0), Pos2::new(x1, out_y1)],
                        Stroke::new(2.4_f32, Color32::WHITE),
                    );
                    ui.painter().line_segment(
                        [Pos2::new(x0, in_y0), Pos2::new(x1, in_y1)],
                        Stroke::new(2.4_f32, accent),
                    );
                }

                ui.painter().line_segment(
                    [
                        Pos2::new(wave_rect.left() + 10.0, wave_rect.center().y),
                        Pos2::new(wave_rect.right() - 10.0, wave_rect.center().y),
                    ],
                    Stroke::new(1.0_f32, VelvaTheme::white_alpha(26)),
                );
                let duration_label = format!(
                    "{} compases · {:.1} s",
                    (mix.overlap_secs / 2.0).round().max(1.0) as u32,
                    mix.overlap_secs
                );
                let pill_rect = Rect::from_center_size(
                    Pos2::new(wave_rect.center().x, wave_rect.bottom() - 16.0),
                    Vec2::new(224.0, 28.0),
                );
                ui.painter().rect_filled(
                    pill_rect,
                    CornerRadius::same(14),
                    Color32::from_rgba_unmultiplied(9, 11, 17, 245),
                );
                ui.painter().rect_stroke(
                    pill_rect,
                    CornerRadius::same(14),
                    Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
                    egui::StrokeKind::Inside,
                );
                ui.painter().text(
                    pill_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    duration_label,
                    FontId::proportional(11.5),
                    VelvaTheme::TEXT_PRIMARY,
                );
                let minus_rect = Rect::from_center_size(
                    Pos2::new(pill_rect.left() + 17.0, pill_rect.center().y),
                    Vec2::splat(26.0),
                );
                let plus_rect = Rect::from_center_size(
                    Pos2::new(pill_rect.right() - 17.0, pill_rect.center().y),
                    Vec2::splat(26.0),
                );
                for (rect, label) in [(minus_rect, "−"), (plus_rect, "+")] {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        label,
                        VelvaTheme::bold_font_id(14.0),
                        Color32::WHITE,
                    );
                }
                if wave_resp.clicked() {
                    if let Some(pointer) = wave_resp.interact_pointer_pos() {
                        if minus_rect.contains(pointer) {
                            mix.overlap_secs = (mix.overlap_secs - 0.5).max(1.0);
                            mix.preset = "Custom".to_string();
                        } else if plus_rect.contains(pointer) {
                            mix.overlap_secs = (mix.overlap_secs + 0.5).min(12.0);
                            mix.preset = "Custom".to_string();
                        }
                    }
                }
                ui.add_space(8.0);
                paint_track_lane(ui, to_track.as_ref(), "ENTRANTE · IN");

                ui.add_space(16.0);
                let card_gap = 8.0;
                let card_width = (ui.available_width() - card_gap * 2.0) / 3.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = card_gap;
                    let card = |ui: &mut Ui, title: &str, value: &str, id: &str| {
                        let (rect, response) =
                            ui.allocate_exact_size(Vec2::new(card_width, 54.0), Sense::click());
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(12),
                            Color32::from_rgba_unmultiplied(21, 24, 32, 235),
                        );
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(12),
                            Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
                            egui::StrokeKind::Inside,
                        );
                        ui.painter().text(
                            rect.left_top() + Vec2::new(12.0, 8.0),
                            egui::Align2::LEFT_TOP,
                            title,
                            FontId::proportional(10.5),
                            VelvaTheme::TEXT_SECONDARY,
                        );
                        ui.painter().text(
                            rect.left_bottom() + Vec2::new(12.0, -9.0),
                            egui::Align2::LEFT_BOTTOM,
                            value,
                            VelvaTheme::bold_font_id(11.5),
                            VelvaTheme::TEXT_PRIMARY,
                        );
                        response.on_hover_text(id).clicked()
                    };
                    let volume_display = match mix.volume_mode.as_str() {
                        "Crossfade" | "Smooth crossfade" => "Smooth crossfade",
                        "Cut" | "Fade in / Cut" => "Fade in / Cut",
                        _ => "Overlap",
                    };
                    if card(ui, "Volume", volume_display, "Change volume transition") {
                        mix.volume_mode = match volume_display {
                            "Overlap" => "Smooth crossfade",
                            "Smooth crossfade" => "Fade in / Cut",
                            _ => "Overlap",
                        }
                        .to_string();
                        mix.preset = "Custom".to_string();
                    }
                    let eq_display = match mix.eq_mode.as_str() {
                        "End bass swap" | "Center bass swap" => "Center bass swap",
                        "Low cut" => "Low cut",
                        _ => "Flat",
                    };
                    if card(ui, "EQ", eq_display, "Change EQ transition") {
                        mix.eq_mode = match eq_display {
                            "Center bass swap" => "Low cut",
                            "Low cut" => "Flat",
                            _ => "Center bass swap",
                        }
                        .to_string();
                        mix.preset = "Custom".to_string();
                    }
                    if card(ui, "Effects", &mix.effect_mode, "Change transition effect") {
                        mix.effect_mode = match mix.effect_mode.as_str() {
                            "Low pass" => "Echo out",
                            "Echo out" => "None",
                            _ => "Low pass",
                        }
                        .to_string();
                        mix.preset = "Custom".to_string();
                    }
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for preset in ["Auto", "Fade", "Rise", "Blend"] {
                        let label = if preset == "Auto" { "✦ Auto" } else { preset };
                        let active = mix.preset == preset;
                        if ui
                            .add_sized(
                                [72.0, 30.0],
                                egui::Button::new(RichText::new(label).size(11.5).strong().color(
                                    if active {
                                        Color32::BLACK
                                    } else {
                                        VelvaTheme::TEXT_SECONDARY
                                    },
                                ))
                                .fill(if active {
                                    Color32::WHITE
                                } else {
                                    Color32::from_rgba_unmultiplied(23, 26, 34, 235)
                                })
                                .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER))
                                .corner_radius(CornerRadius::same(15)),
                            )
                            .clicked()
                        {
                            mix.preset = preset.to_string();
                            match preset {
                                "Auto" => {
                                    mix.overlap_secs = 4.0;
                                    mix.volume_mode = "Overlap".to_string();
                                    mix.eq_mode = "Center bass swap".to_string();
                                    mix.effect_mode = "Low pass".to_string();
                                }
                                "Fade" => {
                                    mix.overlap_secs = 4.0;
                                    mix.volume_mode = "Smooth crossfade".to_string();
                                    mix.eq_mode = "Low cut".to_string();
                                    mix.effect_mode = "Echo out".to_string();
                                }
                                "Rise" => {
                                    mix.overlap_secs = 6.0;
                                    mix.volume_mode = "Smooth crossfade".to_string();
                                    mix.eq_mode = "Center bass swap".to_string();
                                    mix.effect_mode = "Low pass".to_string();
                                }
                                "Blend" => {
                                    mix.overlap_secs = 8.0;
                                    mix.volume_mode = "Overlap".to_string();
                                    mix.eq_mode = "Flat".to_string();
                                    mix.effect_mode = "None".to_string();
                                }
                                _ => {}
                            }
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("▶ Preview 8s")
                                        .size(12.0)
                                        .strong()
                                        .color(VelvaTheme::TEXT_PRIMARY),
                                )
                                .fill(Color32::from_rgba_unmultiplied(
                                    accent.r(),
                                    accent.g(),
                                    accent.b(),
                                    42,
                                ))
                                .stroke(Stroke::new(1.0_f32, accent))
                                .corner_radius(CornerRadius::same(16)),
                            )
                            .clicked()
                        {
                            preview = true;
                        }
                    });
                });
            });

        if cancel {
            open = false;
        }
        if preview {
            if let Some(track) = from_track {
                let preview_position = track.duration_ms.saturating_sub(8_000);
                if self.audio.current_track().map(|current| current.id) == Some(track.id.clone()) {
                    if let Err(error) = self.audio.seek_ms(preview_position) {
                        self.status = format!("No se pudo iniciar la previsualización: {error}");
                    }
                } else {
                    self.play_track_at(track, preview_position);
                }
            } else {
                self.status = "No se encontró la pista saliente para previsualizar".to_string();
            }
        }
        if save {
            self.save_track_mix(mix.clone());
            open = false;
        }
        self.track_mix_editor = open.then_some(mix);
    }

    fn stop_lan_server(&mut self) {
        if let Some(mut srv) = self.lan_server.take() {
            srv.stop();
            self.status = "Servidor Wi-Fi LAN detenido".to_string();
        }
    }

    fn start_lan_server(&mut self) {
        self.lan_start_attempted = true;
        self.stop_lan_server();
        let port = self.lan_port_input.trim().parse::<u16>().unwrap_or(7474);
        let pin = generate_pairing_pin();
        let shared = Arc::clone(&self.shared_snapshot);
        let tx = RepaintSender {
            tx: self.tx.clone(),
            ctx: self.egui_ctx.clone(),
        };
        let activity_ctx = self.egui_ctx.clone();
        let on_activity: Arc<dyn Fn() + Send + Sync> =
            Arc::new(move || activity_ctx.request_repaint());
        self.busy = true;
        self.rt.spawn(async move {
            match VelvaLanSyncServer::start(
                port,
                "Velva Desktop".to_string(),
                pin,
                shared,
                Some(on_activity),
            )
            .await
            {
                Ok(srv) => {
                    let _ = tx.send(VelvaAppEvent::LanHostStarted(srv));
                }
                Err(e) => {
                    let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                }
            }
        });
    }

    fn poll_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            self.busy = false;
            match ev {
                VelvaAppEvent::TrendingLoaded(tracks) => {
                    self.trending = tracks;
                    self.rebuild_wave_cache();
                    self.status = format!("{} pistas en Tendencias", self.trending.len());
                    self.refresh_recommendations();
                    self.save_home_cache_bg();
                }
                VelvaAppEvent::MixLoaded(mix_num, tracks) => {
                    self.mix_cache.insert(mix_num, tracks);
                    self.status = format!("Mix {mix_num} listo");
                    self.save_home_cache_bg();
                }
                VelvaAppEvent::SearchLoaded(tracks, mut artists) => {
                    for art in &mut artists {
                        if art.avatar_url.trim().is_empty() {
                            if let Some(cover) = tracks.iter().find_map(|t| {
                                t.artists
                                    .iter()
                                    .any(|a| a.name.eq_ignore_ascii_case(&art.name))
                                    .then(|| t.best_cover_url().map(|u| u.to_string()))
                                    .flatten()
                            }) {
                                art.avatar_url = cover;
                            }
                        }
                    }
                    self.search_results = Arc::new(tracks);
                    self.artist_results = artists;
                    self.search_loaded_at = Some(Instant::now());
                    self.status = format!("{} resultados encontrados", self.search_results.len());
                }
                VelvaAppEvent::RecommendationsLoaded(bundle) => {
                    self.recommendations = Some(Arc::new(bundle));
                    self.rebuild_wave_cache();
                    self.save_home_cache_bg();
                }
                VelvaAppEvent::RadioLoaded(tracks) => {
                    self.queue = tracks;
                    self.queue_index = 0;
                    if let Some(first) = self.queue.first().cloned() {
                        self.play_track(first);
                    }
                    self.sync_bg_queue();
                }
                VelvaAppEvent::AutoplayAppended(seed_id, follow_ups) => {
                    if self.queue.get(self.queue_index).map(|t| t.id.as_str())
                        == Some(seed_id.as_str())
                    {
                        self.queue.truncate(self.queue_index + 1);
                        self.queue.extend(follow_ups);
                        self.prefetched_next_id.clear();
                    }
                    self.sync_bg_queue();
                }
                VelvaAppEvent::ArtistLoaded(Some(profile)) => {
                    self.drilldown = Some(DrilldownPage::Artist(profile));
                    self.player_ui.fullscreen_open = false;
                }
                VelvaAppEvent::ArtistLoaded(None) => {
                    self.status = "No se encontró perfil del artista".to_string();
                }
                VelvaAppEvent::PlaylistLoaded(Some(detail)) => {
                    self.drilldown = Some(DrilldownPage::Playlist(detail));
                    self.player_ui.fullscreen_open = false;
                }
                VelvaAppEvent::PlaylistLoaded(None) => {
                    self.status = "No se encontró el álbum o playlist".to_string();
                }
                VelvaAppEvent::LyricsLoaded(tid, parsed) => {
                    if self.audio.current_track().map(|t| t.id) == Some(tid.clone())
                        || self.lyrics_track_id.is_empty()
                    {
                        self.lyrics_track_id = tid;
                        self.lyrics = Some(parsed);
                    }
                }
                VelvaAppEvent::PlaybackStarted(track) => {
                    self.was_playing = true;
                    self.tracked_track = Some(track.clone());
                    self.active_listen_ms = 0;
                    self.last_listen_tick = Some(Instant::now());
                    self.status = format!(
                        "Reproduciendo: {} — {}",
                        track.title,
                        track.primary_artist_name()
                    );
                    self.push_playback_state();
                }
                VelvaAppEvent::BackgroundTrackAdvanced(idx, track) => {
                    self.queue_index = idx;
                    self.was_playing = true;
                    self.busy = false;
                    self.prefetched_next_id.clear();
                    self.flush_track_telemetry(true);
                    self.tracked_track = Some(track.clone());
                    self.active_listen_ms = 0;
                    self.last_listen_tick = Some(Instant::now());
                    self.player_ui.reset_for_new_track();
                    self.status = format!(
                        "Reproduciendo: {} — {}",
                        track.title,
                        track.primary_artist_name()
                    );
                    self.push_playback_state();
                    self.sync_bg_queue();
                }
                VelvaAppEvent::TrackEnded => {
                    if self.was_playing {
                        self.was_playing = false;
                        self.play_next(false);
                    }
                }
                VelvaAppEvent::SignedIn(session) => {
                    self.sync_error.clear();
                    VelvaDesktopConfig::save_session(&session);
                    self.status = format!(
                        "Conectado como {}",
                        session.email.as_deref().unwrap_or(&session.user_id)
                    );
                    self.session = Some(session);
                    self.poll_playback_state();
                }
                VelvaAppEvent::SyncPulled(Some(remote)) => {
                    self.sync_error.clear();
                    self.snapshot = VelvaSnapshot::merge(self.snapshot.clone(), remote);
                    self.favorite_ids = self
                        .snapshot
                        .favorites
                        .iter()
                        .map(|t| t.id.clone())
                        .collect();
                    self.last_sync_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
                    self.status = format!("Nube sincronizada ({})", self.last_sync_at);
                    self.sync_shared_snapshot();
                    self.rebuild_wave_cache();
                    self.refresh_recommendations();
                }
                VelvaAppEvent::SyncPulled(None) => {
                    self.status = "No hay snapshot remoto en la nube".to_string();
                }
                VelvaAppEvent::SyncPushed(ts) => {
                    self.sync_error.clear();
                    self.last_sync_at = ts;
                    self.status = format!("Respaldo subido ({})", self.last_sync_at);
                }
                VelvaAppEvent::LanHostStarted(srv) => {
                    self.status =
                        format!("QR & Host Wi-Fi activo ({}) | PIN {}", srv.addr, srv.pin);
                    self.lan_port_input = srv.port.to_string();
                    self.lan_server = Some(srv);
                    self.push_playback_state();
                }
                VelvaAppEvent::LanSynced(merged) => {
                    self.sync_error.clear();
                    self.snapshot = merged;
                    self.favorite_ids = self
                        .snapshot
                        .favorites
                        .iter()
                        .map(|t| t.id.clone())
                        .collect();
                    self.last_sync_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
                    self.status = "Sincronización Wi-Fi completada".to_string();
                    self.sync_shared_snapshot();
                    self.rebuild_wave_cache();
                }
                VelvaAppEvent::QrAuthReceived(payload) => {
                    self.sync_error.clear();
                    if let Some(sess) = payload.session {
                        VelvaDesktopConfig::save_session(&sess);
                        self.session = Some(sess);
                    }
                    self.snapshot = payload.snapshot;
                    self.favorite_ids = self
                        .snapshot
                        .favorites
                        .iter()
                        .map(|t| t.id.clone())
                        .collect();
                    self.last_sync_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
                    self.config.onboarding_seen = true;
                    self.config.save();
                    if let Some(peer_ip) = payload.peer_ip.as_deref() {
                        if self.lan_peer_input.trim().is_empty() {
                            let port = self
                                .lan_server
                                .as_ref()
                                .map(|server| server.port)
                                .unwrap_or(7474);
                            self.lan_peer_input = format!("{peer_ip}:{port}");
                        }
                    }
                    self.remote_playback = payload.playback_state.or_else(|| {
                        let track_json = self
                            .audio
                            .current_track()
                            .and_then(|track| serde_json::to_string(&track).ok());
                        Some(VelvaPlaybackState {
                            user_id: self
                                .session
                                .as_ref()
                                .map(|session| session.user_id.clone())
                                .unwrap_or_default(),
                            device_id: "velva-harmonyos-lan".to_string(),
                            device_name: "Velva HarmonyOS".to_string(),
                            track_json,
                            position_ms: self.audio.position_ms(),
                            is_playing: false,
                            speed: self.audio.speed(),
                            queue: self.queue.clone(),
                            queue_index: self.queue_index,
                            target_device_id: None,
                            updated_at: Utc::now(),
                        })
                    });
                    self.remote_playback_track = self
                        .remote_playback
                        .as_ref()
                        .and_then(|state| state.track_json.as_deref())
                        .and_then(|json| serde_json::from_str::<VelvaTrack>(json).ok());
                    self.sync_modal_open = false;
                    self.status = "¡Celular vinculado por QR con éxito!".to_string();
                    self.sync_shared_snapshot();
                    self.rebuild_wave_cache();
                    self.refresh_recommendations();
                    self.push_playback_state();
                    if self.session.is_some() {
                        self.poll_playback_state();
                    }
                }
                VelvaAppEvent::ExternalImportProgress(cur, tot) => {
                    self.external_import_progress = Some((cur, tot));
                    self.status = format!("Importando {cur}/{tot} canciones...");
                }
                VelvaAppEvent::ExternalPlaylistImported(detail) => {
                    self.external_import_progress = None;
                    self.external_playlist_url.clear();
                    let now = Utc::now();
                    let track_ids: Vec<String> =
                        detail.tracks.iter().map(|t| t.id.clone()).collect();
                    let cover_uri = detail.cover_url.clone().unwrap_or_default();
                    for t in &detail.tracks {
                        if self.local_tracks.iter().all(|x| x.id != t.id)
                            && self.trending.iter().all(|x| x.id != t.id)
                        {
                            Arc::make_mut(&mut self.local_tracks).push(t.clone());
                        }
                    }
                    let new_pl = VelvaPlaylist {
                        id: detail.id.clone(),
                        name: detail.title.clone(),
                        description: detail.description.clone(),
                        cover_uri,
                        track_count: track_ids.len(),
                        track_ids,
                        created_at: now,
                        updated_at: now,
                    };
                    self.snapshot.playlists.insert(0, new_pl);
                    self.snapshot.updated_at = now;
                    self.sync_shared_snapshot();
                    self.status = format!(
                        "Playlist \"{}\" importada ({} canciones)",
                        detail.title,
                        detail.tracks.len()
                    );
                    self.drilldown = Some(DrilldownPage::Playlist(detail));
                }
                VelvaAppEvent::Error(err) => {
                    self.external_import_progress = None;
                    self.sync_error = err.clone();
                    self.status = format!("Error: {err}");
                }
                VelvaAppEvent::ArchiveExported(path) => {
                    self.sync_error.clear();
                    self.status = format!("Archivo .velva exportado: {path}");
                }
                VelvaAppEvent::ArchiveImported(arch) => {
                    self.sync_error.clear();
                    self.snapshot = VelvaSnapshot::merge(self.snapshot.clone(), arch.snapshot);
                    self.favorite_ids = self
                        .snapshot
                        .favorites
                        .iter()
                        .map(|t| t.id.clone())
                        .collect();
                    self.last_sync_at = Utc::now().format("%Y-%m-%d %H:%M UTC").to_string();
                    self.status = format!("Importado .velva desde {}", arch.device_name);
                    self.sync_shared_snapshot();
                    self.rebuild_wave_cache();
                }
                VelvaAppEvent::RemotePlaybackPulled(maybe_state, direct) => {
                    if let Some(state) = maybe_state {
                        let target = state.target_device_id.as_deref();
                        let is_direct_transfer = direct
                            || target == Some(self.config.device_id.as_str())
                            || target == Some("velva-desktop")
                            || target
                                .map(|target| {
                                    target.starts_with("lan_") || target.contains("desktop")
                                })
                                .unwrap_or(false);
                        if is_direct_transfer {
                            self.resume_remote_playback(&state);
                            self.remote_playback = None;
                            self.remote_playback_track = None;
                            continue;
                        }
                        if !state.is_playing
                            && self
                                .last_remote_transfer_at
                                .is_some_and(|at| at.elapsed() < Duration::from_secs(4))
                        {
                            continue;
                        }
                        let recent = Utc::now()
                            .signed_duration_since(state.updated_at)
                            .num_milliseconds()
                            .abs()
                            <= 20_000;
                        if state.device_id != self.config.device_id {
                            if state.is_playing && recent {
                                let is_newer = match self.last_local_push_at {
                                    Some(local_ts) => state.updated_at > local_ts,
                                    None => true,
                                };
                                let local_playing =
                                    self.audio.status() == VelvaPlaybackStatus::Playing;
                                if local_playing && is_newer {
                                    self.audio.pause();
                                    let dev_name = if state.device_name.trim().is_empty() {
                                        "Velva HarmonyOS".to_string()
                                    } else {
                                        state.device_name.clone()
                                    };
                                    self.status = format!("Reproduciendo en {dev_name}");
                                }
                            }
                            self.remote_playback_track = state
                                .track_json
                                .as_deref()
                                .and_then(|json| serde_json::from_str::<VelvaTrack>(json).ok());
                            self.remote_playback = Some(state);
                        }
                    }
                }
            }
        }
        if let Some(server) = &self.lan_server {
            if let Ok(mut pending) = server.pending_playback.try_lock() {
                if let Some(state) = pending.take() {
                    let direct = state.target_device_id.as_deref() == Some("velva-desktop");
                    let _ = self
                        .tx
                        .send(VelvaAppEvent::RemotePlaybackPulled(Some(state), direct));
                }
            }
        }
    }

    fn apply_player_actions(&mut self, actions: Vec<PlayerAction>) {
        let mut should_push = false;
        for act in actions {
            match act {
                PlayerAction::TogglePlayPause => {
                    match self.audio.status() {
                        VelvaPlaybackStatus::Playing => self.audio.pause(),
                        VelvaPlaybackStatus::Paused => self.audio.resume(),
                        _ => {
                            if let Some(t) = self
                                .audio
                                .current_track()
                                .or_else(|| self.queue.first().cloned())
                            {
                                self.play_track(t);
                            }
                        }
                    }
                    should_push = true;
                }
                PlayerAction::Next => self.play_next(true),
                PlayerAction::Prev => self.play_prev(),
                PlayerAction::SeekMs(ms) => {
                    let _ = self.audio.seek_ms(ms);
                    should_push = true;
                }
                PlayerAction::SetVolume(v) => self.audio.set_volume(v),
                PlayerAction::SetSpeed(s) => {
                    self.audio.set_speed(s);
                    should_push = true;
                }
                PlayerAction::ToggleShuffle => {
                    self.is_shuffle = !self.is_shuffle;
                    self.prefetched_next_id.clear();
                    self.sync_bg_queue();
                }
                PlayerAction::CycleRepeat => {
                    self.repeat_mode = match self.repeat_mode {
                        VelvaRepeatMode::Off => VelvaRepeatMode::All,
                        VelvaRepeatMode::All => VelvaRepeatMode::One,
                        VelvaRepeatMode::One => VelvaRepeatMode::Off,
                    };
                    self.sync_bg_queue_with_shuffle_reset(false);
                }
                PlayerAction::ToggleLike(t) => self.toggle_like(&t),
                PlayerAction::StartRadio(t) => self.start_radio(t),
                PlayerAction::OpenFullscreen => self.player_ui.fullscreen_open = true,
                PlayerAction::CloseFullscreen => self.player_ui.fullscreen_open = false,
                PlayerAction::OpenArtist(name, bid) => self.open_artist(name, bid),
                PlayerAction::EditTrackMix(from, to) => {
                    self.open_track_mix_editor(&from, &to);
                }
                PlayerAction::PlayQueueIndex(idx) => {
                    if let Some(t) = self.queue.get(idx).cloned() {
                        self.queue_index = idx;
                        self.play_track(t);
                    }
                }
                PlayerAction::RemoveQueueIndex(idx) => {
                    if idx < self.queue.len() {
                        self.queue.remove(idx);
                        if self.queue.is_empty() {
                            self.queue_index = 0;
                            self.audio.stop();
                        } else if idx < self.queue_index {
                            self.queue_index -= 1;
                        } else if idx == self.queue_index {
                            if self.queue_index >= self.queue.len() {
                                self.queue_index = 0;
                            }
                            if let Some(next_t) = self.queue.get(self.queue_index).cloned() {
                                self.play_track(next_t);
                            }
                        }
                        self.prefetched_next_id.clear();
                        self.sync_bg_queue();
                    }
                }
                PlayerAction::SaveCoverPreset(preset) => {
                    self.config.set_cover_size_preset(preset);
                    self.config.save();
                }
                PlayerAction::CycleSkyMode => {
                    self.config.accent_tint_mode = match self.config.accent_tint_mode {
                        AccentTintMode::AutoSky => AccentTintMode::StarryNight,
                        AccentTintMode::StarryNight => AccentTintMode::PureBlack,
                        AccentTintMode::PureBlack => AccentTintMode::Dynamic,
                        _ => AccentTintMode::AutoSky,
                    };
                    self.config.save();
                }
                PlayerAction::TransferPlaybackToDevice {
                    target_device_id,
                    target_device_name,
                    target_peer,
                } => {
                    let cur_track = self.audio.current_track();
                    let cur_spd = self.audio.speed();
                    let extrapolated_pos = self
                        .last_local_push_at
                        .map(|updated_at| {
                            let elapsed_ms = Utc::now()
                                .signed_duration_since(updated_at)
                                .num_milliseconds()
                                .max(0) as u64;
                            self.last_local_position_ms.saturating_add(
                                (elapsed_ms as f64 * cur_spd.max(0.0) as f64) as u64,
                            )
                        })
                        .unwrap_or_default();
                    let cur_pos = self.audio.position_ms().max(extrapolated_pos);

                    self.audio.pause();
                    self.player_ui.devices_popover_open = false;
                    self.status = format!("Reproduciendo en {target_device_name}");

                    let now = Utc::now();
                    self.last_local_push_at = Some(now);
                    self.last_local_position_ms = cur_pos;
                    let state = VelvaPlaybackState {
                        user_id: self
                            .session
                            .as_ref()
                            .map(|session| session.user_id.clone())
                            .unwrap_or_default(),
                        device_id: if target_device_id.is_empty() {
                            self.config.device_id.clone()
                        } else {
                            target_device_id.clone()
                        },
                        device_name: target_device_name,
                        track_json: cur_track
                            .as_ref()
                            .and_then(|t| serde_json::to_string(t).ok()),
                        position_ms: cur_pos,
                        is_playing: true,
                        speed: cur_spd,
                        queue: self.queue.clone(),
                        queue_index: self.queue_index,
                        target_device_id: Some(if target_device_id.is_empty() {
                            "velva-harmony-lan".to_string()
                        } else {
                            target_device_id
                        }),
                        updated_at: now,
                    };
                    if let Some(server) = &self.lan_server {
                        let local_playback = Arc::clone(&server.local_playback);
                        let local_state = state.clone();
                        self.rt.spawn(async move {
                            *local_playback.lock().await = Some(local_state);
                        });
                    }

                    let default_port = self
                        .lan_server
                        .as_ref()
                        .map(|server| server.port)
                        .unwrap_or(7474);
                    let resolved_peer = target_peer
                        .map(|peer| peer.trim().to_string())
                        .filter(|peer| !peer.is_empty())
                        .or_else(|| {
                            self.lan_server.as_ref().and_then(|s| {
                                s.last_peer_ip.try_lock().ok().and_then(|g| g.clone())
                            })
                        })
                        .and_then(|peer| normalize_lan_peer_addr(&peer, default_port));
                    let resolved_pin = if !self.lan_pin_input.trim().is_empty() {
                        Some(self.lan_pin_input.trim().to_string())
                    } else {
                        self.lan_server.as_ref().map(|s| s.pin.clone())
                    };
                    if let (Some(peer_host_port), Some(pin)) = (resolved_peer, resolved_pin) {
                        let peer_state = state.clone();
                        self.rt.spawn(async move {
                            if let Err(err) = velva_core::VelvaLanSyncServer::push_playback_to_peer(
                                &peer_host_port,
                                &pin,
                                &peer_state,
                            )
                            .await
                            {
                                eprintln!(
                                    "[velva-lan] push_playback_to_peer({peer_host_port}) failed: {err}"
                                );
                            }
                        });
                    }

                    if let Some(session) = self.session.clone() {
                        let client = self.supabase.clone();
                        self.rt.spawn(async move {
                            let _ = client.push_playback_state(&session, &state).await;
                        });
                    }
                }
            }
        }
        if should_push {
            self.push_playback_state();
        }
    }

    fn apply_deferred(&mut self, deferred: Vec<DeferredAction>) {
        for act in deferred {
            match act {
                DeferredAction::PlayTrackInList(t, list) => self.play_track_in_context(t, list),
                DeferredAction::PlayFromSearchAutoplay(t) => self.play_from_search_with_autoplay(t),
                DeferredAction::StartRadio(t) => self.start_radio(t),
                DeferredAction::ToggleLike(t) => self.toggle_like(&t),
                DeferredAction::OpenArtist(name, bid) => self.open_artist(name, bid),
                DeferredAction::OpenRemotePlaylist(pid) => self.open_remote_playlist(pid),
                DeferredAction::OpenUserPlaylist(pl) => self.open_user_playlist(pl),
                DeferredAction::AddTrackToPlaylist(pid, t) => self.add_track_to_playlist(&pid, &t),
            }
        }
    }
}
impl VelvaDesktopApp {
    #[allow(clippy::too_many_arguments)]
    fn render_track_row(
        &mut self,
        ui: &mut Ui,
        track: &VelvaTrack,
        index: Option<usize>,
        context_list: &[VelvaTrack],
        current_track_id: Option<&str>,
        cur_status: VelvaPlaybackStatus,
        from_search: bool,
        deferred: &mut Vec<DeferredAction>,
    ) {
        let (base_row_rect, row_resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 66.0), Sense::click());
        if !ui.is_rect_visible(base_row_rect) {
            ui.add_space(3.0);
            return;
        }
        let is_liked = self.favorite_ids.contains(&track.id);
        let is_current = current_track_id == Some(track.id.as_str());
        let is_minimized = ui.ctx().input(|i| i.viewport().minimized.unwrap_or(false));

        let row_id = ui.make_persistent_id(("velva_row_hover", &track.id, index));
        let was_hovered = ui
            .ctx()
            .data(|d| d.get_temp::<bool>(row_id).unwrap_or(false));
        let hover_t = ui.ctx().animate_bool_with_time(
            row_id.with("anim"),
            was_hovered,
            if self.power_saver { 0.0 } else { 0.14 },
        );

        let (stagger_dy, stagger_alpha) = if from_search && !self.power_saver {
            if let Some(loaded_at) = self.search_loaded_at {
                let delay = (index.unwrap_or(0).min(24) as f32) * 0.018;
                let elapsed = (loaded_at.elapsed().as_secs_f32() - delay).max(0.0);
                let prog = (elapsed / 0.24).clamp(0.0, 1.0);
                if prog < 1.0 && !is_minimized {
                    ui.ctx().request_repaint_after(Duration::from_millis(16));
                }
                let eased = ease_out_cubic_bezier(prog);
                ((1.0 - eased) * 12.0, 0.15 + 0.85 * eased)
            } else {
                (0.0, 1.0)
            }
        } else {
            (0.0, 1.0)
        };

        let row_rect = base_row_rect.translate(Vec2::new(0.0, stagger_dy));
        ui.set_opacity(ui.opacity() * stagger_alpha);
        let is_hovered = ui.rect_contains_pointer(row_rect);
        let rad = CornerRadius::same(VelvaTheme::RADIUS_ROW as u8);
        if is_current {
            let dom = self.media.ambient.blended_color(self.power_saver);
            let accent_col = VelvaTheme::vibrant_accent_color(dom);
            ui.painter().rect_filled(
                row_rect,
                rad,
                Color32::from_rgba_unmultiplied(accent_col.r(), accent_col.g(), accent_col.b(), 22),
            );
            ui.painter().rect_stroke(
                row_rect,
                rad,
                Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        accent_col.r(),
                        accent_col.g(),
                        accent_col.b(),
                        75,
                    ),
                ),
                egui::StrokeKind::Inside,
            );
        } else if hover_t > 0.01 {
            let bg =
                crate::media::lerp_color(Color32::TRANSPARENT, VelvaTheme::FILL_HOVER, hover_t);
            ui.painter().rect_filled(row_rect, rad, bg);
            ui.painter().rect_stroke(
                row_rect,
                rad,
                Stroke::new(1.0_f32, VelvaTheme::white_alpha((hover_t * 22.0) as u8)),
                egui::StrokeKind::Inside,
            );
        }

        let mut cov_clicked = false;
        let mut action_consumed = false;

        ui.scope_builder(
            egui::UiBuilder::new().max_rect(row_rect.shrink2(Vec2::new(8.0, 7.0))),
            |ui| {
                ui.horizontal(|ui| {
                    if let Some(idx) = index {
                        let (idx_r, _) =
                            ui.allocate_exact_size(Vec2::new(26.0, 50.0), Sense::hover());
                        ui.painter().text(
                            idx_r.center(),
                            egui::Align2::CENTER_CENTER,
                            format!("{}", idx + 1),
                            FontId::proportional(14.0),
                            Color32::from_rgb(0x71, 0x71, 0x7A),
                        );
                    }

                    let cover_tex = track
                        .best_cover_url()
                        .and_then(|u| self.media.get_thumb(&self.rt, u));
                    let (cov_r, cov_resp) =
                        ui.allocate_exact_size(Vec2::splat(50.0), Sense::click());
                    let overlay = if is_current {
                        Some(cur_status == VelvaPlaybackStatus::Playing)
                    } else if cov_resp.hovered() || is_hovered {
                        Some(false)
                    } else {
                        None
                    };
                    VelvaTheme::paint_cover_art(
                        ui,
                        cov_r,
                        11.0,
                        cover_tex.as_ref(),
                        false,
                        overlay,
                    );
                    if cov_resp.clicked() {
                        cov_clicked = true;
                        action_consumed = true;
                    }

                    ui.add_space(12.0);

                    let right_reserved = 142.0;
                    let text_w = (ui.available_width() - right_reserved).max(120.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(text_w);
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let mut title_rt = RichText::new(&track.title)
                                .size(16.0)
                                .color(VelvaTheme::TEXT_PRIMARY);
                            if is_current {
                                title_rt = title_rt.strong();
                            }
                            ui.add(egui::Label::new(title_rt).truncate());
                            if track.explicit == Some(true) {
                                egui::Frame::new()
                                    .fill(VelvaTheme::FILL_DEFAULT)
                                    .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(egui::Margin::symmetric(5, 1))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new("E")
                                                .size(10.5)
                                                .color(Color32::from_rgb(0xA1, 0xA1, 0xAA)),
                                        );
                                    });
                            }
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            let artist_name = track.primary_artist_name();
                            let artist_resp = ui.add(
                                egui::Label::new(
                                    RichText::new(artist_name)
                                        .size(13.8)
                                        .color(Color32::from_rgb(0xA1, 0xA1, 0xAA)),
                                )
                                .sense(Sense::click()),
                            );
                            if artist_resp.clicked() {
                                let bid = track.artists.first().and_then(|a| {
                                    a.browse_id
                                        .clone()
                                        .or_else(|| (!a.id.is_empty()).then(|| a.id.clone()))
                                });
                                deferred
                                    .push(DeferredAction::OpenArtist(artist_name.to_string(), bid));
                                action_consumed = true;
                            }
                            if track.duration_ms > 0 {
                                ui.label(
                                    RichText::new(format!(
                                        "  ·  {}",
                                        format_duration(track.duration_ms)
                                    ))
                                    .size(13.2)
                                    .color(Color32::from_rgb(0x71, 0x71, 0x7A)),
                                );
                            }
                        });
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (more_r, more_resp) =
                            ui.allocate_exact_size(Vec2::splat(38.0), Sense::click());
                        if more_resp.hovered() {
                            ui.painter().circle_filled(
                                more_r.center(),
                                17.5,
                                VelvaTheme::FILL_HOVER,
                            );
                        }
                        paint_icon(
                            ui.painter(),
                            more_r.center(),
                            18.5,
                            VelvaIcon::More,
                            if more_resp.hovered() {
                                VelvaTheme::TEXT_PRIMARY
                            } else {
                                VelvaTheme::TEXT_MUTED
                            },
                        );
                        if more_resp.on_hover_text("Opciones de pista").clicked() {
                            self.playlist_picker_track = Some(track.clone());
                            self.playlist_picker_anchor =
                                Pos2::new(more_r.right(), more_r.bottom());
                            self.playlist_picker_opened = Some(Instant::now());
                            action_consumed = true;
                        }
                        let (rad_r, rad_resp) =
                            ui.allocate_exact_size(Vec2::splat(38.0), Sense::click());
                        if rad_resp.hovered() {
                            ui.painter().circle_filled(
                                rad_r.center(),
                                17.5,
                                VelvaTheme::FILL_HOVER,
                            );
                        }
                        paint_icon(
                            ui.painter(),
                            rad_r.center(),
                            18.5,
                            VelvaIcon::Radio,
                            if rad_resp.hovered() {
                                VelvaTheme::TEXT_PRIMARY
                            } else {
                                VelvaTheme::TEXT_MUTED
                            },
                        );
                        if rad_resp
                            .on_hover_text("Ir a radio de esta canción")
                            .clicked()
                        {
                            deferred.push(DeferredAction::StartRadio(track.clone()));
                            action_consumed = true;
                        }

                        let bounce_scale = if !self.power_saver {
                            if let Some(until) = self.heart_bounces.get(&track.id).copied() {
                                let rem = until
                                    .saturating_duration_since(Instant::now())
                                    .as_secs_f32();
                                if rem > 0.0 {
                                    if !is_minimized {
                                        ui.ctx().request_repaint_after(Duration::from_millis(16));
                                    }
                                    1.0 + 0.28 * (rem / 0.16).sin().abs()
                                } else {
                                    self.heart_bounces.remove(&track.id);
                                    1.0
                                }
                            } else {
                                1.0
                            }
                        } else {
                            1.0
                        };

                        let heart_color = if is_liked {
                            VelvaTheme::HEART_ACTIVE
                        } else {
                            VelvaTheme::TEXT_MUTED
                        };
                        let (h_r, h_resp) =
                            ui.allocate_exact_size(Vec2::splat(38.0), Sense::click());
                        if h_resp.hovered() {
                            ui.painter()
                                .circle_filled(h_r.center(), 17.5, VelvaTheme::FILL_HOVER);
                        }
                        paint_icon(
                            ui.painter(),
                            h_r.center(),
                            20.0 * bounce_scale,
                            VelvaIcon::Heart(is_liked),
                            heart_color,
                        );
                        if h_resp.clicked() {
                            self.heart_bounces.insert(
                                track.id.clone(),
                                Instant::now() + Duration::from_millis(160),
                            );
                            deferred.push(DeferredAction::ToggleLike(track.clone()));
                            action_consumed = true;
                        }
                    });
                });
            },
        );

        ui.ctx().data_mut(|d| d.insert_temp(row_id, is_hovered));
        if cov_clicked || (row_resp.clicked() && !action_consumed) {
            if from_search {
                deferred.push(DeferredAction::PlayFromSearchAutoplay(track.clone()));
            } else {
                deferred.push(DeferredAction::PlayTrackInList(
                    track.clone(),
                    context_list.to_vec(),
                ));
            }
        }
        ui.add_space(3.0);
    }

    fn render_home(
        &mut self,
        ui: &mut Ui,
        current_track: Option<&VelvaTrack>,
        cur_status: VelvaPlaybackStatus,
        deferred: &mut Vec<DeferredAction>,
    ) {
        let cur_id = current_track.map(|t| t.id.as_str());

        // 1. Hero Card "My Wave" (186px exacto de buildMyWaveHeroCard en Index.ets)
        let hero_cover_url = current_track
            .and_then(|t| t.best_cover_url().map(|s| s.to_string()))
            .or_else(|| {
                self.trending
                    .first()
                    .and_then(|t| t.best_cover_url().map(|s| s.to_string()))
            });
        let hero_cover = hero_cover_url
            .as_deref()
            .and_then(|u| self.media.get_full(&self.rt, u).cloned());

        let dom_col = hero_cover
            .as_ref()
            .map(|c| c.dominant_color)
            .unwrap_or_else(|| self.media.ambient.blended_color(self.power_saver));

        let avail_w = ui.available_width();
        let hero_h = 188.0_f32;
        let (hero_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, hero_h), Sense::hover());
        VelvaTheme::paint_hero_banner(
            ui,
            hero_rect,
            hero_cover.as_ref().map(|c| &c.kawarp_blur),
            dom_col,
            20.0,
        );

        let hero_inner = Rect::from_min_size(
            hero_rect.min + Vec2::new(22.0, 20.0),
            Vec2::new((avail_w - 44.0).max(240.0), hero_h - 40.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(hero_inner), |ui| {
            // Collage de 3 carátulas DISTINTAS con animación flotante y apertura suave al pasar el mouse
            if avail_w >= 680.0 {
                let right_edge = hero_inner.right() - 10.0;
                let _cy = hero_inner.center().y;
                let hero_hovered = ui.rect_contains_pointer(hero_rect);
                let fan_t = ui.ctx().animate_bool_with_time(
                    ui.make_persistent_id("velva_hero_collage_fan"),
                    hero_hovered,
                    if self.power_saver { 0.0 } else { 0.22 },
                );

                let mut sample_urls: Vec<String> = Vec::with_capacity(3);
                for t in self
                    .cached_wave
                    .iter()
                    .chain(self.trending.iter())
                    .chain(self.snapshot.favorites.iter())
                {
                    if let Some(u) = t.best_cover_url() {
                        let s = u.to_string();
                        if !sample_urls.contains(&s) {
                            sample_urls.push(s);
                            if sample_urls.len() == 3 {
                                break;
                            }
                        }
                    }
                }

                let time = ui.input(|i| i.time) as f32;
                let cy_centered = hero_rect.center().y - 3.0;
                let offsets = [
                    (Vec2::new(-136.0 - 12.0 * fan_t, 4.0), 72.0_f32),
                    (Vec2::new(-94.0 - 5.0 * fan_t, 0.0 - 2.0 * fan_t), 80.0_f32),
                    (Vec2::new(-50.0, -4.0 - 2.5 * fan_t), 88.0_f32),
                ];
                for (i, &(off, sz)) in offsets.iter().enumerate() {
                    let float_y = if self.power_saver {
                        0.0
                    } else {
                        (time * 1.5 + i as f32 * 1.1).sin() * 1.6
                    };
                    let c_center = Pos2::new(right_edge + off.x, cy_centered + off.y + float_y);
                    let c_rect = Rect::from_center_size(c_center, Vec2::splat(sz));
                    let tex = sample_urls
                        .get(i)
                        .and_then(|u| self.media.get_thumb(&self.rt, u));
                    VelvaTheme::paint_cover_art(ui, c_rect, 14.0, tex.as_ref(), true, None);
                }
            }

            ui.horizontal(|ui| {
                let (w_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                paint_icon(
                    ui.painter(),
                    w_r.center(),
                    13.0,
                    VelvaIcon::Waveform,
                    VelvaTheme::TEXT_SECONDARY,
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new("TU FLUJO INFINITO")
                        .size(11.5)
                        .strong()
                        .color(VelvaTheme::TEXT_SECONDARY),
                );
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("My Wave")
                    .size(30.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            let sub_txt = if self.is_shuffle {
                if let Some(t) = current_track {
                    format!("En sintonía · {}", t.title)
                } else {
                    "Radio infinita y descubrimientos adaptados a tu ritmo".to_string()
                }
            } else if let Some(b) = self
                .recommendations
                .as_ref()
                .filter(|b| !b.because_artist_name.is_empty())
            {
                format!("Inspirado en {} y tus favoritos", b.because_artist_name)
            } else {
                "Radio infinita y descubrimientos adaptados a tu ritmo".to_string()
            };
            ui.label(
                RichText::new(sub_txt)
                    .size(13.5)
                    .color(VelvaTheme::LYRICS_PASSED),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui
                    .add_sized(
                        [106.0, 38.0],
                        egui::Button::new(
                            RichText::new("▶  Play")
                                .size(14.0)
                                .strong()
                                .color(VelvaTheme::ACCENT_ON_PRIMARY),
                        )
                        .fill(VelvaTheme::ACCENT_PRIMARY)
                        .corner_radius(CornerRadius::same(19)),
                    )
                    .clicked()
                {
                    self.play_my_wave(false);
                }
                ui.add_space(8.0);
                if ui
                    .add_sized(
                        [126.0, 38.0],
                        egui::Button::new(
                            RichText::new("⇄  Aleatorio")
                                .size(13.5)
                                .color(VelvaTheme::TEXT_PRIMARY),
                        )
                        .fill(VelvaTheme::FILL_HOVER)
                        .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER_STRONG))
                        .corner_radius(CornerRadius::same(19)),
                    )
                    .clicked()
                {
                    self.play_my_wave(true);
                }
            });
        });

        ui.add_space(26.0);

        // 2. Sección "Your Mixes" con ambos textos anclados exactamente a la misma línea base inferior
        let (ym_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 26.0), Sense::hover());
        let g_ym = ui.painter().layout_no_wrap(
            "Your Mixes".to_string(),
            VelvaTheme::bold_font_id(21.0),
            VelvaTheme::TEXT_PRIMARY,
        );
        let ym_w = g_ym.size().x;
        ui.painter().galley(
            Pos2::new(ym_rect.left(), ym_rect.bottom() - g_ym.size().y),
            g_ym,
            Color32::WHITE,
        );
        ui.painter().text(
            Pos2::new(ym_rect.left() + ym_w + 10.0, ym_rect.bottom() - 3.0),
            egui::Align2::LEFT_BOTTOM,
            "Curados para tu momento",
            FontId::proportional(13.0),
            VelvaTheme::TEXT_MUTED,
        );
        ui.add_space(10.0);

        let logo_tex = self.logo_tex.clone();
        let card_w = ((avail_w - 56.0) / 5.0).clamp(155.0, 420.0);
        let card_h = (card_w * 0.72).clamp(145.0, 195.0);
        egui::ScrollArea::horizontal()
            .id_salt("velva_home_mixes")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    for mix in &HOME_MIXES {
                        let active = self.selected_mix == mix.number;
                        let preview_url = self.mix_cover_url(mix.number).map(|s| s.to_string());
                        let preview_cover = preview_url
                            .as_deref()
                            .and_then(|u| self.media.get_thumb(&self.rt, u));

                        let (base_rect, resp) =
                            ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                        let hover_t = ui.ctx().animate_bool_with_time(
                            ui.make_persistent_id(("velva_mix_hover", mix.number)),
                            resp.hovered(),
                            if self.power_saver { 0.0 } else { 0.14 },
                        );
                        let card_rect = base_rect.translate(Vec2::new(0.0, -3.5 * hover_t));
                        if hover_t > 0.01 && !self.power_saver {
                            ui.painter().rect_filled(
                                card_rect
                                    .expand(3.0)
                                    .translate(Vec2::new(0.0, 6.0 * hover_t)),
                                CornerRadius::same(18),
                                Color32::from_rgba_unmultiplied(0, 0, 0, (48.0 * hover_t) as u8),
                            );
                        }
                        VelvaTheme::paint_mix_card(
                            ui,
                            card_rect,
                            mix.tint,
                            preview_cover.as_ref(),
                            16.0,
                            active,
                            resp.hovered(),
                        );

                        // Píldora superior izquierda: [logo] MIX N
                        let pill_rect = Rect::from_min_size(
                            card_rect.min + Vec2::new(10.0, 10.0),
                            Vec2::new(66.0, 22.0),
                        );
                        ui.painter().rect_filled(
                            pill_rect,
                            CornerRadius::same(11),
                            Color32::from_rgba_unmultiplied(10, 10, 14, 175),
                        );
                        ui.painter().rect_stroke(
                            pill_rect,
                            CornerRadius::same(11),
                            Stroke::new(0.8_f32, VelvaTheme::GLASS_BORDER_STRONG),
                            egui::StrokeKind::Inside,
                        );
                        if let Some(logo) = &logo_tex {
                            let badge_r = Rect::from_min_size(
                                pill_rect.min + Vec2::new(4.0, 3.0),
                                Vec2::splat(16.0),
                            );
                            VelvaTheme::paint_rounded_texture(ui, badge_r, 5, logo);
                        }
                        ui.painter().text(
                            Pos2::new(pill_rect.left() + 25.0, pill_rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            format!("MIX {}", mix.number),
                            VelvaTheme::bold_font_id(10.5),
                            VelvaTheme::TEXT_PRIMARY,
                        );

                        // Botón circular Play arriba a la derecha si está activa o en hover
                        if active || resp.hovered() {
                            let play_c =
                                Pos2::new(card_rect.right() - 22.0, card_rect.top() + 21.0);
                            ui.painter().circle_filled(
                                play_c,
                                12.0,
                                if active {
                                    Color32::WHITE
                                } else {
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 215)
                                },
                            );
                            paint_icon(
                                ui.painter(),
                                play_c + Vec2::new(0.8, 0.0),
                                11.0,
                                VelvaIcon::Play,
                                Color32::BLACK,
                            );
                        }

                        // Título y subtítulo ADENTRO de la tarjeta (recortados a card_rect para que jamás salgan de los bordes)
                        let text_clip = card_rect.shrink2(Vec2::new(12.0, 10.0));
                        let cp = ui.painter().with_clip_rect(text_clip);
                        cp.text(
                            Pos2::new(text_clip.left(), text_clip.bottom() - 18.0),
                            egui::Align2::LEFT_BOTTOM,
                            mix.title,
                            VelvaTheme::bold_font_id(17.5),
                            Color32::WHITE,
                        );
                        cp.text(
                            Pos2::new(text_clip.left(), text_clip.bottom() - 1.0),
                            egui::Align2::LEFT_BOTTOM,
                            mix.subtitle,
                            FontId::proportional(11.5),
                            VelvaTheme::white_alpha(190),
                        );

                        if resp.clicked() {
                            self.select_mix(mix.number);
                        }
                    }
                });
            });

        ui.add_space(22.0);

        // 3. Sección "Para ti" & "Porque escuchaste a <Artista>" (en contenedores dark-glass!)
        if let Some(bundle) = self.recommendations.clone() {
            if !bundle.for_you.is_empty() {
                self.render_for_you_section(ui, &bundle.for_you, cur_id, cur_status, deferred);
                ui.add_space(20.0);
            }
            if !bundle.because_artist_tracks.is_empty() && !bundle.because_artist_name.is_empty() {
                self.render_because_artist_section(ui, &bundle, cur_id, cur_status, deferred);
                ui.add_space(20.0);
            }
        }

        // 4. Sección "Listening right now" con icono Flame + chip + contenedor dark-glass
        let mix_def = &HOME_MIXES[(self.selected_mix as usize).saturating_sub(1).min(4)];
        let mix_tracks: Vec<VelvaTrack> =
            self.active_mix_slice().iter().take(12).cloned().collect();

        ui.horizontal(|ui| {
            let (fl_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            paint_icon(
                ui.painter(),
                fl_r.center(),
                16.0,
                VelvaIcon::Flame,
                VelvaTheme::TEXT_MUTED,
            );
            ui.label(
                RichText::new("Listening right now")
                    .size(20.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(VelvaTheme::FILL_DEFAULT)
                .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER))
                .corner_radius(CornerRadius::same(255))
                .inner_margin(egui::Margin::symmetric(10, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(mix_def.title)
                            .size(12.0)
                            .color(VelvaTheme::TEXT_SECONDARY),
                    );
                });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !mix_tracks.is_empty()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new("▶ Reproducir")
                                    .size(12.5)
                                    .strong()
                                    .color(VelvaTheme::TEXT_PRIMARY),
                            )
                            .fill(VelvaTheme::FILL_DEFAULT)
                            .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER_STRONG))
                            .corner_radius(CornerRadius::same(16)),
                        )
                        .clicked()
                {
                    let full_list = self.active_mix_slice().to_vec();
                    if let Some(first) = full_list.first().cloned() {
                        deferred.push(DeferredAction::PlayTrackInList(first, full_list));
                    }
                }
            });
        });
        ui.add_space(8.0);

        VelvaTheme::list_panel_frame().show(ui, |ui| {
            if mix_tracks.is_empty() {
                let msg = if self.selected_mix == 5 {
                    "Aún no tienes temas en Favoritos. Pulsa el corazón en cualquier canción para guardarla."
                } else {
                    "Cargando catálogo de Velva..."
                };
                ui.add_space(16.0);
                ui.label(RichText::new(msg).color(VelvaTheme::TEXT_SECONDARY));
                ui.add_space(16.0);
            } else {
                for (idx, t) in mix_tracks.iter().enumerate() {
                    self.render_track_row(
                        ui,
                        t,
                        Some(idx),
                        &mix_tracks,
                        cur_id,
                        cur_status,
                        false,
                        deferred,
                    );
                }
            }
        });
    }

    fn render_for_you_section(
        &mut self,
        ui: &mut Ui,
        tracks: &[VelvaTrack],
        cur_id: Option<&str>,
        cur_status: VelvaPlaybackStatus,
        deferred: &mut Vec<DeferredAction>,
    ) {
        ui.horizontal(|ui| {
            let (wf_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            paint_icon(
                ui.painter(),
                wf_r.center(),
                15.0,
                VelvaIcon::Waveform,
                VelvaTheme::TEXT_MUTED,
            );
            ui.label(
                RichText::new("Para ti")
                    .size(21.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if !tracks.is_empty()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new("▶")
                                    .size(12.0)
                                    .strong()
                                    .color(VelvaTheme::ACCENT_ON_PRIMARY),
                            )
                            .fill(VelvaTheme::ACCENT_PRIMARY)
                            .corner_radius(CornerRadius::same(16)),
                        )
                        .on_hover_text("Reproducir Para ti")
                        .clicked()
                {
                    deferred.push(DeferredAction::PlayTrackInList(
                        tracks[0].clone(),
                        tracks.to_vec(),
                    ));
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("↻ Actualizar")
                                .size(12.0)
                                .color(VelvaTheme::TEXT_SECONDARY),
                        )
                        .fill(VelvaTheme::FILL_DEFAULT)
                        .corner_radius(CornerRadius::same(16)),
                    )
                    .clicked()
                {
                    self.refresh_recommendations();
                }
            });
        });
        ui.add_space(8.0);
        VelvaTheme::list_panel_frame().show(ui, |ui| {
            for (idx, t) in tracks.iter().take(8).enumerate() {
                self.render_track_row(
                    ui,
                    t,
                    Some(idx),
                    tracks,
                    cur_id,
                    cur_status,
                    false,
                    deferred,
                );
            }
        });
    }

    fn render_because_artist_section(
        &mut self,
        ui: &mut Ui,
        bundle: &VelvaRecommendationBundle,
        cur_id: Option<&str>,
        cur_status: VelvaPlaybackStatus,
        deferred: &mut Vec<DeferredAction>,
    ) {
        ui.horizontal(|ui| {
            let title_resp = ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Porque escuchaste a {}",
                        bundle.because_artist_name
                    ))
                    .size(20.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
                )
                .sense(Sense::click()),
            );
            let (ch_r, ch_resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
            paint_icon(
                ui.painter(),
                ch_r.center(),
                13.0,
                VelvaIcon::ChevronRight,
                VelvaTheme::TEXT_SECONDARY,
            );
            if title_resp.clicked() || ch_resp.clicked() {
                let bid = (!bundle.because_artist_browse_id.is_empty())
                    .then(|| bundle.because_artist_browse_id.clone());
                deferred.push(DeferredAction::OpenArtist(
                    bundle.because_artist_name.clone(),
                    bid,
                ));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !bundle.because_artist_tracks.is_empty()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new("▶")
                                    .size(12.0)
                                    .strong()
                                    .color(VelvaTheme::ACCENT_ON_PRIMARY),
                            )
                            .fill(VelvaTheme::ACCENT_PRIMARY)
                            .corner_radius(CornerRadius::same(16)),
                        )
                        .clicked()
                {
                    deferred.push(DeferredAction::PlayTrackInList(
                        bundle.because_artist_tracks[0].clone(),
                        bundle.because_artist_tracks.clone(),
                    ));
                }
            });
        });
        ui.add_space(8.0);
        VelvaTheme::list_panel_frame().show(ui, |ui| {
            for (idx, t) in bundle.because_artist_tracks.iter().take(6).enumerate() {
                self.render_track_row(
                    ui,
                    t,
                    Some(idx),
                    &bundle.because_artist_tracks,
                    cur_id,
                    cur_status,
                    false,
                    deferred,
                );
            }
        });
    }

    fn render_search(
        &mut self,
        ui: &mut Ui,
        current_track: Option<&VelvaTrack>,
        cur_status: VelvaPlaybackStatus,
        deferred: &mut Vec<DeferredAction>,
    ) {
        let cur_id = current_track.map(|t| t.id.as_str());
        ui.label(
            RichText::new("Buscar")
                .size(25.0)
                .strong()
                .color(VelvaTheme::TEXT_PRIMARY),
        );
        ui.add_space(12.0);

        let mut trigger_query: Option<String> = None;
        let search_focus_id = ui.make_persistent_id("velva_search_focus_anim");
        let prev_focused = ui
            .ctx()
            .data(|d| d.get_temp::<bool>(search_focus_id).unwrap_or(false));
        let focus_t = ui.ctx().animate_bool_with_time(
            search_focus_id,
            prev_focused,
            if self.power_saver { 0.0 } else { 0.16 },
        );

        ui.horizontal(|ui| {
            let input_w = (ui.available_width() - 108.0).max(180.0);
            let accent_col = VelvaTheme::vibrant_accent_color(
                self.media.ambient.blended_color(self.power_saver),
            );
            let border_col = crate::media::lerp_color(
                VelvaTheme::white_alpha(36),
                Color32::from_rgba_unmultiplied(
                    accent_col.r(),
                    accent_col.g(),
                    accent_col.b(),
                    145,
                ),
                focus_t,
            );
            let fill_col =
                Color32::from_rgba_unmultiplied(12, 14, 22, (175.0 + focus_t * 40.0) as u8);
            let mut is_focused = false;
            let mut enter = false;

            egui::Frame::new()
                .fill(fill_col)
                .stroke(Stroke::new(1.0_f32, border_col))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width((input_w - 28.0).max(140.0));
                    let te = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .frame(false)
                            .desired_width(f32::INFINITY)
                            .hint_text("Buscar en vivo pistas, artistas...  (Ctrl+K)"),
                    );
                    if self.focus_search_next_frame {
                        te.request_focus();
                        self.focus_search_next_frame = false;
                    }
                    if te.changed() {
                        let trimmed = self.search_query.trim();
                        if trimmed.is_empty() {
                            self.search_debounce_at = None;
                            self.last_live_query.clear();
                            Arc::make_mut(&mut self.search_results).clear();
                            self.artist_results.clear();
                        } else {
                            self.search_debounce_at = Some(Instant::now());
                            ui.ctx().request_repaint_after(Duration::from_millis(260));
                        }
                    }
                    is_focused = te.has_focus();
                    enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                });
            ui.ctx()
                .data_mut(|d| d.insert_temp(search_focus_id, is_focused));

            if ui
                .add_sized(
                    [92.0, 42.0],
                    egui::Button::new(
                        RichText::new("Buscar")
                            .size(14.0)
                            .color(VelvaTheme::ACCENT_ON_PRIMARY)
                            .strong(),
                    )
                    .fill(VelvaTheme::ACCENT_PRIMARY)
                    .corner_radius(CornerRadius::same(21)),
                )
                .clicked()
                || enter
            {
                trigger_query = Some(self.search_query.clone());
            }
        });

        if !self.search_history.is_empty() {
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                for hist in self.search_history.clone() {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(hist.clone())
                                    .size(12.5)
                                    .color(VelvaTheme::TEXT_SECONDARY),
                            )
                            .fill(Color32::from_rgba_unmultiplied(14, 14, 20, 155))
                            .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER_STRONG))
                            .corner_radius(CornerRadius::same(18)),
                        )
                        .clicked()
                    {
                        trigger_query = Some(hist);
                    }
                }
            });
        }

        if let Some(q) = trigger_query {
            self.run_search(q);
        }

        if !self.artist_results.is_empty() {
            ui.add_space(16.0);
            ui.label(
                RichText::new("Artistas")
                    .size(17.5)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            ui.add_space(10.0);
            let artists = self.artist_results.clone();
            egui::ScrollArea::horizontal()
                .id_salt("velva_search_artists")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (art_idx, art) in artists.iter().take(8).enumerate() {
                            let (art_dy, art_alpha) = if !self.power_saver {
                                if let Some(loaded_at) = self.search_loaded_at {
                                    let delay = (art_idx as f32) * 0.018;
                                    let elapsed =
                                        (loaded_at.elapsed().as_secs_f32() - delay).max(0.0);
                                    let prog = (elapsed / 0.24).clamp(0.0, 1.0);
                                    if prog < 1.0 {
                                        if !ui.input(|i| i.viewport().minimized.unwrap_or(false)) {
                                            ui.ctx()
                                                .request_repaint_after(Duration::from_millis(16));
                                        }
                                    }
                                    let eased = ease_out_cubic_bezier(prog);
                                    ((1.0 - eased) * 12.0, 0.15 + 0.85 * eased)
                                } else {
                                    (0.0, 1.0)
                                }
                            } else {
                                (0.0, 1.0)
                            };
                            let tex = (!art.avatar_url.is_empty())
                                .then(|| self.media.get_thumb(&self.rt, &art.avatar_url))
                                .flatten();
                            let resp = ui
                                .vertical(|ui| {
                                    ui.set_width(94.0);
                                    ui.set_opacity(art_alpha);
                                    ui.vertical_centered(|ui| {
                                        let (base_r, _) = ui
                                            .allocate_exact_size(Vec2::splat(76.0), Sense::hover());
                                        let r = base_r.translate(Vec2::new(0.0, art_dy));
                                        VelvaTheme::paint_cover_art(
                                            ui,
                                            r,
                                            999.0,
                                            tex.as_ref(),
                                            false,
                                            None,
                                        );
                                        ui.add_space(6.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&art.name)
                                                    .size(12.5)
                                                    .strong()
                                                    .color(VelvaTheme::TEXT_PRIMARY),
                                            )
                                            .truncate(),
                                        );
                                        if !art.subscribers.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&art.subscribers)
                                                        .size(11.0)
                                                        .color(VelvaTheme::TEXT_MUTED),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    });
                                })
                                .response
                                .interact(Sense::click());

                            if resp.clicked() {
                                deferred.push(DeferredAction::OpenArtist(
                                    art.name.clone(),
                                    Some(art.browse_id.clone()),
                                ));
                            }
                            ui.add_space(10.0);
                        }
                    });
                });
        }

        ui.add_space(16.0);
        if !self.search_results.is_empty() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Canciones")
                        .size(17.5)
                        .strong()
                        .color(VelvaTheme::TEXT_PRIMARY),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new("· Al reproducir inicia Autoplay similar")
                        .size(12.0)
                        .color(VelvaTheme::TEXT_MUTED),
                );
            });
            ui.add_space(8.0);
            let results = Arc::clone(&self.search_results);
            VelvaTheme::list_panel_frame().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("velva_search_results_scroll")
                    .show_rows(ui, 69.0, results.len(), |ui, row_range| {
                        for idx in row_range {
                            let t = &results[idx];
                            // from_search = true -> encola Radio inteligente de canciones parecidas!
                            self.render_track_row(
                                ui,
                                t,
                                Some(idx),
                                &results,
                                cur_id,
                                cur_status,
                                true,
                                deferred,
                            );
                        }
                    });
            });
        } else if !self.busy {
            ui.label(
                RichText::new("Escribe para buscar pistas, artistas o álbumes.")
                    .color(VelvaTheme::TEXT_MUTED),
            );
        }
    }

    fn render_library(
        &mut self,
        ui: &mut Ui,
        current_track: Option<&VelvaTrack>,
        cur_status: VelvaPlaybackStatus,
        deferred: &mut Vec<DeferredAction>,
    ) {
        let cur_id = current_track.map(|t| t.id.as_str());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Biblioteca")
                    .size(25.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} temas",
                        self.snapshot.favorites.len() + self.local_tracks.len()
                    ))
                    .size(12.5)
                    .color(VelvaTheme::TEXT_SECONDARY),
                );
            });
        });
        ui.add_space(14.0);

        let avail_w = ui.available_width();
        let card_gap = 12.0_f32;
        let card_w = ((avail_w - card_gap * 2.0) / 3.0).clamp(160.0, 560.0);
        let cards_meta = [
            (
                LibrarySection::Favorites,
                VelvaIcon::Heart(true),
                "Mis Favoritos",
                format!("{} temas guardados", self.snapshot.favorites.len()),
                VelvaTheme::ACCENT_PRIMARY,
                VelvaTheme::ACCENT_ON_PRIMARY,
            ),
            (
                LibrarySection::Playlists,
                VelvaIcon::Queue,
                "Mis Playlists",
                format!("{} colecciones", self.snapshot.playlists.len()),
                VelvaTheme::FILL_HOVER,
                VelvaTheme::TEXT_PRIMARY,
            ),
            (
                LibrarySection::Local,
                VelvaIcon::Library,
                "En este dispositivo",
                format!("{} archivos", self.local_tracks.len()),
                VelvaTheme::FILL_HOVER,
                VelvaTheme::TEXT_PRIMARY,
            ),
        ];

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = card_gap;
            for (sec, icon, title, subtitle, badge_bg, badge_fg) in cards_meta {
                let active = self.library_section == sec;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(card_w, 80.0), Sense::click());
                let accent_col = VelvaTheme::vibrant_accent_color(
                    self.media.ambient.blended_color(self.power_saver),
                );
                let fill = if active {
                    Color32::from_rgba_unmultiplied(
                        accent_col.r(),
                        accent_col.g(),
                        accent_col.b(),
                        20,
                    )
                } else if resp.hovered() {
                    VelvaTheme::FILL_HOVER
                } else {
                    VelvaTheme::GLASS_SURFACE
                };
                if active && !self.power_saver {
                    crate::theme::paint_feathered_rounded_rect(
                        ui.painter(),
                        rect,
                        16.0,
                        18.0 + self.spectrum.0 * 7.0,
                        accent_col,
                        0.38 + self.spectrum.0 * 0.35,
                    );
                }
                let stroke = if active {
                    Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(
                            accent_col.r(),
                            accent_col.g(),
                            accent_col.b(),
                            65,
                        ),
                    )
                } else {
                    Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER)
                };
                ui.painter().rect_filled(rect, CornerRadius::same(16), fill);
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(16),
                    stroke,
                    egui::StrokeKind::Inside,
                );

                let icon_c = Pos2::new(rect.left() + 30.0, rect.center().y);
                ui.painter().circle_filled(icon_c, 20.0, badge_bg);
                paint_icon(ui.painter(), icon_c, 16.0, icon, badge_fg);

                let text_p = ui.painter().with_clip_rect(rect.shrink(10.0));
                text_p.text(
                    Pos2::new(rect.left() + 60.0, rect.center().y - 9.0),
                    egui::Align2::LEFT_CENTER,
                    title,
                    FontId::proportional(14.5),
                    VelvaTheme::TEXT_PRIMARY,
                );
                text_p.text(
                    Pos2::new(rect.left() + 60.0, rect.center().y + 10.0),
                    egui::Align2::LEFT_CENTER,
                    subtitle,
                    FontId::proportional(12.0),
                    VelvaTheme::TEXT_SECONDARY,
                );

                if resp.clicked() {
                    self.library_section = sec;
                }
            }
        });
        ui.add_space(16.0);

        match self.library_section {
            LibrarySection::Favorites => {
                let favs = Arc::clone(&self.favorite_tracks_view);
                VelvaTheme::list_panel_frame().show(ui, |ui| {
                    if favs.is_empty() {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new("Aún no tienes temas en Favoritos.")
                                .color(VelvaTheme::TEXT_MUTED),
                        );
                        ui.add_space(12.0);
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("velva_favorites_scroll")
                            .show_rows(ui, 69.0, favs.len(), |ui, row_range| {
                                for idx in row_range {
                                    let t = &favs[idx];
                                    self.render_track_row(
                                        ui,
                                        t,
                                        Some(idx),
                                        &favs,
                                        cur_id,
                                        cur_status,
                                        false,
                                        deferred,
                                    );
                                }
                            });
                    }
                });
            }
            LibrarySection::Playlists => {
                let accent_col = VelvaTheme::vibrant_accent_color(
                    self.media.ambient.blended_color(self.power_saver),
                );
                VelvaTheme::glass_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("Importar Playlist Externa (Spotify · Apple Music · YouTube Music)")
                            .size(15.0)
                            .strong()
                            .color(VelvaTheme::TEXT_PRIMARY),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let w = (ui.available_width() - 155.0).max(160.0);
                        ui.add_sized(
                            [w, 34.0],
                            egui::TextEdit::singleline(&mut self.external_playlist_url)
                                .hint_text("Pega enlace: https://open.spotify.com/playlist/... o Apple Music / YouTube"),
                        );
                        let importing = self.external_import_progress.is_some();
                        if ui
                            .add_enabled(
                                !importing && !self.external_playlist_url.trim().is_empty(),
                                egui::Button::new(
                                    RichText::new(if importing { "Importando..." } else { "⬇ Importar URL" })
                                        .size(13.0)
                                        .strong()
                                        .color(Color32::BLACK),
                                )
                                .fill(accent_col)
                                .corner_radius(CornerRadius::same(16)),
                            )
                            .clicked()
                        {
                            self.start_external_playlist_import();
                        }
                    });

                    if let Some((cur, tot)) = self.external_import_progress {
                        ui.add_space(8.0);
                        let frac = (cur as f32 / tot.max(1) as f32).clamp(0.0, 1.0);
                        let (bar_r, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 20.0),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(bar_r, CornerRadius::same(10), VelvaTheme::FILL_DEFAULT);
                        let fill_r = Rect::from_min_size(bar_r.min, Vec2::new(bar_r.width() * frac, bar_r.height()));
                        ui.painter().rect_filled(fill_r, CornerRadius::same(10), accent_col);
                        ui.painter().text(
                            bar_r.center(),
                            egui::Align2::CENTER_CENTER,
                            format!("Importando {cur}/{tot} canciones..."),
                            VelvaTheme::bold_font_id(11.5),
                            Color32::BLACK,
                        );
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Nueva colección:").size(13.0).color(VelvaTheme::TEXT_SECONDARY));
                        ui.add(egui::TextEdit::singleline(&mut self.new_playlist_name).desired_width(175.0).hint_text("Nombre"));
                        ui.add(egui::TextEdit::singleline(&mut self.new_playlist_desc).desired_width(200.0).hint_text("Descripción"));
                        if ui
                            .add(
                                egui::Button::new(RichText::new("+ Crear").strong().color(VelvaTheme::ACCENT_ON_PRIMARY))
                                    .fill(VelvaTheme::ACCENT_PRIMARY)
                                    .corner_radius(CornerRadius::same(16)),
                            )
                            .clicked()
                        {
                            self.create_user_playlist();
                        }
                    });
                });
                ui.add_space(16.0);

                let playlists = self.snapshot.playlists.clone();
                if playlists.is_empty() {
                    ui.label(
                        RichText::new("No hay playlists creadas todavía.")
                            .color(VelvaTheme::TEXT_MUTED),
                    );
                } else {
                    let mut track_indices = std::collections::HashMap::new();
                    for (source, tracks) in [
                        (0_u8, &self.snapshot.favorites),
                        (1_u8, &self.trending),
                        (2_u8, &self.search_results),
                        (3_u8, &self.local_tracks),
                    ] {
                        for (index, track) in tracks.iter().enumerate() {
                            track_indices
                                .entry(track.id.clone())
                                .or_insert((source, index));
                        }
                    }
                    let avail_w = ui.available_width();
                    let cols = ((avail_w / 195.0).floor() as usize).clamp(2, 5);
                    let gap = 14.0_f32;
                    let card_w = ((avail_w - gap * (cols.saturating_sub(1) as f32)) / cols as f32)
                        .clamp(155.0, 240.0);
                    let card_h = card_w + 54.0;

                    for chunk in playlists.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for pl in chunk {
                                let (card_rect, resp) = ui
                                    .allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                                if !ui.is_rect_visible(card_rect) {
                                    continue;
                                }
                                let hov = resp.hovered();
                                let hov_t = ui.ctx().animate_bool_with_time(
                                    ui.make_persistent_id(("velva_pl_card_hov", &pl.id)),
                                    hov,
                                    if self.power_saver { 0.0 } else { 0.15 },
                                );
                                let lifted_rect = card_rect.translate(Vec2::new(0.0, -3.5 * hov_t));
                                if hov_t > 0.01 && !self.power_saver {
                                    crate::theme::paint_feathered_rounded_rect(
                                        ui.painter(),
                                        lifted_rect,
                                        16.0,
                                        14.0,
                                        accent_col,
                                        0.30 * hov_t,
                                    );
                                }
                                ui.painter().rect_filled(
                                    lifted_rect,
                                    CornerRadius::same(16),
                                    if hov {
                                        VelvaTheme::FILL_HOVER
                                    } else {
                                        VelvaTheme::GLASS_SURFACE
                                    },
                                );
                                ui.painter().rect_stroke(
                                    lifted_rect,
                                    CornerRadius::same(16),
                                    Stroke::new(
                                        1.0_f32,
                                        if hov {
                                            accent_col
                                        } else {
                                            VelvaTheme::GLASS_BORDER
                                        },
                                    ),
                                    egui::StrokeKind::Inside,
                                );

                                let mut cover_urls: Vec<String> = Vec::new();
                                let mut total_dur_ms = 0u64;
                                for tid in &pl.track_ids {
                                    if let Some((source, index)) = track_indices.get(tid) {
                                        let found = match source {
                                            0 => self.snapshot.favorites.get(*index),
                                            1 => self.trending.get(*index),
                                            2 => self.search_results.get(*index),
                                            _ => self.local_tracks.get(*index),
                                        };
                                        let Some(found) = found else { continue };
                                        total_dur_ms += found.duration_ms;
                                        if let Some(u) = found.best_cover_url() {
                                            if cover_urls.len() < 4
                                                && !cover_urls.contains(&u.to_string())
                                            {
                                                cover_urls.push(u.to_string());
                                            }
                                        }
                                    }
                                }
                                if cover_urls.is_empty() && !pl.cover_uri.is_empty() {
                                    cover_urls.push(pl.cover_uri.clone());
                                }

                                let art_box = Rect::from_min_size(
                                    lifted_rect.min + Vec2::splat(10.0),
                                    Vec2::splat(card_w - 20.0),
                                );
                                if cover_urls.len() >= 4 {
                                    let half = (art_box.width() - 4.0) * 0.5;
                                    let quads = [
                                        Rect::from_min_size(art_box.min, Vec2::splat(half)),
                                        Rect::from_min_size(
                                            Pos2::new(art_box.left() + half + 4.0, art_box.top()),
                                            Vec2::splat(half),
                                        ),
                                        Rect::from_min_size(
                                            Pos2::new(art_box.left(), art_box.top() + half + 4.0),
                                            Vec2::splat(half),
                                        ),
                                        Rect::from_min_size(
                                            Pos2::new(
                                                art_box.left() + half + 4.0,
                                                art_box.top() + half + 4.0,
                                            ),
                                            Vec2::splat(half),
                                        ),
                                    ];
                                    for (q_i, q_rect) in quads.iter().enumerate() {
                                        let tex = self.media.get_thumb(&self.rt, &cover_urls[q_i]);
                                        VelvaTheme::paint_cover_art(
                                            ui,
                                            *q_rect,
                                            8.0,
                                            tex.as_ref(),
                                            false,
                                            None,
                                        );
                                    }
                                } else {
                                    let tex = cover_urls
                                        .first()
                                        .and_then(|u| self.media.get_thumb(&self.rt, u));
                                    VelvaTheme::paint_cover_art(
                                        ui,
                                        art_box,
                                        12.0,
                                        tex.as_ref(),
                                        false,
                                        None,
                                    );
                                }

                                let play_center =
                                    Pos2::new(art_box.right() - 20.0, art_box.bottom() - 20.0);
                                let play_rect =
                                    Rect::from_center_size(play_center, Vec2::splat(34.0));
                                let play_clicked = hov
                                    && resp.clicked()
                                    && ui
                                        .input(|i| i.pointer.interact_pos())
                                        .map(|p| play_rect.contains(p))
                                        .unwrap_or(false);
                                if hov_t > 0.05 {
                                    ui.painter().circle_filled(
                                        play_center,
                                        17.0 * hov_t,
                                        accent_col,
                                    );
                                    paint_icon(
                                        ui.painter(),
                                        play_center + Vec2::new(1.0, 0.0),
                                        13.5 * hov_t,
                                        VelvaIcon::Play,
                                        Color32::BLACK,
                                    );
                                }

                                let tp = ui.painter().with_clip_rect(lifted_rect.shrink(10.0));
                                tp.text(
                                    Pos2::new(art_box.left(), art_box.bottom() + 8.0),
                                    egui::Align2::LEFT_TOP,
                                    &pl.name,
                                    VelvaTheme::bold_font_id(14.0),
                                    VelvaTheme::TEXT_PRIMARY,
                                );
                                let mins = total_dur_ms / 60_000;
                                let meta_str = if mins > 0 {
                                    format!("{} pistas · {} min", pl.track_ids.len(), mins)
                                } else {
                                    format!("{} pistas", pl.track_ids.len())
                                };
                                tp.text(
                                    Pos2::new(art_box.left(), art_box.bottom() + 26.0),
                                    egui::Align2::LEFT_TOP,
                                    meta_str,
                                    FontId::proportional(11.5),
                                    VelvaTheme::TEXT_SECONDARY,
                                );

                                if play_clicked {
                                    let pl_tracks = pl
                                        .track_ids
                                        .iter()
                                        .filter_map(|track_id| {
                                            let (source, index) = track_indices.get(track_id)?;
                                            match source {
                                                0 => self.snapshot.favorites.get(*index),
                                                1 => self.trending.get(*index),
                                                2 => self.search_results.get(*index),
                                                _ => self.local_tracks.get(*index),
                                            }
                                            .cloned()
                                        })
                                        .collect::<Vec<_>>();
                                    if let Some(first) = pl_tracks.first() {
                                        deferred.push(DeferredAction::PlayTrackInList(
                                            first.clone(),
                                            pl_tracks,
                                        ));
                                    }
                                } else if resp.clicked() {
                                    deferred.push(DeferredAction::OpenUserPlaylist(pl.clone()));
                                }
                            }
                        });
                        ui.add_space(gap);
                    }
                }
            }
            LibrarySection::Local => {
                let accent_col = VelvaTheme::vibrant_accent_color(
                    self.media.ambient.blended_color(self.power_saver),
                );
                VelvaTheme::glass_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Música Local (.mp3, .m4a, .flac, .wav)").size(15.0).strong());
                            ui.label(
                                RichText::new("Elige una carpeta o arrastra archivos y carpetas directamente a la ventana de Velva.")
                                    .size(12.0)
                                    .color(VelvaTheme::TEXT_SECONDARY),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("📁 Elegir Carpeta...").size(13.0).strong().color(Color32::BLACK))
                                        .fill(accent_col)
                                        .corner_radius(CornerRadius::same(16)),
                                )
                                .clicked()
                            {
                                self.pick_and_import_local_folder();
                            }
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [(ui.available_width() - 115.0).max(160.0), 32.0],
                            egui::TextEdit::singleline(&mut self.local_import_path),
                        );
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Escanear Ruta").strong().color(VelvaTheme::ACCENT_ON_PRIMARY))
                                    .fill(VelvaTheme::ACCENT_PRIMARY)
                                    .corner_radius(CornerRadius::same(16)),
                            )
                            .clicked()
                        {
                            self.import_local_path();
                        }
                    });
                });
                ui.add_space(12.0);
                let locals = Arc::clone(&self.local_tracks);
                VelvaTheme::list_panel_frame().show(ui, |ui| {
                    if locals.is_empty() {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("Sin pistas locales importadas.")
                                .color(VelvaTheme::TEXT_MUTED),
                        );
                        ui.add_space(10.0);
                    } else {
                        egui::ScrollArea::vertical()
                            .id_salt("velva_local_tracks_scroll")
                            .show_rows(ui, 69.0, locals.len(), |ui, row_range| {
                                for idx in row_range {
                                    let t = &locals[idx];
                                    self.render_track_row(
                                        ui,
                                        t,
                                        Some(idx),
                                        &locals,
                                        cur_id,
                                        cur_status,
                                        false,
                                        deferred,
                                    );
                                }
                            });
                    }
                });
            }
        }
    }

    fn render_drilldown(
        &mut self,
        ui: &mut Ui,
        page: DrilldownPage,
        current_track: Option<&VelvaTrack>,
        cur_status: VelvaPlaybackStatus,
        deferred: &mut Vec<DeferredAction>,
    ) {
        let cur_id = current_track.map(|t| t.id.as_str());
        if ui
            .add(
                egui::Button::new(
                    RichText::new("← Volver")
                        .size(13.5)
                        .color(VelvaTheme::TEXT_PRIMARY),
                )
                .fill(VelvaTheme::FILL_DEFAULT)
                .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER))
                .corner_radius(CornerRadius::same(20)),
            )
            .clicked()
        {
            self.drilldown = None;
            return;
        }
        ui.add_space(14.0);

        match page {
            DrilldownPage::Artist(artist) => {
                let avatar_tex = (!artist.avatar_url.is_empty())
                    .then(|| {
                        self.media
                            .get_full(&self.rt, &artist.avatar_url)
                            .map(|c| c.texture.clone())
                    })
                    .flatten();
                let affinity = self
                    .rec_engine
                    .try_lock()
                    .ok()
                    .map(|eng| {
                        let key = if !artist.browse_id.is_empty() {
                            artist.browse_id.as_str()
                        } else {
                            artist.name.as_str()
                        };
                        eng.get_artist_affinity_percent(key)
                    })
                    .unwrap_or(0);

                VelvaTheme::glass_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(104.0), Sense::hover());
                        VelvaTheme::paint_cover_art(
                            ui,
                            r,
                            999.0,
                            avatar_tex.as_ref(),
                            !self.power_saver,
                            None,
                        );
                        ui.add_space(16.0);
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&artist.name)
                                        .size(25.0)
                                        .strong()
                                        .color(VelvaTheme::TEXT_PRIMARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    // Píldora "Tu afinidad: XX%" idéntica a ArtistPage.ets
                                    egui::Frame::new()
                                        .fill(Color32::from_rgba_unmultiplied(0, 0, 0, 140))
                                        .stroke(Stroke::new(
                                            1.0_f32,
                                            VelvaTheme::GLASS_BORDER_STRONG,
                                        ))
                                        .corner_radius(CornerRadius::same(255))
                                        .inner_margin(egui::Margin::symmetric(12, 5))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(format!("Tu afinidad: {affinity}%"))
                                                    .size(12.0)
                                                    .strong()
                                                    .color(VelvaTheme::TEXT_PRIMARY),
                                            );
                                        });
                                });
                            });
                            if !artist.subscribers.is_empty() {
                                ui.label(
                                    RichText::new(&artist.subscribers)
                                        .size(13.0)
                                        .color(VelvaTheme::TEXT_SECONDARY),
                                );
                            }
                            if !artist.description.is_empty() {
                                ui.add_space(4.0);
                                let desc = &artist.description;
                                let truncated = if desc.chars().count() > 195 {
                                    let mut end = 0;
                                    let mut count = 0;
                                    for (i, c) in desc.char_indices() {
                                        if count >= 195 {
                                            break;
                                        }
                                        end = i + c.len_utf8();
                                        count += 1;
                                    }
                                    // back up to word boundary
                                    let cut = desc[..end]
                                        .rfind(|c: char| c.is_whitespace())
                                        .unwrap_or(end);
                                    format!("{}…", &desc[..cut])
                                } else {
                                    desc.clone()
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(truncated)
                                            .size(12.5)
                                            .color(VelvaTheme::TEXT_MUTED),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    });
                });

                ui.add_space(14.0);
                if !artist.top_tracks.is_empty() {
                    ui.label(
                        RichText::new("Top Canciones")
                            .size(18.0)
                            .strong()
                            .color(VelvaTheme::TEXT_PRIMARY),
                    );
                    ui.add_space(8.0);
                    VelvaTheme::list_panel_frame().show(ui, |ui| {
                        for (idx, t) in artist.top_tracks.iter().enumerate() {
                            self.render_track_row(
                                ui,
                                t,
                                Some(idx),
                                &artist.top_tracks,
                                cur_id,
                                cur_status,
                                false,
                                deferred,
                            );
                        }
                    });
                }

                if !artist.albums.is_empty() {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new("Álbumes")
                            .size(18.0)
                            .strong()
                            .color(VelvaTheme::TEXT_PRIMARY),
                    );
                    ui.add_space(10.0);
                    egui::ScrollArea::horizontal()
                        .id_salt("velva_artist_albums")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for alb in &artist.albums {
                                    let tex = (!alb.cover_url.is_empty())
                                        .then(|| self.media.get_thumb(&self.rt, &alb.cover_url))
                                        .flatten();
                                    let resp = ui
                                        .vertical(|ui| {
                                            ui.set_width(128.0);
                                            let (r, _) = ui.allocate_exact_size(
                                                Vec2::splat(124.0),
                                                Sense::hover(),
                                            );
                                            VelvaTheme::paint_cover_art(
                                                ui,
                                                r,
                                                14.0,
                                                tex.as_ref(),
                                                false,
                                                None,
                                            );
                                            ui.add_space(6.0);
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(&alb.title)
                                                        .size(13.0)
                                                        .strong()
                                                        .color(VelvaTheme::TEXT_PRIMARY),
                                                )
                                                .truncate(),
                                            );
                                            ui.label(
                                                RichText::new(&alb.year)
                                                    .size(11.5)
                                                    .color(VelvaTheme::TEXT_MUTED),
                                            );
                                        })
                                        .response
                                        .interact(Sense::click());
                                    if resp.clicked() {
                                        let id =
                                            alb.browse_id.clone().unwrap_or_else(|| alb.id.clone());
                                        deferred.push(DeferredAction::OpenRemotePlaylist(id));
                                    }
                                    ui.add_space(10.0);
                                }
                            });
                        });
                }

                if !artist.related_artists.is_empty() {
                    ui.add_space(16.0);
                    ui.label(
                        RichText::new("Artistas similares")
                            .size(18.0)
                            .strong()
                            .color(VelvaTheme::TEXT_PRIMARY),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                        for rel in &artist.related_artists {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(&rel.name)
                                            .size(13.0)
                                            .color(VelvaTheme::TEXT_PRIMARY),
                                    )
                                    .fill(Color32::from_rgba_unmultiplied(14, 14, 20, 155))
                                    .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER_STRONG))
                                    .corner_radius(CornerRadius::same(20)),
                                )
                                .clicked()
                            {
                                deferred.push(DeferredAction::OpenArtist(
                                    rel.name.clone(),
                                    Some(rel.browse_id.clone()),
                                ));
                            }
                        }
                    });
                }
            }
            DrilldownPage::Playlist(detail) => {
                let cov_tex = detail
                    .cover_url
                    .as_deref()
                    .and_then(|u| self.media.get_full(&self.rt, u).map(|c| c.texture.clone()));
                VelvaTheme::glass_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(112.0), Sense::hover());
                        VelvaTheme::paint_cover_art(
                            ui,
                            r,
                            14.0,
                            cov_tex.as_ref(),
                            !self.power_saver,
                            None,
                        );
                        ui.add_space(16.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&detail.title)
                                    .size(23.0)
                                    .strong()
                                    .color(VelvaTheme::TEXT_PRIMARY),
                            );
                            if !detail.description.is_empty() {
                                ui.label(
                                    RichText::new(&detail.description)
                                        .size(13.0)
                                        .color(VelvaTheme::TEXT_SECONDARY),
                                );
                            }
                            ui.add_space(10.0);
                            if !detail.tracks.is_empty()
                                && ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("▶ Reproducir")
                                                .strong()
                                                .color(VelvaTheme::ACCENT_ON_PRIMARY),
                                        )
                                        .fill(VelvaTheme::ACCENT_PRIMARY)
                                        .corner_radius(CornerRadius::same(20)),
                                    )
                                    .clicked()
                            {
                                deferred.push(DeferredAction::PlayTrackInList(
                                    detail.tracks[0].clone(),
                                    detail.tracks.clone(),
                                ));
                            }
                        });
                    });
                });

                ui.add_space(14.0);
                VelvaTheme::list_panel_frame().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("velva_playlist_detail_scroll")
                        .show_rows(ui, 69.0, detail.tracks.len(), |ui, row_range| {
                            for idx in row_range {
                                let t = &detail.tracks[idx];
                                self.render_track_row(
                                    ui,
                                    t,
                                    Some(idx),
                                    &detail.tracks,
                                    cur_id,
                                    cur_status,
                                    false,
                                    deferred,
                                );
                                if let Some(next) = detail.tracks.get(idx + 1) {
                                    let saved_mix = self.snapshot.track_mixes.iter().find(|mix| {
                                        mix.from_track_id == t.id && mix.to_track_id == next.id
                                    });
                            let label = saved_mix
                                .map(|mix| {
                                    format!("Mix · {:.0}s · {}", mix.overlap_secs, mix.eq_mode)
                                })
                                .unwrap_or_else(|| "Mix".to_string());
                            let accent = VelvaTheme::vibrant_accent_color(
                                self.media.ambient.blended_color(self.power_saver),
                            );
                            ui.horizontal(|ui| {
                                ui.add_space(44.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(label)
                                                .size(11.5)
                                                .strong()
                                                .color(VelvaTheme::TEXT_PRIMARY),
                                        )
                                        .fill(Color32::from_rgba_unmultiplied(
                                            accent.r(),
                                            accent.g(),
                                            accent.b(),
                                            20,
                                        ))
                                        .stroke(Stroke::new(
                                            1.0_f32,
                                            Color32::from_rgba_unmultiplied(
                                                accent.r(),
                                                accent.g(),
                                                accent.b(),
                                                65,
                                            ),
                                        ))
                                        .corner_radius(CornerRadius::same(12)),
                                    )
                                    .clicked()
                                {
                                    self.open_track_mix_editor(t, next);
                                }
                            });
                            ui.add_space(4.0);
                        }
                    }
                });
                });
            }
        }
    }

    fn render_settings(&mut self, ui: &mut Ui) {
        ui.label(
            RichText::new("Ajustes")
                .size(25.0)
                .strong()
                .color(VelvaTheme::TEXT_PRIMARY),
        );
        ui.add_space(14.0);
        let mut config_dirty = false;
        let mut appearance_dirty = false;
        let mut automix_dirty = false;
        let dom_col = self.media.ambient.blended_color(self.power_saver);
        let accent_col = VelvaTheme::vibrant_accent_color(dom_col);
        let time = ui.input(|i| i.time) as f32;

        // 1. Velva Cloud & QR Celular
        VelvaTheme::glass_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Velva Cloud, QR Login & Handoff").size(16.5).strong().color(VelvaTheme::TEXT_PRIMARY));
                    let sub = if let Some(s) = &self.session {
                        format!("● Conectado: {}", s.email.as_deref().unwrap_or(&s.user_id))
                    } else {
                        "Escanea el código QR con Velva HarmonyOS o inicia sesión para Handoff en vivo.".to_string()
                    };
                    ui.label(RichText::new(sub).size(13.0).color(VelvaTheme::TEXT_SECONDARY));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Vincular / QR Sync").strong().color(Color32::BLACK))
                                .fill(accent_col)
                                .corner_radius(CornerRadius::same(18)),
                        )
                        .clicked()
                    {
                        self.sync_modal_open = true;
                    }
                });
            });
        });

        ui.add_space(12.0);

        // 2. 5 Mini-tarjetas Previsualizadoras Animadas en Tiempo Real para el Tema
        VelvaTheme::glass_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Tema Visual & Atmósfera en Vivo")
                    .size(16.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            ui.add_space(10.0);

            let avail_w = ui.available_width();
            let gap = 10.0_f32;
            let card_w = ((avail_w - gap * 4.0) / 5.0).clamp(115.0, 210.0);
            let card_h = 84.0_f32;

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                for mode in AccentTintMode::ALL {
                    let active = self.config.accent_tint_mode == mode;
                    let (r, resp) =
                        ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());
                    let p = ui.painter().with_clip_rect(r);

                    match mode {
                        AccentTintMode::Dynamic => {
                            let c1 = Color32::from_rgba_unmultiplied(
                                dom_col.r(),
                                dom_col.g(),
                                dom_col.b(),
                                175,
                            );
                            let c2 = Color32::from_rgb(10, 12, 20);
                            crate::theme::paint_rounded_gradient_rect(&p, r, 14.0, c1, c2, c2, c1);
                            let orb = Pos2::new(
                                r.center().x + (time * 1.4).cos() * 18.0,
                                r.center().y - 6.0 + (time * 1.8).sin() * 8.0,
                            );
                            crate::theme::paint_radial_glow(&p, orb, 44.0, accent_col, 0.40);
                        }
                        AccentTintMode::AutoSky => {
                            let top = Color32::from_rgb(0x0A, 0x22, 0x42);
                            let bot = Color32::from_rgb(0x1A, 0x46, 0x74);
                            crate::theme::paint_rounded_gradient_rect(
                                &p, r, 14.0, top, top, bot, bot,
                            );
                            let sun = Pos2::new(r.right() - 22.0, r.top() + 18.0);
                            crate::theme::paint_radial_glow(
                                &p,
                                sun,
                                28.0,
                                Color32::from_rgb(255, 240, 200),
                                0.45,
                            );
                        }
                        AccentTintMode::StarryNight => {
                            let top = Color32::from_rgb(0x03, 0x05, 0x0C);
                            let bot = Color32::from_rgb(0x0A, 0x11, 0x28);
                            crate::theme::paint_rounded_gradient_rect(
                                &p, r, 14.0, top, top, bot, bot,
                            );
                            for s in 0..14 {
                                let sx = r.left()
                                    + 10.0
                                    + ((s * 29) as f32 + time * 2.5)
                                        .rem_euclid((card_w - 20.0).max(10.0));
                                let sy = r.top() + 8.0 + ((s * 17) % 42) as f32;
                                let tw = ((time * 2.2 + s as f32).sin() * 0.5 + 0.5) * 180.0 + 60.0;
                                p.circle_filled(
                                    Pos2::new(sx, sy),
                                    if s % 4 == 0 { 1.3 } else { 0.85 },
                                    VelvaTheme::white_alpha(tw as u8),
                                );
                            }
                        }
                        AccentTintMode::PureBlack => {
                            p.rect_filled(
                                r,
                                CornerRadius::same(14),
                                Color32::from_rgb(0x04, 0x04, 0x06),
                            );
                        }
                        AccentTintMode::Vibrant => {
                            let v1 = accent_col;
                            let v2 = Color32::from_rgb(16, 12, 28);
                            crate::theme::paint_rounded_gradient_rect(&p, r, 14.0, v1, v2, v1, v2);
                        }
                    }

                    let footer = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - 26.0), r.max);
                    p.rect_filled(
                        footer,
                        CornerRadius::same(14),
                        Color32::from_rgba_unmultiplied(6, 8, 14, 195),
                    );
                    p.text(
                        footer.center(),
                        egui::Align2::CENTER_CENTER,
                        mode.label(),
                        VelvaTheme::bold_font_id(11.0),
                        if active { accent_col } else { Color32::WHITE },
                    );

                    if active && !self.power_saver {
                        crate::theme::paint_feathered_rounded_rect(
                            ui.painter(),
                            r,
                            14.0,
                            12.0,
                            accent_col,
                            0.42,
                        );
                    }
                    ui.painter().rect_stroke(
                        r,
                        CornerRadius::same(14),
                        if active {
                            Stroke::new(1.8_f32, accent_col)
                        } else if resp.hovered() {
                            Stroke::new(1.2_f32, VelvaTheme::white_alpha(120))
                        } else {
                            Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER)
                        },
                        egui::StrokeKind::Inside,
                    );

                    if resp.clicked() {
                        self.config.accent_tint_mode = mode;
                        config_dirty = true;
                    }
                }
            });

            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                for ff in VelvaFontFamily::ALL {
                    let active = self.config.font_family == ff;
                    if ui
                        .add(
                            egui::Button::new(RichText::new(ff.label()).size(12.5).color(
                                if active {
                                    Color32::BLACK
                                } else {
                                    VelvaTheme::TEXT_PRIMARY
                                },
                            ))
                            .fill(if active {
                                accent_col
                            } else {
                                VelvaTheme::FILL_DEFAULT
                            })
                            .corner_radius(CornerRadius::same(14)),
                        )
                        .clicked()
                    {
                        self.config.font_family = ff;
                        appearance_dirty = true;
                        config_dirty = true;
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Escala UI:")
                        .size(13.5)
                        .color(VelvaTheme::TEXT_SECONDARY),
                );
                let mut pct = (self.config.ui_scale * 100.0).round();
                if ui
                    .add(
                        egui::Slider::new(&mut pct, 90.0..=115.0)
                            .step_by(1.0)
                            .suffix("%"),
                    )
                    .changed()
                {
                    self.config.ui_scale = (pct / 100.0).clamp(0.90, 1.15);
                    appearance_dirty = true;
                    config_dirty = true;
                }
                ui.add_space(14.0);
                ui.label(
                    RichText::new("Blur Glass:")
                        .size(13.5)
                        .color(VelvaTheme::TEXT_SECONDARY),
                );
                let mut blur_pct = (self.config.blur_intensity * 100.0).round();
                if ui
                    .add(
                        egui::Slider::new(&mut blur_pct, 20.0..=150.0)
                            .step_by(5.0)
                            .suffix("%"),
                    )
                    .changed()
                {
                    self.config.blur_intensity = (blur_pct / 100.0).clamp(0.20, 1.50);
                    config_dirty = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let lbl = if self.power_saver {
                        "Ahorro Energía: ON"
                    } else {
                        "Ahorro Energía"
                    };
                    if ui.checkbox(&mut self.power_saver, lbl).changed() {
                        self.config.power_saver = self.power_saver;
                        config_dirty = true;
                    }
                });
            });
        });

        ui.add_space(12.0);

        // 3. Panel Automix & DJ Crossfade con gráfica de las 2 curvas cruzándose
        VelvaTheme::glass_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Automix & DJ Crossfade Pro")
                        .size(16.0)
                        .strong()
                        .color(VelvaTheme::TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.1}s de transición", self.config.crossfade_secs))
                            .size(12.5)
                            .strong()
                            .color(accent_col),
                    );
                });
            });
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                for curve in VelvaMixCurve::ALL {
                    let active = self.config.mix_curve == curve;
                    if ui
                        .add(
                            egui::Button::new(RichText::new(curve.label()).size(12.5).color(
                                if active {
                                    Color32::BLACK
                                } else {
                                    VelvaTheme::TEXT_PRIMARY
                                },
                            ))
                            .fill(if active {
                                accent_col
                            } else {
                                VelvaTheme::FILL_DEFAULT
                            })
                            .corner_radius(CornerRadius::same(14)),
                        )
                        .clicked()
                    {
                        self.config.mix_curve = curve;
                        automix_dirty = true;
                        config_dirty = true;
                    }
                }
            });

            ui.add_space(6.0);
            let (graph_rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 56.0), Sense::hover());
            ui.painter().rect_filled(
                graph_rect,
                CornerRadius::same(12),
                Color32::from_rgba_unmultiplied(8, 10, 16, 175),
            );
            ui.painter().rect_stroke(
                graph_rect,
                CornerRadius::same(12),
                Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
                egui::StrokeKind::Inside,
            );
            let inner_g = graph_rect.shrink2(Vec2::new(14.0, 10.0));
            let segs = 36usize;
            for i in 0..segs {
                let t0 = i as f32 / segs as f32;
                let t1 = (i + 1) as f32 / segs as f32;
                let (out0, in0, lpf0, _) = self.config.mix_curve.evaluate(t0);
                let (out1, in1, _, _) = self.config.mix_curve.evaluate(t1);
                let x0 = inner_g.left() + inner_g.width() * t0;
                let x1 = inner_g.left() + inner_g.width() * t1;
                let out_col = if lpf0 < 4000.0 {
                    Color32::from_rgba_unmultiplied(165, 130, 255, 190)
                } else {
                    VelvaTheme::white_alpha(150)
                };
                ui.painter().line_segment(
                    [
                        Pos2::new(x0, inner_g.bottom() - inner_g.height() * out0),
                        Pos2::new(x1, inner_g.bottom() - inner_g.height() * out1),
                    ],
                    Stroke::new(2.0_f32, out_col),
                );
                ui.painter().line_segment(
                    [
                        Pos2::new(x0, inner_g.bottom() - inner_g.height() * in0),
                        Pos2::new(x1, inner_g.bottom() - inner_g.height() * in1),
                    ],
                    Stroke::new(2.4_f32, accent_col),
                );
            }

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Crossfade:")
                        .size(13.5)
                        .color(VelvaTheme::TEXT_SECONDARY),
                );
                if ui
                    .add(
                        egui::Slider::new(&mut self.config.crossfade_secs, 0.0..=12.0)
                            .step_by(0.5)
                            .suffix(" s"),
                    )
                    .changed()
                {
                    automix_dirty = true;
                    config_dirty = true;
                }
                ui.add_space(10.0);
                if ui
                    .checkbox(&mut self.config.trim_silence, "Trim Silence")
                    .changed()
                {
                    automix_dirty = true;
                    config_dirty = true;
                }
                ui.add_space(10.0);
                if ui
                    .checkbox(&mut self.config.volume_normalization, "Normalización LUFS")
                    .changed()
                {
                    automix_dirty = true;
                    config_dirty = true;
                }
            });
        });

        ui.add_space(12.0);

        // 4. Ecualizador (5 Bandas)
        VelvaTheme::glass_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (eq_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_icon(
                    ui.painter(),
                    eq_r.center(),
                    15.0,
                    VelvaIcon::Equalizer,
                    VelvaTheme::TEXT_PRIMARY,
                );
                ui.label(
                    RichText::new("Ecualizador (5 Bandas)")
                        .size(16.0)
                        .strong()
                        .color(VelvaTheme::TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Reset").clicked() {
                        self.config.eq_preset = VelvaEqPreset::Flat;
                        self.config.eq_gains = [0.0; 5];
                        self.audio.set_eq_gains(self.config.eq_gains);
                        config_dirty = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                for preset in VelvaEqPreset::ALL {
                    let active = self.config.eq_preset == preset;
                    if ui
                        .add(
                            egui::Button::new(RichText::new(preset.label()).size(12.5).color(
                                if active {
                                    Color32::BLACK
                                } else {
                                    VelvaTheme::TEXT_PRIMARY
                                },
                            ))
                            .fill(if active {
                                accent_col
                            } else {
                                VelvaTheme::FILL_DEFAULT
                            })
                            .corner_radius(CornerRadius::same(14)),
                        )
                        .clicked()
                    {
                        self.config.eq_preset = preset;
                        if preset != VelvaEqPreset::Custom {
                            self.config.eq_gains = preset.gains_db();
                            self.audio.set_eq_gains(self.config.eq_gains);
                        }
                        config_dirty = true;
                    }
                }
            });
            ui.add_space(8.0);
            for (idx, label) in VELVA_EQ_BAND_LABELS.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [56.0, 22.0],
                        egui::Label::new(
                            RichText::new(*label)
                                .size(13.0)
                                .color(VelvaTheme::TEXT_SECONDARY),
                        ),
                    );
                    let mut val = self.config.eq_gains[idx];
                    let slider_w = (ui.available_width() - 70.0).clamp(140.0, 360.0);
                    let resp = ui
                        .scope(|ui| {
                            ui.style_mut().spacing.slider_width = slider_w;
                            ui.add(
                                egui::Slider::new(&mut val, -12.0..=12.0)
                                    .step_by(0.5)
                                    .show_value(false),
                            )
                        })
                        .inner;
                    if resp.changed() {
                        self.config.eq_gains[idx] = val;
                        self.config.eq_preset = VelvaEqPreset::Custom;
                        self.audio.set_eq_gains(self.config.eq_gains);
                        config_dirty = true;
                    }
                    ui.label(
                        RichText::new(format!("{:+.1} dB", self.config.eq_gains[idx]))
                            .size(12.5)
                            .color(VelvaTheme::TEXT_PRIMARY),
                    );
                });
            }
        });

        ui.add_space(12.0);

        // 5. Calidad de Audio, Letras, Sleep Timer y Límite LRU de Caché
        VelvaTheme::glass_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("Audio, Letras, Sleep Timer & Caché LRU")
                    .size(16.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for (q, label) in [
                    (VelvaAudioQuality::Standard, "Estándar (128 kbps)"),
                    (VelvaAudioQuality::High, "Alta Fidelidad (256 kbps)"),
                    (VelvaAudioQuality::Lossless, "Lossless Hi-Res"),
                ] {
                    if ui.radio_value(&mut self.audio_quality, q, label).changed() {
                        self.config.audio_quality = self.audio_quality;
                        config_dirty = true;
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Offset letras:")
                        .size(13.5)
                        .color(VelvaTheme::TEXT_SECONDARY),
                );
                if ui.button("-50ms").clicked() {
                    self.player_ui.lyrics_offset_ms =
                        (self.player_ui.lyrics_offset_ms - 50).clamp(-5000, 5000);
                    self.config.lyrics_offset_ms = self.player_ui.lyrics_offset_ms;
                    config_dirty = true;
                }
                ui.label(
                    RichText::new(format!("{:+}ms", self.player_ui.lyrics_offset_ms))
                        .size(14.5)
                        .strong(),
                );
                if ui.button("+50ms").clicked() {
                    self.player_ui.lyrics_offset_ms =
                        (self.player_ui.lyrics_offset_ms + 50).clamp(-5000, 5000);
                    self.config.lyrics_offset_ms = self.player_ui.lyrics_offset_ms;
                    config_dirty = true;
                }
                ui.add_space(14.0);
                ui.label(
                    RichText::new("Sleep Timer:")
                        .size(13.5)
                        .color(VelvaTheme::TEXT_SECONDARY),
                );
                for (mins, lbl) in [(0u32, "Off"), (15, "15m"), (30, "30m"), (60, "60m")] {
                    let active = self.sleep_timer_mins == mins;
                    if ui
                        .add(
                            egui::Button::new(RichText::new(lbl).size(12.0).color(if active {
                                Color32::BLACK
                            } else {
                                VelvaTheme::TEXT_PRIMARY
                            }))
                            .fill(if active {
                                accent_col
                            } else {
                                VelvaTheme::FILL_DEFAULT
                            })
                            .corner_radius(CornerRadius::same(12)),
                        )
                        .clicked()
                    {
                        self.sleep_timer_mins = mins;
                        self.sleep_timer_until = if mins > 0 {
                            Some(Instant::now() + Duration::from_secs(mins as u64 * 60))
                        } else {
                            None
                        };
                    }
                }
                if let Some(until) = self.sleep_timer_until {
                    let rem_s = until.saturating_duration_since(Instant::now()).as_secs();
                    ui.label(
                        RichText::new(format!("({}:{:02})", rem_s / 60, rem_s % 60))
                            .size(12.0)
                            .color(accent_col),
                    );
                }
            });

            ui.add_space(10.0);
            let total_bytes = self
                .cached_disk_cache_bytes
                .filter(|(_, cached_at)| cached_at.elapsed() < Duration::from_secs(10))
                .map(|(bytes, _)| bytes)
                .unwrap_or_else(|| {
                    let bytes =
                        VelvaMediaCache::disk_cache_bytes() + VelvaLyricsEngine::cache_size_bytes();
                    self.cached_disk_cache_bytes = Some((bytes, Instant::now()));
                    bytes
                });
            let mb = total_bytes as f64 / (1024.0 * 1024.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("Caché en disco: {mb:.1} MB / LRU:"))
                        .size(13.0)
                        .color(VelvaTheme::TEXT_SECONDARY),
                );
                for limit in [100u64, 250, 500] {
                    let active = self.config.cache_limit_mb == limit;
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(format!("{limit} MB"))
                                    .size(12.0)
                                    .color(if active {
                                        Color32::BLACK
                                    } else {
                                        VelvaTheme::TEXT_PRIMARY
                                    }),
                            )
                            .fill(if active {
                                accent_col
                            } else {
                                VelvaTheme::FILL_DEFAULT
                            })
                            .corner_radius(CornerRadius::same(12)),
                        )
                        .clicked()
                    {
                        self.config.cache_limit_mb = limit;
                        VelvaMediaCache::enforce_disk_cache_limit(limit);
                        config_dirty = true;
                    }
                }
                if ui.button("Vaciar Caché").clicked() {
                    self.media.clear_disk_cache();
                    VelvaLyricsEngine::clear_cache();
                    let bytes =
                        VelvaMediaCache::disk_cache_bytes() + VelvaLyricsEngine::cache_size_bytes();
                    self.cached_disk_cache_bytes = Some((bytes, Instant::now()));
                    self.status = "Caché local liberada".to_string();
                }
            });
        });

        if automix_dirty {
            self.audio.set_automix_params(
                self.config.mix_curve,
                self.config.crossfade_secs,
                self.config.trim_silence,
                self.config.volume_normalization,
            );
        }
        if appearance_dirty {
            VelvaTheme::apply(ui.ctx(), self.config.font_family, self.config.ui_scale);
        }
        if config_dirty {
            self.config.save();
        }
    }

    fn ensure_qr_texture(&mut self, ctx: &egui::Context, uri: &str) {
        if self.qr_encoded_uri == uri && self.qr_texture.is_some() {
            return;
        }
        let Ok(code) =
            qrcode::QrCode::with_error_correction_level(uri.as_bytes(), qrcode::EcLevel::H)
        else {
            return;
        };
        let modules = code.width();
        let quiet = 2usize;
        let total_m = modules + quiet * 2;
        let scale = 6usize;
        let img_size = total_m * scale;
        let mut pixels = vec![Color32::WHITE; img_size * img_size];

        for my in 0..modules {
            for mx in 0..modules {
                if code[(mx, my)] == qrcode::Color::Dark {
                    let px0 = (mx + quiet) * scale;
                    let py0 = (my + quiet) * scale;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            pixels[(py0 + dy) * img_size + (px0 + dx)] =
                                Color32::from_rgb(10, 12, 20);
                        }
                    }
                }
            }
        }
        let color_img = egui::ColorImage {
            size: [img_size, img_size],
            pixels,
        };
        self.qr_texture = Some(ctx.load_texture(
            "velva_qr_auth_tex",
            color_img,
            egui::TextureOptions::NEAREST,
        ));
        self.qr_encoded_uri = uri.to_string();
    }

    fn render_sync_modal(&mut self, ctx: &egui::Context) {
        if !self.sync_modal_open {
            self.lan_start_attempted = false;
            return;
        }
        if self.lan_server.is_none() && !self.busy && !self.lan_start_attempted {
            self.start_lan_server();
        }
        let pending_qr_uri = self.lan_server.as_ref().map(|s| s.qr_uri.clone());
        if let Some(uri) = pending_qr_uri {
            self.ensure_qr_texture(ctx, &uri);
        }
        if let Some(srv) = &self.lan_server {
            if let Ok(mut guard) = srv.pending_auth.try_lock() {
                if let Some(payload) = guard.take() {
                    let _ = self.tx.send(VelvaAppEvent::QrAuthReceived(payload));
                }
            }
        }
        let dom_col = self.media.ambient.blended_color(self.power_saver);
        let accent_col = VelvaTheme::vibrant_accent_color(dom_col);

        egui::Area::new(egui::Id::new("velva_sync_modal_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                let screen = ctx.screen_rect();
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    Color32::from_rgba_unmultiplied(0, 0, 0, 185),
                );
                if ui.allocate_rect(screen, Sense::click()).clicked() {
                    self.config.onboarding_seen = true;
                    self.config.save();
                    self.sync_modal_open = false;
                }
            });

        egui::Window::new("velva_sync_modal")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .min_width(680.0)
            .max_width(680.0)
            .frame(
                VelvaTheme::elevated_modal_frame()
                    .inner_margin(egui::Margin::same(24)),
            )
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                ui.set_width(632.0);

                // FILA 1: Logo + Título completo a la izquierda y botón circular ✕ a la derecha (sin pestañas aquí arriba)
                ui.horizontal(|ui| {
                    if let Some(logo) = &self.logo_tex {
                        let (lr, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                        VelvaTheme::paint_rounded_texture(ui, lr, 7, logo);
                        ui.add_space(8.0);
                    }
                    ui.label(
                        RichText::new("Velva Cloud & Vinculación Instantánea")
                            .font(VelvaTheme::bold_font_id(20.0))
                            .color(VelvaTheme::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (close_r, close_resp) =
                            ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                        ui.painter().circle_filled(
                            close_r.center(),
                            15.0,
                            if close_resp.hovered() {
                                VelvaTheme::FILL_HOVER
                            } else {
                                VelvaTheme::FILL_DEFAULT
                            },
                        );
                        ui.painter().circle_stroke(
                            close_r.center(),
                            15.0,
                            Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
                        );
                        paint_icon(
                            ui.painter(),
                            close_r.center(),
                            11.5,
                            VelvaIcon::Close,
                            VelvaTheme::TEXT_PRIMARY,
                        );
                        if close_resp.clicked() {
                            self.config.onboarding_seen = true;
                            self.config.save();
                            self.sync_modal_open = false;
                        }
                    });
                });

                ui.add_space(12.0);

                // FILA 2: Segmented Control de pestañas con padding horizontal amplio (14px)
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(8, 10, 16, 180))
                    .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(egui::Margin::symmetric(6, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.style_mut().spacing.button_padding = Vec2::new(14.0, 6.0);
                            for (tab, label) in [
                                (SyncModalTab::Supabase, "QR & Cuenta"),
                                (SyncModalTab::WifiPin, "Peer Manual"),
                                (SyncModalTab::Archive, "Archivo .velva"),
                            ] {
                                let active = self.sync_tab == tab;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(label).size(12.5).strong().color(
                                                if active {
                                                    Color32::BLACK
                                                } else {
                                                    VelvaTheme::TEXT_SECONDARY
                                                },
                                            ),
                                        )
                                        .fill(if active {
                                            accent_col
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .corner_radius(CornerRadius::same(12)),
                                    )
                                    .clicked()
                                {
                                    if tab == SyncModalTab::WifiPin && self.sync_tab != tab {
                                        self.sync_error.clear();
                                    }
                                    self.sync_tab = tab;
                                }
                            }
                        });
                    });

                ui.add_space(18.0);

                match self.sync_tab {
                    SyncModalTab::Supabase => {
                        // 2 Columnas exactas: 270px (Izquierda) + 20px margen + 1px línea vertical + 20px margen + 321px (Derecha)
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;

                            // COLUMNA IZQUIERDA (270px): QR 168x168 + 6 cajas de PIN + Host LAN centrado
                            ui.allocate_ui_with_layout(
                                Vec2::new(270.0, 296.0),
                                Layout::top_down(Align::Center),
                                |ui| {
                                    ui.set_width(270.0);
                                    ui.label(
                                        RichText::new("Escanear con Velva Móvil")
                                            .size(15.5)
                                            .strong()
                                            .color(Color32::WHITE),
                                    );
                                    ui.add_space(2.0);
                                    ui.label(
                                        RichText::new("Sincroniza cuenta y biblioteca por Wi-Fi LAN")
                                            .size(11.5)
                                            .color(VelvaTheme::TEXT_SECONDARY),
                                    );
                                    ui.add_space(12.0);

                                    let (qr_box, _) =
                                        ui.allocate_exact_size(Vec2::splat(168.0), Sense::hover());
                                    if !self.power_saver {
                                        crate::theme::paint_feathered_rounded_rect(
                                            ui.painter(),
                                            qr_box,
                                            16.0,
                                            14.0,
                                            accent_col,
                                            0.36,
                                        );
                                    }
                                    ui.painter().rect_filled(
                                        qr_box,
                                        CornerRadius::same(16),
                                        Color32::WHITE,
                                    );
                                    if let Some(qr_tex) = &self.qr_texture {
                                        let inner_qr = qr_box.shrink(8.0);
                                        egui::Image::from_texture((qr_tex.id(), inner_qr.size()))
                                            .paint_at(ui, inner_qr);
                                    }
                                    if let Some(logo) = &self.logo_tex {
                                        let logo_r = Rect::from_center_size(
                                            qr_box.center(),
                                            Vec2::splat(34.0),
                                        );
                                        ui.painter().rect_filled(
                                            logo_r.expand(3.0),
                                            CornerRadius::same(9),
                                            Color32::WHITE,
                                        );
                                        VelvaTheme::paint_rounded_texture(ui, logo_r, 8, logo);
                                    }

                                    ui.add_space(12.0);
                                    let pin_str = self
                                        .lan_server
                                        .as_ref()
                                        .map(|s| s.pin.as_str())
                                        .unwrap_or("------");
                                    let host_str = self
                                        .lan_server
                                        .as_ref()
                                        .map(|s| s.addr.as_str())
                                        .unwrap_or("Iniciando...");

                                    ui.horizontal(|ui| {
                                        let box_w = 32.0_f32;
                                        let gap = 6.0_f32;
                                        let total_w = 6.0 * box_w + 5.0 * gap;
                                        let pad = ((270.0 - total_w) * 0.5).max(0.0);
                                        ui.add_space(pad);
                                        ui.spacing_mut().item_spacing.x = gap;
                                        for ch in pin_str.chars().take(6) {
                                            let (box_r, _) = ui.allocate_exact_size(
                                                Vec2::new(box_w, 36.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().rect_filled(
                                                box_r,
                                                CornerRadius::same(8),
                                                VelvaTheme::FILL_HOVER,
                                            );
                                            ui.painter().rect_stroke(
                                                box_r,
                                                CornerRadius::same(8),
                                                Stroke::new(1.0_f32, accent_col),
                                                egui::StrokeKind::Inside,
                                            );
                                            ui.painter().text(
                                                box_r.center(),
                                                egui::Align2::CENTER_CENTER,
                                                ch.to_string(),
                                                VelvaTheme::bold_font_id(16.5),
                                                Color32::WHITE,
                                            );
                                        }
                                    });
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(format!("Host LAN: {host_str}"))
                                            .size(11.0)
                                            .color(VelvaTheme::TEXT_MUTED),
                                    );
                                },
                            );

                            // LÍNEA DIVISORIA VERTICAL SUTIL (20px margen izq + 1px línea + 20px margen der)
                            ui.add_space(20.0);
                            let (sep_r, _) =
                                ui.allocate_exact_size(Vec2::new(1.0, 286.0), Sense::hover());
                            ui.painter().line_segment(
                                [
                                    Pos2::new(sep_r.center().x, sep_r.top() + 6.0),
                                    Pos2::new(sep_r.center().x, sep_r.bottom() - 6.0),
                                ],
                                Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
                            );
                            ui.add_space(20.0);

                            // COLUMNA DERECHA (~321px restantes): Inputs 100% ancho + Botones 50%/50% abajo
                            let right_w = ui.available_width().max(290.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(right_w, 296.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_width(right_w);
                                    ui.add_space(4.0);
                                    if let Some(session) = self.session.clone() {
                                        ui.label(
                                            RichText::new("Sesión Cloud Activa")
                                                .size(16.0)
                                                .strong()
                                                .color(Color32::WHITE),
                                        );
                                        ui.add_space(10.0);
                                        egui::Frame::new()
                                            .fill(Color32::from_rgba_unmultiplied(46, 204, 113, 35))
                                            .stroke(Stroke::new(1.0_f32,
                                                Color32::from_rgb(110, 235, 160),
                                            ))
                                            .corner_radius(CornerRadius::same(12))
                                            .inner_margin(egui::Margin::symmetric(12, 10))
                                            .show(ui, |ui| {
                                                ui.set_width(right_w - 24.0);
                                                ui.label(
                                                    RichText::new(format!(
                                                        "● {}",
                                                        session
                                                            .email
                                                            .as_deref()
                                                            .unwrap_or(&session.user_id)
                                                    ))
                                                    .size(13.5)
                                                    .strong()
                                                    .color(Color32::from_rgb(110, 235, 160)),
                                                );
                                            });
                                        if !self.last_sync_at.is_empty() {
                                            ui.add_space(8.0);
                                            ui.label(
                                                RichText::new(format!(
                                                    "Última sync: {}",
                                                    self.last_sync_at
                                                ))
                                                .size(12.0)
                                                .color(VelvaTheme::TEXT_MUTED),
                                            );
                                        }
                                        ui.add_space(18.0);
                                        let half_btn = (right_w - 10.0) * 0.5;
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 10.0;
                                            if ui
                                                .add_enabled(
                                                    !self.busy,
                                                    egui::Button::new(
                                                        RichText::new("⬆ Push Sync")
                                                            .strong()
                                                            .color(Color32::BLACK),
                                                    )
                                                    .fill(accent_col)
                                                    .min_size(Vec2::new(half_btn, 36.0))
                                                    .corner_radius(CornerRadius::same(14)),
                                                )
                                                .clicked()
                                            {
                                                self.busy = true;
                                                let client = self.supabase.clone();
                                                let tx = RepaintSender {
                                                    tx: self.tx.clone(),
                                                    ctx: self.egui_ctx.clone(),
                                                };
                                                let mut snap = self.snapshot.clone();
                                                snap.updated_at = Utc::now();
                                                self.snapshot = snap.clone();
                                                let ts = snap
                                                    .updated_at
                                                    .format("%Y-%m-%d %H:%M UTC")
                                                    .to_string();
                                                let sess_push = session.clone();
                                                self.rt.spawn(async move {
                                                    match client
                                                        .push_snapshot(&sess_push, &snap)
                                                        .await
                                                    {
                                                        Ok(()) => {
                                                            let _ = tx
                                                                .send(VelvaAppEvent::SyncPushed(ts));
                                                        }
                                                        Err(e) => {
                                                            let _ = tx.send(VelvaAppEvent::Error(
                                                                e.to_string(),
                                                            ));
                                                        }
                                                    }
                                                });
                                            }
                                            if ui
                                                .add_enabled(
                                                    !self.busy,
                                                    egui::Button::new("⬇ Pull Sync")
                                                        .min_size(Vec2::new(half_btn, 36.0))
                                                        .corner_radius(CornerRadius::same(14)),
                                                )
                                                .clicked()
                                            {
                                                self.busy = true;
                                                let client = self.supabase.clone();
                                                let tx = RepaintSender {
                                                    tx: self.tx.clone(),
                                                    ctx: self.egui_ctx.clone(),
                                                };
                                                let sess = session.clone();
                                                self.rt.spawn(async move {
                                                    match client.pull_snapshot(&sess).await {
                                                        Ok(snap) => {
                                                            let _ = tx.send(
                                                                VelvaAppEvent::SyncPulled(snap),
                                                            );
                                                        }
                                                        Err(e) => {
                                                            let _ = tx.send(VelvaAppEvent::Error(
                                                                e.to_string(),
                                                            ));
                                                        }
                                                    }
                                                });
                                            }
                                        });
                                        ui.add_space(12.0);
                                        if ui
                                            .add_sized(
                                                [right_w, 34.0],
                                                egui::Button::new("Cerrar sesión")
                                                    .corner_radius(CornerRadius::same(14)),
                                            )
                                            .clicked()
                                        {
                                            self.session = None;
                                            self.remote_playback = None;
                                            self.remote_playback_track = None;
                                            self.last_sync_at.clear();
                                            VelvaDesktopConfig::clear_session();
                                            self.status = "Sesión cerrada".to_string();
                                        }
                                    } else {
                                        ui.label(
                                            RichText::new(if self.is_signup_mode {
                                                "Crear Cuenta Velva Cloud"
                                            } else {
                                                "Iniciar Sesión con Correo"
                                            })
                                            .size(15.5)
                                            .strong()
                                            .color(Color32::WHITE),
                                        );
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(
                                                "Sincroniza tu historial y Handoff entre PC y móvil",
                                            )
                                            .size(11.5)
                                            .color(VelvaTheme::TEXT_SECONDARY),
                                        );
                                        ui.add_space(16.0);

                                        egui::Frame::new()
                                            .fill(Color32::from_rgba_unmultiplied(12, 14, 22, 200))
                                            .stroke(Stroke::new(1.0_f32,
                                                VelvaTheme::GLASS_BORDER_STRONG,
                                            ))
                                            .corner_radius(CornerRadius::same(12))
                                            .inner_margin(egui::Margin::symmetric(12, 9))
                                            .show(ui, |ui| {
                                                ui.set_width(right_w - 24.0);
                                                ui.add_sized(
                                                    [right_w - 24.0, 22.0],
                                                    egui::TextEdit::singleline(&mut self.email)
                                                        .frame(false)
                                                        .desired_width(f32::INFINITY)
                                                        .hint_text("✉  correo@ejemplo.com"),
                                                );
                                            });
                                        ui.add_space(10.0);

                                        egui::Frame::new()
                                            .fill(Color32::from_rgba_unmultiplied(12, 14, 22, 200))
                                            .stroke(Stroke::new(1.0_f32,
                                                VelvaTheme::GLASS_BORDER_STRONG,
                                            ))
                                            .corner_radius(CornerRadius::same(12))
                                            .inner_margin(egui::Margin::symmetric(12, 9))
                                            .show(ui, |ui| {
                                                ui.set_width(right_w - 24.0);
                                                ui.horizontal(|ui| {
                                                    let pw_w = (right_w - 86.0).max(120.0);
                                                    ui.add_sized(
                                                        [pw_w, 22.0],
                                                        egui::TextEdit::singleline(
                                                            &mut self.password,
                                                        )
                                                        .frame(false)
                                                        .desired_width(pw_w)
                                                        .password(!self.show_password)
                                                        .hint_text("🔒  Contraseña"),
                                                    );
                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            if ui
                                                                .button(
                                                                    RichText::new(
                                                                        if self.show_password {
                                                                            "Ocultar"
                                                                        } else {
                                                                            "Ver"
                                                                        },
                                                                    )
                                                                    .size(11.0),
                                                                )
                                                                .clicked()
                                                            {
                                                                self.show_password =
                                                                    !self.show_password;
                                                            }
                                                        },
                                                    );
                                                });
                                            });

                                        ui.add_space(16.0);
                                        let btn_label = if self.is_signup_mode {
                                            "Crear Cuenta"
                                        } else {
                                            "Entrar a Velva Cloud"
                                        };
                                        if ui
                                            .add_sized(
                                                [right_w, 38.0],
                                                egui::Button::new(
                                                    RichText::new(btn_label)
                                                        .size(13.5)
                                                        .strong()
                                                        .color(Color32::BLACK),
                                                )
                                                .fill(accent_col)
                                                .corner_radius(CornerRadius::same(19)),
                                            )
                                            .clicked()
                                            && !self.busy
                                        {
                                            self.busy = true;
                                            let client = self.supabase.clone();
                                            let tx = RepaintSender {
                                                tx: self.tx.clone(),
                                                ctx: self.egui_ctx.clone(),
                                            };
                                            let email = self.email.clone();
                                            let password = self.password.clone();
                                            let signup = self.is_signup_mode;
                                            self.rt.spawn(async move {
                                                let res = if signup {
                                                    client.sign_up(&email, &password).await
                                                } else {
                                                    client.sign_in(&email, &password).await
                                                };
                                                match res {
                                                    Ok(sess) => {
                                                        let _ =
                                                            tx.send(VelvaAppEvent::SignedIn(sess));
                                                    }
                                                    Err(e) => {
                                                        let _ = tx.send(VelvaAppEvent::Error(
                                                            e.to_string(),
                                                        ));
                                                    }
                                                }
                                            });
                                        }

                                        ui.add_space(10.0);
                                        // 2 botones secundarios repartidos en 2 mitades exactas (50% / 50%) sin desbordarse
                                        let half_w = (right_w - 8.0) * 0.5;
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 8.0;
                                            let toggle_lbl = if self.is_signup_mode {
                                                "Ya tengo cuenta"
                                            } else {
                                                "Crear cuenta nueva"
                                            };
                                            if ui
                                                .add_sized(
                                                    [half_w, 32.0],
                                                    egui::Button::new(
                                                        RichText::new(toggle_lbl)
                                                            .size(11.5)
                                                            .color(VelvaTheme::TEXT_PRIMARY),
                                                    )
                                                    .fill(VelvaTheme::FILL_DEFAULT)
                                                    .corner_radius(CornerRadius::same(14)),
                                                )
                                                .clicked()
                                            {
                                                self.is_signup_mode = !self.is_signup_mode;
                                            }

                                            if ui
                                                .add_sized(
                                                    [half_w, 32.0],
                                                    egui::Button::new(
                                                        RichText::new("Modo Local")
                                                            .size(11.5)
                                                            .color(VelvaTheme::TEXT_SECONDARY),
                                                    )
                                                    .fill(VelvaTheme::FILL_SUBTLE)
                                                    .corner_radius(CornerRadius::same(14)),
                                                )
                                                .on_hover_text("Continuar sin cuenta en la nube")
                                                .clicked()
                                            {
                                                self.config.onboarding_seen = true;
                                                self.config.save();
                                                self.sync_modal_open = false;
                                            }
                                        });
                                    }
                                },
                            );
                        });
                    }
                    SyncModalTab::WifiPin => {
                        if let Some(srv) = &self.lan_server {
                            ui.label(
                                RichText::new(format!(
                                    "Host activo: {}  |  PIN: {}",
                                    srv.addr, srv.pin
                                ))
                                .size(14.0)
                                .strong()
                                .color(Color32::from_rgb(110, 235, 160)),
                            );
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label("Puerto:");
                            ui.add_sized(
                                [90.0, 30.0],
                                egui::TextEdit::singleline(&mut self.lan_port_input),
                            );
                            if self.lan_server.is_some() {
                                if ui.button("Detener Host").clicked() {
                                    self.stop_lan_server();
                                }
                            } else if ui.button("Iniciar Host").clicked() {
                                self.start_lan_server();
                            }
                        });
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.label("Peer (ip:puerto):");
                            ui.add_sized(
                                [240.0, 30.0],
                                egui::TextEdit::singleline(&mut self.lan_peer_input),
                            );
                        });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label("PIN (6 dígitos):");
                            ui.add_sized(
                                [120.0, 30.0],
                                egui::TextEdit::singleline(&mut self.lan_pin_input),
                            );
                            if ui
                                .add_enabled(
                                    !self.busy,
                                    egui::Button::new(
                                        RichText::new("Emparejar y Sincronizar")
                                            .strong()
                                            .color(Color32::BLACK),
                                    )
                                    .fill(accent_col)
                                    .corner_radius(CornerRadius::same(14)),
                                )
                                .clicked()
                            {
                                self.busy = true;
                                let peer = self.lan_peer_input.clone();
                                let pin = self.lan_pin_input.clone();
                                let snap = self.snapshot.clone();
                                let tx = RepaintSender {
                                    tx: self.tx.clone(),
                                    ctx: self.egui_ctx.clone(),
                                };
                                self.rt.spawn(async move {
                                    match pair_and_sync_with_peer(&peer, &pin, &snap).await {
                                        Ok(merged) => {
                                            let _ = tx.send(VelvaAppEvent::LanSynced(merged));
                                        }
                                        Err(e) => {
                                            let _ = tx.send(VelvaAppEvent::Error(e.to_string()));
                                        }
                                    }
                                });
                            }
                        });
                    }
                    SyncModalTab::Archive => {
                        ui.label(
                            RichText::new("Respaldo portátil .velva (JSON)")
                                .size(15.0)
                                .strong(),
                        );
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label("Ruta:");
                            ui.add_sized(
                                [460.0, 30.0],
                                egui::TextEdit::singleline(&mut self.archive_path_input),
                            );
                        });
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Exportar .velva")
                                            .strong()
                                            .color(Color32::BLACK),
                                    )
                                    .fill(accent_col)
                                    .corner_radius(CornerRadius::same(14)),
                                )
                                .clicked()
                            {
                                let arch = VelvaArchive::new(
                                    "Velva Desktop",
                                    self.snapshot.clone(),
                                    self.snapshot.transitions.clone(),
                                );
                                match arch.export_to_file(&self.archive_path_input) {
                                    Ok(()) => {
                                        let _ = self.tx.send(VelvaAppEvent::ArchiveExported(
                                            self.archive_path_input.clone(),
                                        ));
                                    }
                                    Err(e) => {
                                        let _ = self.tx.send(VelvaAppEvent::Error(e.to_string()));
                                    }
                                }
                            }
                            if ui
                                .add(
                                    egui::Button::new("Importar .velva")
                                        .corner_radius(CornerRadius::same(14)),
                                )
                                .clicked()
                            {
                                match VelvaArchive::import_from_file(&self.archive_path_input) {
                                    Ok(arch) => {
                                        let _ = self.tx.send(VelvaAppEvent::ArchiveImported(arch));
                                    }
                                    Err(e) => {
                                        let _ = self.tx.send(VelvaAppEvent::Error(e.to_string()));
                                    }
                                }
                            }
                        });
                    }
                }

                if !self.sync_error.is_empty() {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(&self.sync_error)
                            .size(12.0)
                            .color(VelvaTheme::ERROR_TEXT),
                    );
                }
            });
    }

    fn render_remote_handoff_banner(&mut self, ctx: &egui::Context) {
        let Some(remote) = self.remote_playback.as_ref() else {
            return;
        };
        if let Some(dismissed) = self.dismissed_remote_updated_at {
            if dismissed >= remote.updated_at {
                return;
            }
        }
        let Some(track) = self.remote_playback_track.as_ref() else {
            return;
        };

        let elapsed_ms = Utc::now()
            .signed_duration_since(remote.updated_at)
            .num_milliseconds()
            .max(0) as u64;
        let spd = if remote.speed > 0.0 {
            remote.speed as f64
        } else {
            1.0
        };
        let extrapolated_pos_ms = if remote.is_playing {
            remote.position_ms + (elapsed_ms as f64 * spd) as u64
        } else {
            remote.position_ms
        };
        let display_ms = if track.duration_ms > 0 {
            extrapolated_pos_ms.min(track.duration_ms)
        } else {
            extrapolated_pos_ms
        };
        let device_name = velva_core::sanitize_display_text(&remote.device_name);
        let updated_at = remote.updated_at;
        let track_title = track.title.clone();

        egui::Window::new("velva_remote_handoff_banner")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_BOTTOM, Vec2::new(-22.0, -90.0))
            .fixed_size(Vec2::new(380.0, 70.0))
            .frame(
                egui::Frame::new()
                    .fill(VelvaTheme::GLASS_BG)
                    .stroke(Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER_STRONG))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(egui::Margin::symmetric(14, 11)),
            )
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(format!("Sonando en {device_name}"))
                                .size(11.5)
                                .color(VelvaTheme::TEXT_MUTED),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} ({})",
                                track_title,
                                format_duration(display_ms)
                            ))
                            .size(13.5)
                            .strong()
                            .color(VelvaTheme::TEXT_PRIMARY),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button(RichText::new("✕").size(12.5).color(VelvaTheme::TEXT_MUTED))
                            .clicked()
                        {
                            self.dismissed_remote_updated_at = Some(updated_at);
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Reproducir aquí")
                                        .size(12.0)
                                        .strong()
                                        .color(VelvaTheme::ACCENT_ON_PRIMARY),
                                )
                                .fill(VelvaTheme::ACCENT_PRIMARY)
                                .corner_radius(CornerRadius::same(14)),
                            )
                            .clicked()
                        {
                            if let Some(remote) = self.remote_playback.clone() {
                                self.resume_remote_playback(&remote);
                                if remote.queue.is_empty() {
                                    if let Some(track) = self.remote_playback_track.clone() {
                                        self.append_autoplay_radio(track);
                                    }
                                }
                            }
                            self.dismissed_remote_updated_at = Some(updated_at);
                            self.remote_playback = None;
                            self.remote_playback_track = None;
                        }
                    });
                });
            });
    }

    fn render_playlist_picker_modal(
        &mut self,
        ctx: &egui::Context,
        deferred: &mut Vec<DeferredAction>,
    ) {
        let Some(track) = self.playlist_picker_track.clone() else {
            return;
        };

        // Animación exótica de despliegue (cubic-bezier scale + slide + fade) desde el botón ⋮
        let anim_t = if self.power_saver {
            1.0_f32
        } else {
            let elapsed = self
                .playlist_picker_opened
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or(1.0);
            let raw = (elapsed / 0.18).clamp(0.0, 1.0);
            if raw < 1.0 {
                if !ctx.input(|i| i.viewport().minimized.unwrap_or(false)) {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
            }
            ease_out_cubic_bezier(raw)
        };

        let screen = ctx.screen_rect();
        let menu_w = 248.0_f32;
        let pl_count = self.snapshot.playlists.len().min(5);
        let est_h = 152.0 + (pl_count.max(1) as f32) * 32.0;

        // Posicionar pegado a los 3 puntos (invierte hacia arriba si está cerca del borde inferior)
        let anchor = self.playlist_picker_anchor;
        let x =
            (anchor.x - menu_w + 6.0).clamp(screen.left() + 12.0, screen.right() - menu_w - 12.0);
        let flip_up = anchor.y + est_h + 16.0 > screen.bottom();
        let base_y = if flip_up {
            (anchor.y - est_h - 28.0).max(screen.top() + 12.0)
        } else {
            anchor.y + 6.0
        };
        let slide_y = if flip_up {
            (1.0 - anim_t) * 10.0
        } else {
            -(1.0 - anim_t) * 10.0
        };
        let menu_pos = Pos2::new(x, base_y + slide_y);

        // Backdrop invisible para cerrar al hacer clic afuera
        egui::Area::new(egui::Id::new("velva_dropdown_outside_catch"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                if ui.allocate_rect(screen, Sense::click()).clicked() {
                    self.playlist_picker_track = None;
                }
            });

        let dom = self.media.ambient.blended_color(self.power_saver);
        let is_liked = self.favorite_ids.contains(&track.id);

        let accent_col = VelvaTheme::vibrant_accent_color(dom);

        egui::Area::new(egui::Id::new("velva_exotic_track_dropdown"))
            .order(egui::Order::Tooltip)
            .fixed_pos(menu_pos)
            .show(ctx, |ui| {
                ui.set_opacity(0.25 + 0.75 * anim_t);
                let frame = egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(11, 13, 21, 246))
                    .stroke(Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(
                            accent_col.r(),
                            accent_col.g(),
                            accent_col.b(),
                            110,
                        ),
                    ))
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(egui::Margin::same(10));

                let resp = frame.show(ui, |ui| {
                    ui.set_width(menu_w - 20.0);
                    // Cabecera compacta de la pista (CERO paint_radial_glow circular fuera del menú)
                    ui.add(
                        egui::Label::new(
                            RichText::new(&track.title)
                                .font(VelvaTheme::bold_font_id(13.0))
                                .color(Color32::WHITE),
                        )
                        .truncate(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(track.primary_artist_name())
                                .size(11.0)
                                .color(VelvaTheme::TEXT_MUTED),
                        )
                        .truncate(),
                    );
                    ui.add_space(6.0);
                    ui.painter().line_segment(
                        [
                            Pos2::new(ui.cursor().min.x, ui.cursor().min.y),
                            Pos2::new(ui.cursor().min.x + menu_w - 20.0, ui.cursor().min.y),
                        ],
                        Stroke::new(1.0_f32, VelvaTheme::white_alpha(18)),
                    );
                    ui.add_space(6.0);

                    let draw_item = |ui: &mut Ui,
                                     icon: VelvaIcon,
                                     icon_col: Color32,
                                     label: &str|
                     -> bool {
                        let (r, item_resp) =
                            ui.allocate_exact_size(Vec2::new(menu_w - 20.0, 30.0), Sense::click());
                        let hov_t = ui.ctx().animate_bool_with_time(
                            ui.make_persistent_id(("velva_dd_item", label)),
                            item_resp.hovered(),
                            0.12,
                        );
                        if hov_t > 0.01 {
                            let bg = crate::media::lerp_color(
                                Color32::TRANSPARENT,
                                Color32::from_rgba_unmultiplied(
                                    accent_col.r(),
                                    accent_col.g(),
                                    accent_col.b(),
                                    44,
                                ),
                                hov_t,
                            );
                            ui.painter().rect_filled(r, CornerRadius::same(9), bg);
                            ui.painter().rect_stroke(
                                r,
                                CornerRadius::same(9),
                                Stroke::new(1.0_f32, VelvaTheme::white_alpha((hov_t * 28.0) as u8)),
                                egui::StrokeKind::Inside,
                            );
                        }
                        let shift_x = hov_t * 3.5;
                        paint_icon(
                            ui.painter(),
                            Pos2::new(r.left() + 14.0 + shift_x, r.center().y),
                            13.5,
                            icon,
                            icon_col,
                        );
                        ui.painter().text(
                            Pos2::new(r.left() + 30.0 + shift_x, r.center().y),
                            egui::Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(12.5),
                            if item_resp.hovered() {
                                Color32::WHITE
                            } else {
                                VelvaTheme::white_alpha(215)
                            },
                        );
                        item_resp.clicked()
                    };

                    if draw_item(
                        ui,
                        VelvaIcon::Heart(is_liked),
                        if is_liked {
                            VelvaTheme::HEART_ACTIVE
                        } else {
                            VelvaTheme::white_alpha(200)
                        },
                        if is_liked {
                            "Quitar de Favoritos"
                        } else {
                            "Guardar en Favoritos"
                        },
                    ) {
                        deferred.push(DeferredAction::ToggleLike(track.clone()));
                        self.playlist_picker_track = None;
                    }

                    if draw_item(
                        ui,
                        VelvaIcon::Radio,
                        VelvaTheme::white_alpha(210),
                        "Ir a radio de la canción",
                    ) {
                        deferred.push(DeferredAction::StartRadio(track.clone()));
                        self.playlist_picker_track = None;
                    }

                    if let Some(first_art) = track.artists.first() {
                        if draw_item(
                            ui,
                            VelvaIcon::ChevronRight,
                            VelvaTheme::white_alpha(190),
                            "Ver perfil del artista",
                        ) {
                            let bid = first_art.browse_id.clone().or_else(|| {
                                (!first_art.id.is_empty()).then(|| first_art.id.clone())
                            });
                            deferred.push(DeferredAction::OpenArtist(first_art.name.clone(), bid));
                            self.playlist_picker_track = None;
                        }
                    }

                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("  AÑADIR A PLAYLIST")
                            .size(10.0)
                            .strong()
                            .color(VelvaTheme::TEXT_MUTED),
                    );
                    ui.add_space(2.0);

                    for pl in self.snapshot.playlists.iter().take(5) {
                        if draw_item(ui, VelvaIcon::Plus, accent_col, &pl.name) {
                            deferred.push(DeferredAction::AddTrackToPlaylist(
                                pl.id.clone(),
                                track.clone(),
                            ));
                            self.playlist_picker_track = None;
                        }
                    }

                    // Mini-input rápido "+ Nueva playlist..." directo dentro del menú contextual
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let te = ui.add_sized(
                            [menu_w - 64.0, 26.0],
                            egui::TextEdit::singleline(&mut self.quick_menu_playlist_name)
                                .hint_text("+ Nueva playlist..."),
                        );
                        let enter_pressed =
                            te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let btn_clicked = ui
                            .add_sized(
                                [34.0, 26.0],
                                egui::Button::new(
                                    RichText::new("＋")
                                        .size(13.0)
                                        .strong()
                                        .color(Color32::BLACK),
                                )
                                .fill(accent_col)
                                .corner_radius(CornerRadius::same(8)),
                            )
                            .clicked();
                        if (enter_pressed || btn_clicked)
                            && !self.quick_menu_playlist_name.trim().is_empty()
                        {
                            self.new_playlist_name =
                                self.quick_menu_playlist_name.trim().to_string();
                            self.quick_menu_playlist_name.clear();
                            self.create_user_playlist();
                            if let Some(first_pl) = self.snapshot.playlists.first() {
                                deferred.push(DeferredAction::AddTrackToPlaylist(
                                    first_pl.id.clone(),
                                    track.clone(),
                                ));
                            }
                            self.playlist_picker_track = None;
                        }
                    });
                });

                let r = resp.response.rect;
                if !self.power_saver {
                    crate::theme::paint_feathered_rounded_rect(
                        ui.painter(),
                        r,
                        16.0,
                        12.0,
                        accent_col,
                        0.34 * anim_t,
                    );
                }
            });
    }

    fn render_theme_welcome_modal(&mut self, ctx: &egui::Context) {
        if self.config.theme_chosen {
            return;
        }
        egui::Area::new(egui::Id::new("velva_theme_welcome_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::ZERO)
            .show(ctx, |ui| {
                let screen = ctx.screen_rect();
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    Color32::from_rgba_unmultiplied(0, 0, 0, 155),
                );
                ui.allocate_rect(screen, Sense::click());
            });

        egui::Window::new("velva_theme_welcome_modal")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(540.0, 310.0))
            .frame(VelvaTheme::elevated_modal_frame())
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("Elige tu Tema Visual de Velva")
                            .font(VelvaTheme::bold_font_id(21.0))
                            .color(Color32::WHITE),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Puedes cambiarlo cuando quieras en Ajustes → Tinte de fondo")
                            .size(12.5)
                            .color(VelvaTheme::TEXT_SECONDARY),
                    );
                });
                ui.add_space(16.0);

                let card_w = 242.0_f32;
                let card_h = 156.0_f32;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    for (mode, title, desc) in [
                        (
                            AccentTintMode::Dynamic,
                            "Esmerilado Dinámico",
                            "Difumina los colores de la carátula en toda la pantalla con efecto vidrio.",
                        ),
                        (
                            AccentTintMode::StarryNight,
                            "Cielo Estrellado",
                            "Cielo nocturno con estrellas en movimiento e integración localizada en el reproductor.",
                        ),
                    ] {
                        let selected = self.config.accent_tint_mode == mode;
                        let (r, resp) =
                            ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::click());

                        // Mini preview visual del tema dentro de la tarjeta
                        if mode == AccentTintMode::StarryNight {
                            ui.painter().rect_filled(r, CornerRadius::same(16), Color32::from_rgb(5, 13, 28));
                            for s in 0..22 {
                                let sx = r.left() + 14.0 + ((s * 37) % (card_w as usize - 28)) as f32;
                                let sy = r.top() + 12.0 + ((s * 23) % 64) as f32;
                                ui.painter().circle_filled(Pos2::new(sx, sy), if s % 4 == 0 { 1.4 } else { 0.9 }, VelvaTheme::white_alpha(200));
                            }
                            let mini_dock = Rect::from_min_size(
                                Pos2::new(r.left() + 24.0, r.top() + 54.0),
                                Vec2::new(card_w - 48.0, 22.0),
                            );
                            let dom = self.media.ambient.blended_color(false);
                            ui.painter().rect_filled(
                                mini_dock,
                                CornerRadius::same(11),
                                Color32::from_rgba_unmultiplied(dom.r(), dom.g(), dom.b(), 145),
                            );
                        } else {
                            let dom = self.media.ambient.blended_color(false);
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(16),
                                Color32::from_rgba_unmultiplied(dom.r(), dom.g(), dom.b(), 135),
                            );
                            ui.painter().rect_filled(
                                r,
                                CornerRadius::same(16),
                                Color32::from_rgba_unmultiplied(10, 10, 16, 110),
                            );
                        }

                        let border = if selected {
                            Stroke::new(2.0_f32, Color32::WHITE)
                        } else if resp.hovered() {
                            Stroke::new(1.2_f32, VelvaTheme::white_alpha(130))
                        } else {
                            Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER_STRONG)
                        };
                        ui.painter().rect_stroke(r, CornerRadius::same(16), border, egui::StrokeKind::Inside);

                        let tp = ui.painter().with_clip_rect(r.shrink(12.0));
                        tp.text(
                            Pos2::new(r.left() + 14.0, r.bottom() - 48.0),
                            egui::Align2::LEFT_TOP,
                            title,
                            VelvaTheme::bold_font_id(15.0),
                            Color32::WHITE,
                        );
                        let mut desc_job = egui::text::LayoutJob::default();
                        desc_job.wrap.max_width = card_w - 28.0;
                        desc_job.append(
                            desc,
                            0.0,
                            egui::text::TextFormat {
                                font_id: FontId::proportional(11.5),
                                color: VelvaTheme::white_alpha(195),
                                ..Default::default()
                            },
                        );
                        let desc_galley = ui.fonts(|f| f.layout_job(desc_job));
                        tp.galley(
                            Pos2::new(r.left() + 14.0, r.bottom() - 28.0),
                            desc_galley,
                            Color32::WHITE,
                        );

                        if resp.clicked() {
                            self.config.accent_tint_mode = mode;
                        }
                        if resp.double_clicked() {
                            self.config.accent_tint_mode = mode;
                            self.config.theme_chosen = true;
                            self.config.save();
                        }
                    }
                });

                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    if ui
                        .add_sized(
                            [210.0, 38.0],
                            egui::Button::new(
                                RichText::new("Aplicar y Comenzar")
                                    .font(VelvaTheme::bold_font_id(14.0))
                                    .color(Color32::BLACK),
                            )
                            .fill(Color32::WHITE)
                            .corner_radius(CornerRadius::same(19)),
                        )
                        .clicked()
                    {
                        self.config.theme_chosen = true;
                        self.config.save();
                    }
                });
            });
    }
}

impl eframe::App for VelvaDesktopApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();
        if self.media.poll(ctx) {
            ctx.request_repaint();
        }

        // Sleep Timer: pausa suavemente la reproducción cuando llega a 0
        if let Some(until) = self.sleep_timer_until {
            if Instant::now() >= until {
                self.sleep_timer_until = None;
                self.sleep_timer_mins = 0;
                self.audio.pause();
                self.status = "Sleep Timer finalizado — Reproducción en pausa".to_string();
            }
        }

        // Drag & Drop directo de archivos o carpetas de música sobre la ventana de Velva
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            let mut total_added = 0usize;
            for p in dropped {
                total_added += self.scan_path_recursively(&p, 0);
            }
            if total_added > 0 {
                self.tab = NavTab::Library;
                self.library_section = LibrarySection::Local;
                self.status = format!("Importadas {total_added} pistas por Drag & Drop");
            }
        }

        // Búsqueda instantánea en tiempo real con debounce de 250 ms mientras el usuario escribe
        if let Some(t0) = self.search_debounce_at {
            if t0.elapsed() >= Duration::from_millis(250) {
                self.search_debounce_at = None;
                let q = self.search_query.trim().to_string();
                if q.len() >= 2 && !q.eq_ignore_ascii_case(&self.last_live_query) {
                    self.run_search(q);
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }

        // Escape global: cierra en orden playlist_picker -> sync_modal -> dock_popover -> queue -> fullscreen
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.playlist_picker_track.is_some() {
                self.playlist_picker_track = None;
            } else if self.sync_modal_open {
                self.sync_modal_open = false;
            } else if self.player_ui.dock_popover_open {
                self.player_ui.dock_popover_open = false;
            } else if self.player_ui.show_queue_drawer {
                self.player_ui.show_queue_drawer = false;
            } else if self.player_ui.fullscreen_open {
                self.player_ui.fullscreen_open = false;
            }
        }

        let cur_status = self.audio.status();
        let is_playing = cur_status == VelvaPlaybackStatus::Playing;
        let is_loading = cur_status == VelvaPlaybackStatus::Loading;
        let is_minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let has_focus = ctx.input(|i| i.focused);
        self.audio.set_spectrum_enabled(
            is_playing
                && !is_minimized
                && !self.power_saver
                && (self.player_ui.fullscreen_open
                    || matches!(self.tab, NavTab::Home | NavTab::Library)),
        );
        let current_track = self.audio.current_track();
        let pos_ms = if is_loading {
            0
        } else {
            self.audio.position_ms()
        };

        self.tick_listen_telemetry(is_playing);
        if is_playing {
            self.was_playing = true;
            if let Some(ref cur) = current_track {
                self.prefetch_next_track_if_needed(cur, pos_ms);
            }
        }

        // Handoff: consulta cada 10s o inmediatamente al recuperar el foco.
        if self.session.is_some() {
            let gained_focus = has_focus && !self.was_focused;
            if gained_focus || self.last_poll_playback.elapsed() >= Duration::from_secs(10) {
                self.poll_playback_state();
            }
            if !is_minimized {
                ctx.request_repaint_after(Duration::from_secs(10));
            }
        }
        self.was_focused = has_focus;

        let ambient_cover_url = current_track
            .as_ref()
            .and_then(|t| t.best_cover_url())
            .or_else(|| self.trending.first().and_then(|t| t.best_cover_url()))
            .map(|s| s.to_string());
        self.media
            .sync_ambient_target(&self.rt, ambient_cover_url.as_deref(), self.power_saver);

        if !is_minimized && !self.power_saver && self.media.ambient.progress(false) < 1.0 {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        let mut player_actions = Vec::new();
        let mut deferred = Vec::new();

        // Atajos de teclado globales
        if !ctx.wants_keyboard_input() {
            let (space, shift, left, right, up, down, key_m, key_l, focus_search) =
                ctx.input(|i| {
                    (
                        i.key_pressed(egui::Key::Space),
                        i.modifiers.shift,
                        i.key_pressed(egui::Key::ArrowLeft),
                        i.key_pressed(egui::Key::ArrowRight),
                        i.key_pressed(egui::Key::ArrowUp),
                        i.key_pressed(egui::Key::ArrowDown),
                        i.key_pressed(egui::Key::M),
                        i.key_pressed(egui::Key::L),
                        (i.modifiers.command && i.key_pressed(egui::Key::K))
                            || i.key_pressed(egui::Key::Slash),
                    )
                });

            if space {
                player_actions.push(PlayerAction::TogglePlayPause);
            }
            if left {
                if shift {
                    player_actions.push(PlayerAction::Prev);
                } else {
                    player_actions.push(PlayerAction::SeekMs(pos_ms.saturating_sub(5000)));
                }
            }
            if right {
                if shift {
                    player_actions.push(PlayerAction::Next);
                } else {
                    let dur = current_track
                        .as_ref()
                        .map(|t| t.duration_ms)
                        .unwrap_or(u64::MAX);
                    player_actions.push(PlayerAction::SeekMs((pos_ms + 5000).min(dur)));
                }
            }
            if up {
                player_actions.push(PlayerAction::SetVolume(
                    (self.audio.volume() + 0.05).clamp(0.0, 1.0),
                ));
            }
            if down {
                player_actions.push(PlayerAction::SetVolume(
                    (self.audio.volume() - 0.05).clamp(0.0, 1.0),
                ));
            }
            if key_m {
                let vol = self.audio.volume();
                if vol > 0.001 {
                    self.pre_mute_volume = Some(vol);
                    player_actions.push(PlayerAction::SetVolume(0.0));
                } else {
                    player_actions.push(PlayerAction::SetVolume(
                        self.pre_mute_volume.unwrap_or(0.85),
                    ));
                }
            }
            if key_l && current_track.is_some() {
                self.player_ui.fullscreen_open = !self.player_ui.fullscreen_open;
            }
            if focus_search {
                self.tab = NavTab::Search;
                self.drilldown = None;
                self.player_ui.fullscreen_open = false;
                self.focus_search_next_frame = true;
            }
        }

        // 1. Espectro acústico Zero-Lock + Paralaje Gravitacional con el puntero + Fondo Dinámico
        let dt = ctx.input(|i| i.stable_dt);
        self.spectrum = if self.power_saver {
            (0.0, 0.0, 0.0)
        } else {
            self.audio.spectrum_energy()
        };

        let full_screen = ctx.screen_rect();
        let raw_ptr = ctx
            .input(|i| i.pointer.hover_pos())
            .map(|p| {
                Vec2::new(
                    ((p.x - full_screen.center().x) / (full_screen.width().max(1.0) * 0.5))
                        .clamp(-1.0, 1.0),
                    ((p.y - full_screen.center().y) / (full_screen.height().max(1.0) * 0.5))
                        .clamp(-1.0, 1.0),
                )
            })
            .unwrap_or(Vec2::ZERO);
        let sky_mode = matches!(
            self.config.accent_tint_mode,
            AccentTintMode::StarryNight | AccentTintMode::AutoSky
        );
        let smooth_ptr = if sky_mode {
            self.parallax_x_spring.step(raw_ptr.x, dt, self.power_saver);
            self.parallax_y_spring.step(raw_ptr.y, dt, self.power_saver);
            if !self.power_saver
                && !is_minimized
                && ((raw_ptr.x - self.parallax_x_spring.value).abs() > 0.02
                    || (raw_ptr.y - self.parallax_y_spring.value).abs() > 0.02)
            {
                ctx.request_repaint_after(Duration::from_millis(33));
            }
            Vec2::new(self.parallax_x_spring.value, self.parallax_y_spring.value)
        } else {
            Vec2::ZERO
        };

        let bg_painter = ctx.layer_painter(egui::LayerId::background());
        let app_time = ctx.input(|i| i.time);
        VelvaTheme::paint_ambient_background(
            &bg_painter,
            full_screen,
            &self.media.ambient,
            !self.player_ui.fullscreen_open,
            self.power_saver,
            self.config.blur_intensity,
            self.config.accent_tint_mode,
            app_time,
            self.spectrum,
            smooth_ptr,
        );
        // 2. Barra superior sin bordes ni línea divisoria
        egui::TopBottomPanel::top("velva_titlebar")
            .resizable(false)
            .exact_height(38.0)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .stroke(Stroke::NONE)
                    .inner_margin(egui::Margin::symmetric(14, 0)),
            )
            .show(ctx, |ui| {
                let bar_rect = ui.max_rect().expand2(Vec2::new(14.0, 0.0));
                let controls_w = 144.0_f32;
                let drag_rect = Rect::from_min_max(
                    bar_rect.min,
                    Pos2::new(
                        (bar_rect.right() - controls_w).max(bar_rect.left()),
                        bar_rect.bottom(),
                    ),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    ui.make_persistent_id("velva_titlebar_drag"),
                    Sense::click_and_drag(),
                );
                if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag_resp.double_clicked() {
                    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }

                ui.horizontal_centered(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

                        let (cl_r, cl_resp) =
                            ui.allocate_exact_size(Vec2::new(42.0, 30.0), Sense::click());
                        if cl_resp.hovered() {
                            ui.painter().rect_filled(
                                cl_r,
                                CornerRadius::same(8),
                                Color32::from_rgba_unmultiplied(235, 64, 82, 210),
                            );
                        }
                        paint_icon(
                            ui.painter(),
                            cl_r.center(),
                            13.5,
                            VelvaIcon::Close,
                            VelvaTheme::TEXT_PRIMARY,
                        );
                        if cl_resp.clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }

                        let (mx_r, mx_resp) =
                            ui.allocate_exact_size(Vec2::new(42.0, 30.0), Sense::click());
                        if mx_resp.hovered() {
                            ui.painter().rect_filled(
                                mx_r,
                                CornerRadius::same(8),
                                VelvaTheme::FILL_HOVER,
                            );
                        }
                        paint_icon(
                            ui.painter(),
                            mx_r.center(),
                            13.5,
                            VelvaIcon::Maximize(is_max),
                            VelvaTheme::TEXT_PRIMARY,
                        );
                        if mx_resp.clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                        }

                        let (mn_r, mn_resp) =
                            ui.allocate_exact_size(Vec2::new(42.0, 30.0), Sense::click());
                        if mn_resp.hovered() {
                            ui.painter().rect_filled(
                                mn_r,
                                CornerRadius::same(8),
                                VelvaTheme::FILL_HOVER,
                            );
                        }
                        paint_icon(
                            ui.painter(),
                            mn_r.center(),
                            13.5,
                            VelvaIcon::Minimize,
                            VelvaTheme::TEXT_PRIMARY,
                        );
                        if mn_resp.clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                    });
                });
            });

        let fs_target = if self.player_ui.fullscreen_open {
            1.0
        } else {
            0.0
        };
        if self.fullscreen_spring.step(fs_target, dt, self.power_saver) && !is_minimized {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        let fs_t = self.fullscreen_spring.value.clamp(0.0, 1.0);
        if !is_minimized {
            if fs_t > 0.01 && fs_t < 0.99 {
                ctx.request_repaint_after(Duration::from_millis(16));
            } else if self.player_ui.fullscreen_open {
                let lyrics_active = self
                    .lyrics
                    .as_ref()
                    .is_some_and(|lyrics| !lyrics.synced_lines.is_empty());
                let scroll_moving = self.player_ui.lyrics_scroll_spring.velocity.abs() > 0.01
                    || (self.player_ui.target_lyrics_scroll_y
                        - self.player_ui.lyrics_scroll_spring.value)
                        .abs()
                        > 0.01;
                let active_line_moving = self.player_ui.last_auto_line >= 0
                    && (self.player_ui.smooth_active_line - self.player_ui.last_auto_line as f32)
                        .abs()
                        > 0.004;
                if scroll_moving || active_line_moving {
                    ctx.request_repaint_after(Duration::from_millis(16));
                } else if self.player_ui.show_queue_drawer || !is_playing || !lyrics_active {
                    ctx.request_repaint_after(Duration::from_millis(1000));
                } else {
                    ctx.request_repaint_after(Duration::from_millis(33));
                }
            } else if is_playing {
                ctx.request_repaint_after(Duration::from_millis(1000));
            }
        }

        // 3. Sidebar y Contenido Principal con Morphing Espacial 120Hz (se mantienen vivos durante la transición fs_t < 0.99)
        if fs_t < 0.99 {
            let main_opacity = (1.0 - fs_t).clamp(0.0, 1.0);
            let scale_shrink = 1.0 - 0.04 * fs_t;

            egui::SidePanel::left("velva_sidebar")
                .resizable(false)
                .exact_width(232.0 * (1.0 - 0.12 * fs_t))
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::NONE)
                        .inner_margin(egui::Margin::symmetric(16, 12)),
                )
                .show(ctx, |ui| {
                    ui.set_opacity(main_opacity);
                    ui.horizontal(|ui| {
                        if let Some(logo) = &self.logo_tex {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                            VelvaTheme::paint_rounded_texture(ui, r, 7, logo);
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Velva")
                                .size(24.0)
                                .strong()
                                .color(VelvaTheme::TEXT_PRIMARY),
                        );
                        let sidebar_accent = VelvaTheme::vibrant_accent_color(
                            self.media.ambient.blended_color(self.power_saver),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let (gear_r, gear_resp) =
                                ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                            let active = self.tab == NavTab::Settings && self.drilldown.is_none();
                            if active && !self.power_saver {
                                crate::theme::paint_feathered_rounded_rect(
                                    ui.painter(),
                                    gear_r,
                                    17.0,
                                    8.0 + self.spectrum.0 * 5.0,
                                    sidebar_accent,
                                    0.35 + self.spectrum.0 * 0.35,
                                );
                            }
                            ui.painter().circle_filled(
                                gear_r.center(),
                                17.0,
                                if active {
                                    Color32::from_rgba_unmultiplied(
                                        sidebar_accent.r(),
                                        sidebar_accent.g(),
                                        sidebar_accent.b(),
                                        40,
                                    )
                                } else if gear_resp.hovered() {
                                    VelvaTheme::FILL_HOVER
                                } else {
                                    VelvaTheme::FILL_DEFAULT
                                },
                            );
                            ui.painter().circle_stroke(
                                gear_r.center(),
                                17.0,
                                Stroke::new(
                                    1.0_f32,
                                    if active {
                                        Color32::from_rgba_unmultiplied(
                                            sidebar_accent.r(),
                                            sidebar_accent.g(),
                                            sidebar_accent.b(),
                                            115,
                                        )
                                    } else {
                                        VelvaTheme::GLASS_BORDER
                                    },
                                ),
                            );
                            paint_icon(
                                ui.painter(),
                                gear_r.center(),
                                15.5,
                                VelvaIcon::Settings,
                                if active {
                                    sidebar_accent
                                } else {
                                    VelvaTheme::TEXT_PRIMARY
                                },
                            );
                            if gear_resp.clicked() && fs_t < 0.1 {
                                self.tab = NavTab::Settings;
                                self.drilldown = None;
                            }
                        });
                    });

                    ui.add_space(24.0);

                    let sidebar_accent = VelvaTheme::vibrant_accent_color(
                        self.media.ambient.blended_color(self.power_saver),
                    );

                    let target_nav_idx = match (self.drilldown.is_none(), self.tab) {
                        (true, NavTab::Home) => Some(0.0_f32),
                        (true, NavTab::Search) => Some(1.0_f32),
                        (true, NavTab::Library) => Some(2.0_f32),
                        _ => None,
                    };
                    let nav_top_pos = ui.cursor().min;
                    let row_h = 48.0_f32;
                    let row_gap = 6.0_f32;
                    let row_w = ui.available_width();

                    if let Some(target_idx) = target_nav_idx {
                        if self
                            .sidebar_pill_spring
                            .step(target_idx, dt, self.power_saver)
                            && !is_minimized
                        {
                            ctx.request_repaint_after(Duration::from_millis(16));
                        }
                        let pill_y =
                            nav_top_pos.y + self.sidebar_pill_spring.value * (row_h + row_gap);
                        let pill_rect = Rect::from_min_size(
                            Pos2::new(nav_top_pos.x, pill_y),
                            Vec2::new(row_w, row_h),
                        );
                        if !self.power_saver {
                            crate::theme::paint_feathered_rounded_rect(
                                ui.painter(),
                                pill_rect,
                                12.0,
                                14.0 + self.spectrum.0 * 6.0,
                                sidebar_accent,
                                0.32 + self.spectrum.0 * 0.35,
                            );
                        }
                        let tl = Color32::from_rgba_unmultiplied(
                            sidebar_accent.r(),
                            sidebar_accent.g(),
                            sidebar_accent.b(),
                            20,
                        );
                        let tr = Color32::from_rgba_unmultiplied(16, 20, 30, 20);
                        crate::theme::paint_rounded_gradient_rect(
                            ui.painter(),
                            pill_rect,
                            12.0,
                            tl,
                            tr,
                            tr,
                            tl,
                        );
                        ui.painter().rect_stroke(
                            pill_rect,
                            CornerRadius::same(12),
                            Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(
                                    sidebar_accent.r(),
                                    sidebar_accent.g(),
                                    sidebar_accent.b(),
                                    65,
                                ),
                            ),
                            egui::StrokeKind::Inside,
                        );
                    }

                    for (tab, icon, label, badge) in [
                        (NavTab::Home, VelvaIcon::Home, "Inicio", None),
                        (NavTab::Search, VelvaIcon::Search, "Buscar", None),
                        (
                            NavTab::Library,
                            VelvaIcon::Library,
                            "Biblioteca",
                            (!self.snapshot.favorites.is_empty())
                                .then_some(self.snapshot.favorites.len()),
                        ),
                    ] {
                        let selected = self.tab == tab && self.drilldown.is_none();
                        let (row_r, resp) =
                            ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
                        if !selected && resp.hovered() {
                            ui.painter().rect_filled(
                                row_r,
                                CornerRadius::same(12),
                                VelvaTheme::FILL_SUBTLE,
                            );
                        }
                        paint_icon(
                            ui.painter(),
                            Pos2::new(row_r.left() + 18.0, row_r.center().y),
                            19.5,
                            icon,
                            if selected {
                                VelvaTheme::TEXT_PRIMARY
                            } else {
                                Color32::from_rgba_unmultiplied(255, 255, 255, 153)
                            },
                        );
                        ui.painter().text(
                            Pos2::new(row_r.left() + 38.0, row_r.center().y),
                            egui::Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(16.0),
                            if selected {
                                VelvaTheme::TEXT_PRIMARY
                            } else {
                                Color32::from_rgba_unmultiplied(255, 255, 255, 164)
                            },
                        );
                        if let Some(count) = badge {
                            ui.painter().text(
                                Pos2::new(row_r.right() - 14.0, row_r.center().y),
                                egui::Align2::RIGHT_CENTER,
                                format!("{count}"),
                                FontId::proportional(12.0),
                                if selected {
                                    VelvaTheme::TEXT_PRIMARY
                                } else {
                                    VelvaTheme::TEXT_MUTED
                                },
                            );
                        }
                        if resp.clicked() && fs_t < 0.1 {
                            self.tab = tab;
                            self.drilldown = None;
                        }
                        ui.add_space(row_gap);
                    }

                    ui.add_space(10.0);
                    let (sync_r, sync_resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
                    let cloud_active = self.sync_modal_open || sync_resp.hovered();
                    if cloud_active && !self.power_saver {
                        crate::theme::paint_feathered_rounded_rect(
                            ui.painter(),
                            sync_r,
                            12.0,
                            5.0,
                            sidebar_accent,
                            0.25,
                        );
                    }
                    ui.painter().rect_filled(
                        sync_r,
                        CornerRadius::same(12),
                        if cloud_active {
                            Color32::from_rgba_unmultiplied(
                                sidebar_accent.r(),
                                sidebar_accent.g(),
                                sidebar_accent.b(),
                                28,
                            )
                        } else {
                            VelvaTheme::FILL_SUBTLE
                        },
                    );
                    ui.painter().rect_stroke(
                        sync_r,
                        CornerRadius::same(12),
                        Stroke::new(
                            1.0_f32,
                            if cloud_active {
                                Color32::from_rgba_unmultiplied(
                                    sidebar_accent.r(),
                                    sidebar_accent.g(),
                                    sidebar_accent.b(),
                                    96,
                                )
                            } else {
                                VelvaTheme::GLASS_BORDER
                            },
                        ),
                        egui::StrokeKind::Inside,
                    );
                    let dot_color = if self.session.is_some() {
                        Color32::from_rgb(52, 211, 153)
                    } else {
                        VelvaTheme::TEXT_MUTED
                    };
                    ui.painter().circle_filled(
                        Pos2::new(sync_r.left() + 18.0, sync_r.center().y),
                        3.5,
                        dot_color,
                    );
                    ui.painter().text(
                        Pos2::new(sync_r.left() + 32.0, sync_r.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Velva Cloud",
                        FontId::proportional(13.5),
                        VelvaTheme::TEXT_PRIMARY,
                    );
                    if sync_resp.clicked() && fs_t < 0.1 {
                        self.sync_modal_open = true;
                    }

                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        ui.label(
                            RichText::new("VELVA")
                                .size(11.5)
                                .color(VelvaTheme::TEXT_MUTED),
                        );
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&self.status)
                                    .size(11.0)
                                    .color(VelvaTheme::TEXT_MUTED),
                            )
                            .truncate(),
                        );
                    });
                });

            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT))
                .show(ctx, |ui| {
                    let raw_main_rect = ui.max_rect();
                    let main_rect = Rect::from_center_size(
                        raw_main_rect.center(),
                        raw_main_rect.size() * scale_shrink,
                    );

                    let view_key: u8 = match (&self.drilldown, self.tab) {
                        (Some(DrilldownPage::Artist(_)), _) => 10,
                        (Some(DrilldownPage::Playlist(_)), _) => 11,
                        (None, NavTab::Home) => 0,
                        (None, NavTab::Search) => 1,
                        (None, NavTab::Library) => 2,
                        (None, NavTab::Settings) => 3,
                    };
                    if view_key != self.last_view_key {
                        self.prev_view_key = self.last_view_key;
                        self.last_view_key = view_key;
                        if !self.power_saver {
                            self.view_fade_started = Some(Instant::now());
                        }
                    }

                    let (slide_x, view_opacity) = if let Some(started) = self.view_fade_started {
                        let raw_t = (started.elapsed().as_secs_f32() / 0.26).clamp(0.0, 1.0);
                        if raw_t < 1.0 {
                            if !is_minimized {
                                ctx.request_repaint_after(Duration::from_millis(16));
                            }
                            let eased = ease_out_cubic_bezier(raw_t);
                            let dir = if self.last_view_key >= self.prev_view_key {
                                1.0_f32
                            } else {
                                -1.0_f32
                            };
                            ((1.0 - eased) * 22.0 * dir, 0.30 + 0.70 * eased)
                        } else {
                            self.view_fade_started = None;
                            (0.0, 1.0)
                        }
                    } else {
                        (0.0, 1.0)
                    };

                    let content_area = Rect::from_min_max(
                        main_rect.min + Vec2::new(20.0 + slide_x, 4.0),
                        Pos2::new(main_rect.right() - 24.0 + slide_x, main_rect.bottom() - 4.0),
                    );

                    ui.scope_builder(egui::UiBuilder::new().max_rect(content_area), |ui| {
                        ui.set_opacity(view_opacity * main_opacity);
                        egui::ScrollArea::vertical()
                            .id_salt("velva_main_scroll")
                            .show(ui, |ui| {
                                ui.add_space(6.0);
                                if let Some(page) = self.drilldown.clone() {
                                    self.render_drilldown(
                                        ui,
                                        page,
                                        current_track.as_ref(),
                                        cur_status,
                                        &mut deferred,
                                    );
                                } else {
                                    match self.tab {
                                        NavTab::Home => self.render_home(
                                            ui,
                                            current_track.as_ref(),
                                            cur_status,
                                            &mut deferred,
                                        ),
                                        NavTab::Search => self.render_search(
                                            ui,
                                            current_track.as_ref(),
                                            cur_status,
                                            &mut deferred,
                                        ),
                                        NavTab::Library => self.render_library(
                                            ui,
                                            current_track.as_ref(),
                                            cur_status,
                                            &mut deferred,
                                        ),
                                        NavTab::Settings => self.render_settings(ui),
                                    }
                                }
                                ui.add_space(94.0);
                            });
                    });

                    let mini_cover = current_track
                        .as_ref()
                        .and_then(|t| t.best_cover_url())
                        .and_then(|u| self.media.get_thumb(&self.rt, u));
                    let mini_blur = self.media.ambient.curr_blur.clone();
                    let dom_col = self.media.ambient.blended_color(self.power_saver);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(raw_main_rect), |ui| {
                        ui.set_opacity(main_opacity);
                        render_mini_player_dock(
                            ui,
                            raw_main_rect,
                            &mut self.player_ui,
                            current_track.as_ref(),
                            cur_status,
                            pos_ms,
                            self.audio.volume(),
                            self.audio.speed(),
                            self.power_saver,
                            mini_cover.as_ref(),
                            mini_blur.as_ref(),
                            dom_col,
                            self.config.accent_tint_mode,
                            self.spectrum,
                            fs_t,
                            self.remote_playback.as_ref(),
                            (!self.lan_peer_input.trim().is_empty())
                                .then_some(self.lan_peer_input.as_str()),
                            &mut player_actions,
                        );
                    });
                });
        }

        // 4. Reproductor Fullscreen superpuesto durante/después del Morphing (fs_t > 0.01)
        if fs_t > 0.01 {
            let fs_area_rect = Rect::from_min_max(
                Pos2::new(full_screen.left(), full_screen.top() + 38.0),
                full_screen.max,
            );
            egui::Area::new(egui::Id::new("velva_fullscreen_morph_layer"))
                .order(egui::Order::Middle)
                .fixed_pos(fs_area_rect.min)
                .show(ctx, |ui| {
                    let slide_y = (1.0 - fs_t) * 38.0;
                    let target_rect = fs_area_rect.translate(Vec2::new(0.0, slide_y));
                    ui.set_min_size(fs_area_rect.size());
                    ui.scope_builder(egui::UiBuilder::new().max_rect(target_rect), |ui| {
                        ui.set_opacity(fs_t.clamp(0.0, 1.0));
                        let is_liked = current_track
                            .as_ref()
                            .map(|t| self.favorite_ids.contains(&t.id))
                            .unwrap_or(false);
                        render_fullscreen_player(
                            ui,
                            &self.rt,
                            &mut self.media,
                            &mut self.player_ui,
                            current_track.as_ref(),
                            cur_status,
                            pos_ms,
                            self.audio.volume(),
                            self.audio.speed(),
                            self.is_shuffle,
                            self.repeat_mode,
                            is_liked,
                            self.power_saver,
                            self.config.blur_intensity,
                            self.config.accent_tint_mode,
                            self.lyrics.as_ref(),
                            &self.queue,
                            self.queue_index,
                            &self.snapshot.track_mixes,
                            self.spectrum,
                            fs_t,
                            self.remote_playback.as_ref(),
                            (!self.lan_peer_input.trim().is_empty())
                                .then_some(self.lan_peer_input.as_str()),
                            &mut player_actions,
                        );
                    });
                });
        }

        // 5. Carátula en vuelo físico continuo durante el Morphing (0.02 <= fs_t < 0.98)
        if fs_t >= 0.02 && fs_t < 0.98 {
            if let (Some(r_mini), Some(r_fs)) = (
                self.player_ui.last_mini_cover_rect,
                self.player_ui.last_fs_cover_rect,
            ) {
                let morph_rect = Rect::from_min_max(
                    Pos2::new(
                        r_mini.min.x + (r_fs.min.x - r_mini.min.x) * fs_t,
                        r_mini.min.y + (r_fs.min.y - r_mini.min.y) * fs_t,
                    ),
                    Pos2::new(
                        r_mini.max.x + (r_fs.max.x - r_mini.max.x) * fs_t,
                        r_mini.max.y + (r_fs.max.y - r_mini.max.y) * fs_t,
                    ),
                );
                let morph_radius = 19.0 + (16.0 - 19.0) * fs_t;
                let full_cover = current_track
                    .as_ref()
                    .and_then(|t| t.best_cover_url())
                    .and_then(|u| {
                        self.media
                            .get_full(&self.rt, u)
                            .map(|c| (c.texture.clone(), c.kawarp_blur.clone()))
                    });
                let cover_tex = full_cover
                    .as_ref()
                    .map(|(texture, _)| texture.clone())
                    .or_else(|| {
                        current_track
                            .as_ref()
                            .and_then(|t| t.best_cover_url())
                            .and_then(|u| self.media.get_thumb(&self.rt, u))
                    });
                let cover_blur_tex = full_cover.as_ref().map(|(_, blur)| blur);

                egui::Area::new(egui::Id::new("velva_morph_flying_cover"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(Pos2::ZERO)
                    .interactable(false)
                    .show(ctx, |ui| {
                        if let Some(blur) = cover_blur_tex {
                            crate::player_ui::paint_cover_halo(ui, morph_rect, blur);
                        }
                        VelvaTheme::paint_cover_art(
                            ui,
                            morph_rect,
                            morph_radius,
                            cover_tex.as_ref(),
                            !self.power_saver,
                            None,
                        );
                    });
            }
        }
        self.render_theme_welcome_modal(ctx);
        self.render_sync_modal(ctx);
        self.render_track_mix_modal(ctx);
        self.render_playlist_picker_modal(ctx, &mut deferred);
        self.render_remote_handoff_banner(ctx);
        self.apply_deferred(deferred);
        self.apply_player_actions(player_actions);
        if !ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
            handle_borderless_resize_grips(ctx);
        }
    }
}

fn handle_borderless_resize_grips(ctx: &egui::Context) {
    let (hover_pos, primary_pressed) =
        ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_pressed()));
    let Some(pos) = hover_pos else {
        return;
    };
    let screen = ctx.screen_rect();
    if !screen.contains(pos) {
        return;
    }

    let edge = 5.0_f32;
    let corner = 10.0_f32;
    let near_left_edge = pos.x <= screen.left() + edge;
    let near_right_edge = pos.x >= screen.right() - edge;
    let near_top_edge = pos.y <= screen.top() + edge;
    let near_bottom_edge = pos.y >= screen.bottom() - edge;

    let near_left_corner = pos.x <= screen.left() + corner;
    let near_right_corner = pos.x >= screen.right() - corner;
    let near_top_corner = pos.y <= screen.top() + corner;
    let near_bottom_corner = pos.y >= screen.bottom() - corner;

    let grip = if near_left_corner && near_top_corner {
        Some((
            egui::ResizeDirection::NorthWest,
            egui::CursorIcon::ResizeNorthWest,
        ))
    } else if near_right_corner && near_top_corner {
        Some((
            egui::ResizeDirection::NorthEast,
            egui::CursorIcon::ResizeNorthEast,
        ))
    } else if near_left_corner && near_bottom_corner {
        Some((
            egui::ResizeDirection::SouthWest,
            egui::CursorIcon::ResizeSouthWest,
        ))
    } else if near_right_corner && near_bottom_corner {
        Some((
            egui::ResizeDirection::SouthEast,
            egui::CursorIcon::ResizeSouthEast,
        ))
    } else if near_left_edge {
        Some((
            egui::ResizeDirection::West,
            egui::CursorIcon::ResizeHorizontal,
        ))
    } else if near_right_edge {
        Some((
            egui::ResizeDirection::East,
            egui::CursorIcon::ResizeHorizontal,
        ))
    } else if near_top_edge {
        Some((
            egui::ResizeDirection::North,
            egui::CursorIcon::ResizeVertical,
        ))
    } else if near_bottom_edge {
        Some((
            egui::ResizeDirection::South,
            egui::CursorIcon::ResizeVertical,
        ))
    } else {
        None
    };

    if let Some((dir, cursor)) = grip {
        ctx.set_cursor_icon(cursor);
        if primary_pressed {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

fn normalize_lan_peer_addr(raw: &str, default_port: u16) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches("http://").trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('[') {
        if trimmed.contains("]:") {
            Some(trimmed.to_string())
        } else {
            Some(format!("{trimmed}:{default_port}"))
        }
    } else if let Some((_, port_part)) = trimmed.rsplit_once(':') {
        if trimmed.matches(':').count() == 1 && !port_part.is_empty() {
            Some(trimmed.to_string())
        } else {
            Some(format!("[{trimmed}]:{default_port}"))
        }
    } else {
        Some(format!("{trimmed}:{default_port}"))
    }
}

fn whoami_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "Desktop".to_string())
}

fn dirs_music_fallback() -> String {
    std::env::var("HOME")
        .map(|h| format!("{h}/Música"))
        .unwrap_or_else(|_| "/tmp".to_string())
}

fn local_track_from_path(path: &Path) -> Option<VelvaTrack> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    if !matches!(ext.as_str(), "mp3" | "m4a" | "flac" | "wav" | "aac") {
        return None;
    }
    let stem = path.file_stem()?.to_str()?.to_string();
    let full = path.to_string_lossy().to_string();
    Some(VelvaTrack {
        id: format!("local_{full}"),
        title: stem,
        artists: vec![VelvaTrackArtist {
            id: "local".to_string(),
            name: "Archivo Local".to_string(),
            browse_id: None,
        }],
        stream_url: Some(full),
        ..Default::default()
    })
}

fn random_shuffle_next_index(current_idx: usize, len: usize, track_id: &str) -> usize {
    if len <= 1 {
        return 0;
    }
    static SHUFFLE_NONCE: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x517c_c1b7_2722_0a95);
    let nonce = SHUFFLE_NONCE.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ nanos ^ nonce;
    for &b in track_id.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash ^= current_idx as u64;
    hash ^= hash >> 30;
    hash = hash.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    hash ^= hash >> 27;
    hash = hash.wrapping_mul(0x94d0_49bb_1331_11eb);
    hash ^= hash >> 31;
    let step = 1 + ((hash as usize) % (len - 1));
    (current_idx + step) % len
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1160.0, 760.0])
        .with_min_inner_size([860.0, 560.0])
        .with_decorations(false);
    if let Some(icon) = load_velva_window_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(
        "Velva",
        options,
        Box::new(|cc| Ok(Box::new(VelvaDesktopApp::new(cc)))),
    )
}
