use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Pos2, Rect, RichText, Sense, Stroke,
    TextureHandle, Ui, Vec2,
};
use velva_core::models::VelvaTrackMix;
use velva_core::{
    VelvaLyricsEngine, VelvaParsedLyrics, VelvaPlaybackState, VelvaPlaybackStatus, VelvaRepeatMode,
    VelvaTrack, SUPPORTED_PLAYBACK_SPEEDS,
};

use crate::config::AccentTintMode;
use crate::icons::{paint_icon, VelvaIcon};
use crate::media::VelvaMediaCache;
use crate::theme::{Spring1D, VelvaTheme};

#[derive(Debug, Clone)]
pub enum PlayerAction {
    TogglePlayPause,
    Next,
    Prev,
    SeekMs(u64),
    SetVolume(f32),
    SetSpeed(f32),
    ToggleShuffle,
    CycleRepeat,
    ToggleLike(VelvaTrack),
    StartRadio(VelvaTrack),
    OpenFullscreen,
    CloseFullscreen,
    OpenArtist(String, Option<String>),
    PlayQueueIndex(usize),
    RemoveQueueIndex(usize),
    SaveCoverPreset(CoverSizePreset),
    CycleSkyMode,
    TransferPlaybackToDevice {
        target_device_id: String,
        target_device_name: String,
        target_peer: Option<String>,
    },
    EditTrackMix(VelvaTrack, VelvaTrack),
}

pub fn paint_cover_halo(ui: &Ui, cover_rect: Rect, blur_tex: &TextureHandle) {
    let halo_rect = cover_rect.expand(18.0);
    egui::Image::from_texture((blur_tex.id(), halo_rect.size()))
        .uv(crate::theme::cover_uv_rect(
            blur_tex.size_vec2(),
            halo_rect.size(),
        ))
        .corner_radius(CornerRadius::same(24))
        .tint(Color32::from_white_alpha(68))
        .paint_at(ui, halo_rect);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverSizePreset {
    Small,
    Medium,
    Large,
}

impl CoverSizePreset {
    pub fn px(self) -> f32 {
        match self {
            Self::Small => 230.0,
            Self::Medium => 300.0,
            Self::Large => 360.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "S",
            Self::Medium => "M",
            Self::Large => "L",
        }
    }
}

pub struct PlayerUiState {
    pub fullscreen_open: bool,
    pub show_queue_drawer: bool,
    pub dock_popover_open: bool,
    pub devices_popover_open: bool,
    pub manual_scroll_until: Option<Instant>,
    pub last_auto_line: isize,
    pub lyrics_scroll_spring: Spring1D,
    pub target_lyrics_scroll_y: f32,
    pub cover_scale_spring: Spring1D,
    pub dock_press_spring: Spring1D,
    pub heart_bounce_until: Option<Instant>,
    pub lyrics_offset_ms: i64,
    pub cover_size_preset: CoverSizePreset,
    pub last_lyrics_viewport: Vec2,
    pub smooth_active_line: f32,
    pub manual_scroll_blend: f32,
    pub last_mini_cover_rect: Option<Rect>,
    pub last_fs_cover_rect: Option<Rect>,
    pub cached_line_heights: Vec<f32>,
    pub cached_heights_width: f32,
    cached_title_galley: Option<(String, u32, u32, Arc<egui::Galley>)>,
}

impl Default for PlayerUiState {
    fn default() -> Self {
        Self {
            fullscreen_open: false,
            show_queue_drawer: false,
            dock_popover_open: false,
            devices_popover_open: false,
            manual_scroll_until: None,
            last_auto_line: -1,
            lyrics_scroll_spring: Spring1D::new(0.0, 175.0, 26.0),
            target_lyrics_scroll_y: 0.0,
            cover_scale_spring: Spring1D::harmony_smooth(1.0),
            dock_press_spring: Spring1D::harmony_snappy(1.0),
            heart_bounce_until: None,
            lyrics_offset_ms: 0,
            cover_size_preset: CoverSizePreset::Medium,
            last_lyrics_viewport: Vec2::ZERO,
            smooth_active_line: -1.0,
            manual_scroll_blend: 0.0,
            last_mini_cover_rect: None,
            last_fs_cover_rect: None,
            cached_line_heights: Vec::new(),
            cached_heights_width: 0.0,
            cached_title_galley: None,
        }
    }
}

impl PlayerUiState {
    pub fn reset_for_new_track(&mut self) {
        self.last_auto_line = -1;
        self.lyrics_scroll_spring.snap(0.0);
        self.target_lyrics_scroll_y = 0.0;
        self.manual_scroll_until = None;
        self.last_lyrics_viewport = Vec2::ZERO;
        self.cached_line_heights.clear();
        self.cached_heights_width = 0.0;
        self.cached_title_galley = None;
        self.smooth_active_line = -1.0;
        self.manual_scroll_blend = 0.0;
    }
}

pub fn format_duration(ms: u64) -> String {
    let total_sec = ms / 1000;
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("{mins}:{secs:02}")
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

/// Barra de progreso / volumen limpia idéntica al Slider de FullscreenPlayerPage.ets
fn paint_velva_bar(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    fraction: f32,
    power_saver: bool,
) -> Option<f32> {
    let frac = fraction.clamp(0.0, 1.0);
    let (hit_rect, resp) =
        ui.allocate_exact_size(Vec2::new(width.max(40.0), 22.0), Sense::click_and_drag());
    let active_or_hover = resp.hovered() || resp.dragged();
    let hover_t = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(id_salt),
        active_or_hover,
        if power_saver { 0.0 } else { 0.14 },
    );

    let bar_h = 4.0 + 2.5 * hover_t;
    let track_rect = Rect::from_center_size(hit_rect.center(), Vec2::new(hit_rect.width(), bar_h));
    let radius = CornerRadius::same((bar_h * 0.5).round() as u8);

    ui.painter().rect_filled(
        track_rect,
        radius,
        Color32::from_rgba_unmultiplied(255, 255, 255, 41), // 0.16
    );

    let fill_w = (track_rect.width() * frac).max(if frac > 0.001 { bar_h } else { 0.0 });
    if fill_w > 0.0 {
        let fill_rect = Rect::from_min_size(track_rect.min, Vec2::new(fill_w, bar_h));
        ui.painter()
            .rect_filled(fill_rect, radius, VelvaTheme::ACCENT_PRIMARY);
    }

    // Punto blanco suave siempre visible cuando se arrastra o pasa el mouse
    let knob_r = 4.5 + 2.5 * hover_t;
    let knob_x = (track_rect.left() + track_rect.width() * frac)
        .clamp(track_rect.left() + knob_r, track_rect.right() - knob_r);
    ui.painter().circle_filled(
        Pos2::new(knob_x, track_rect.center().y),
        knob_r,
        VelvaTheme::ACCENT_PRIMARY,
    );

    if (resp.clicked() || resp.dragged()) && hit_rect.width() > 1.0 {
        if let Some(pos) = resp.interact_pointer_pos() {
            let new_frac = ((pos.x - track_rect.left()) / track_rect.width()).clamp(0.0, 1.0);
            return Some(new_frac);
        }
    }
    None
}

pub fn render_devices_popover(
    ui: &mut Ui,
    anchor_rect: Rect,
    area_rect: Rect,
    status: VelvaPlaybackStatus,
    remote_state: Option<&VelvaPlaybackState>,
    lan_peer: Option<&str>,
    actions: &mut Vec<PlayerAction>,
) -> bool {
    let pop_w = 280.0_f32;
    let pop_h = 168.0_f32;
    let pop_x = (anchor_rect.center().x - pop_w * 0.5)
        .clamp(area_rect.left() + 12.0, area_rect.right() - pop_w - 12.0);
    let pop_rect = Rect::from_min_size(
        Pos2::new(pop_x, anchor_rect.top() - pop_h - 10.0),
        Vec2::new(pop_w, pop_h),
    );
    let mut transferred = false;

    egui::Area::new(egui::Id::new("velva_devices_popover"))
        .order(egui::Order::Foreground)
        .fixed_pos(pop_rect.min)
        .show(ui.ctx(), |ui| {
            ui.set_opacity(1.0);
            VelvaTheme::elevated_modal_frame()
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(pop_w - 28.0);
                    ui.horizontal(|ui| {
                        let (dev_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                        paint_icon(
                            ui.painter(),
                            dev_r.center(),
                            14.0,
                            VelvaIcon::Devices,
                            VelvaTheme::ACCENT_PRIMARY,
                        );
                        ui.label(
                            RichText::new("Dispositivos Conectados")
                                .size(13.5)
                                .strong()
                                .color(VelvaTheme::TEXT_PRIMARY),
                        );
                    });
                    ui.add_space(8.0);

                    // 1. Este equipo
                    let is_pc_playing = status == VelvaPlaybackStatus::Playing;
                    egui::Frame::new()
                        .fill(VelvaTheme::FILL_DEFAULT)
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let dot_col = if is_pc_playing {
                                    Color32::from_rgb(52, 211, 153)
                                } else {
                                    VelvaTheme::TEXT_MUTED
                                };
                                ui.painter().circle_filled(
                                    Pos2::new(ui.cursor().min.x + 6.0, ui.cursor().min.y + 16.0),
                                    4.0,
                                    dot_col,
                                );
                                ui.add_space(14.0);
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new("Este equipo (Velva Desktop)")
                                            .size(13.0)
                                            .strong()
                                            .color(VelvaTheme::TEXT_PRIMARY),
                                    );
                                    let sub = if is_pc_playing {
                                        "En reproducción"
                                    } else {
                                        "Activo"
                                    };
                                    ui.label(
                                        RichText::new(sub).size(11.5).color(VelvaTheme::TEXT_MUTED),
                                    );
                                });
                            });
                        });

                    ui.add_space(6.0);

                    // 2. Móvil HarmonyOS
                    let connected = remote_state.is_some()
                        || lan_peer.filter(|peer| !peer.trim().is_empty()).is_some();
                    let dev_name = remote_state
                        .map(|remote| remote.device_name.as_str())
                        .filter(|name| !name.is_empty())
                        .unwrap_or("Velva HarmonyOS");
                    let is_remote_playing = remote_state
                        .map(|remote| remote.is_playing)
                        .unwrap_or(false);
                    let subtitle = if is_remote_playing {
                        "En reproducción"
                    } else if connected {
                        "Conectado · Toca para transferir aquí"
                    } else {
                        "Sin conexión — abre Velva en el móvil para transferir"
                    };
                    let (card_rect, response) =
                        ui.allocate_exact_size(Vec2::new(pop_w - 28.0, 54.0), Sense::click());
                    let card_fill = if connected {
                        VelvaTheme::FILL_DEFAULT
                    } else {
                        VelvaTheme::FILL_SUBTLE
                    };
                    ui.painter().rect(
                        card_rect,
                        CornerRadius::same(12),
                        card_fill,
                        Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().circle_filled(
                        Pos2::new(card_rect.left() + 15.0, card_rect.center().y),
                        4.0,
                        if connected {
                            Color32::from_rgb(0x34, 0xD3, 0x99)
                        } else {
                            VelvaTheme::TEXT_MUTED
                        },
                    );
                    ui.painter().text(
                        Pos2::new(card_rect.left() + 28.0, card_rect.center().y - 8.0),
                        egui::Align2::LEFT_CENTER,
                        dev_name,
                        FontId::proportional(13.0),
                        VelvaTheme::TEXT_PRIMARY,
                    );
                    ui.painter().text(
                        Pos2::new(card_rect.left() + 28.0, card_rect.center().y + 10.0),
                        egui::Align2::LEFT_CENTER,
                        subtitle,
                        FontId::proportional(10.5),
                        VelvaTheme::TEXT_SECONDARY,
                    );
                    let button_rect = Rect::from_center_size(
                        Pos2::new(card_rect.right() - 42.0, card_rect.center().y),
                        Vec2::new(68.0, 26.0),
                    );
                    ui.painter().rect_filled(
                        button_rect,
                        CornerRadius::same(13),
                        if connected {
                            VelvaTheme::ACCENT_PRIMARY
                        } else {
                            VelvaTheme::FILL_SUBTLE
                        },
                    );
                    ui.painter().text(
                        button_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Transferir",
                        FontId::proportional(10.5),
                        if connected {
                            Color32::BLACK
                        } else {
                            VelvaTheme::TEXT_MUTED
                        },
                    );

                    if connected && response.clicked() {
                        actions.push(PlayerAction::TransferPlaybackToDevice {
                            target_device_id: remote_state
                                .map(|remote| remote.device_id.clone())
                                .unwrap_or_else(|| "velva-harmony-lan".to_string()),
                            target_device_name: dev_name.to_string(),
                            target_peer: lan_peer.map(str::to_string),
                        });
                        transferred = true;
                    }
                });
        });

    if transferred {
        return true;
    }

    ui.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .map(|pos| !pop_rect.contains(pos) && !anchor_rect.contains(pos))
                .unwrap_or(false)
    })
}

/// Cápsula flotante MiniPlayerDock con contorno de plasma reactivo al Sub-Bass y soporte de Morphing 120Hz.
#[allow(clippy::too_many_arguments)]
pub fn render_mini_player_dock(
    ui: &mut Ui,
    area_rect: Rect,
    player_state: &mut PlayerUiState,
    track: Option<&VelvaTrack>,
    status: VelvaPlaybackStatus,
    pos_ms: u64,
    volume: f32,
    speed: f32,
    power_saver: bool,
    cover_tex: Option<&TextureHandle>,
    frosted_blur_tex: Option<&TextureHandle>,
    dom_color: Color32,
    _accent_mode: AccentTintMode,
    spectrum: (f32, f32, f32),
    morph_t: f32,
    remote_state: Option<&VelvaPlaybackState>,
    lan_peer: Option<&str>,
    actions: &mut Vec<PlayerAction>,
) {
    let Some(t) = track else {
        player_state.dock_popover_open = false;
        return;
    };

    let (_bass, _mid, _high) = if power_saver {
        (0.0, 0.0, 0.0)
    } else {
        spectrum
    };
    let width = (area_rect.width() - 48.0).clamp(320.0, 480.0);
    let height = 54.0_f32;
    let bottom_offset = 14.0_f32;
    let base_dock_rect = Rect::from_min_size(
        Pos2::new(
            area_rect.center().x - width * 0.5,
            area_rect.bottom() - height - bottom_offset + morph_t * 36.0,
        ),
        Vec2::new(width, height),
    );

    let capsule_id = ui.make_persistent_id("velva_mini_dock_capsule");
    let pointer_inside = ui
        .input(|i| i.pointer.hover_pos())
        .map(|p| base_dock_rect.expand(6.0).contains(p))
        .unwrap_or(false)
        || player_state.dock_popover_open;

    let hover_controls_t = ui.ctx().animate_bool_with_time(
        capsule_id.with("hover_controls"),
        pointer_inside,
        if power_saver { 0.0 } else { 0.16 },
    );

    let pointer_down_inside = ui.input(|i| {
        i.pointer.primary_down()
            && i.pointer
                .interact_pos()
                .map(|p| base_dock_rect.contains(p))
                .unwrap_or(false)
    });
    let dt = ui.input(|i| i.stable_dt);
    let target_scale = if pointer_down_inside { 0.975 } else { 1.0 };
    if player_state
        .dock_press_spring
        .step(target_scale, dt, power_saver)
        && !ui.input(|i| i.viewport().minimized.unwrap_or(false))
    {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
    let dock_rect = Rect::from_center_size(
        base_dock_rect.center(),
        base_dock_rect.size() * player_state.dock_press_spring.value,
    );

    let painter = ui.painter();

    if !power_saver {
        for (expand, dy, alpha) in [(10.0, 10.0, 20u8), (5.0, 7.0, 34u8), (2.0, 4.0, 48u8)] {
            painter.rect_filled(
                dock_rect.expand(expand).translate(Vec2::new(0.0, dy)),
                CornerRadius::same(32),
                Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
            );
        }
    }

    let _ = frosted_blur_tex;
    let accent_col = VelvaTheme::vibrant_accent_color(dom_color);
    let dock_fill = Color32::from_rgba_unmultiplied(14, 16, 22, 215);
    painter.rect_filled(dock_rect, CornerRadius::same(27), dock_fill);

    let border_col =
        Color32::from_rgba_unmultiplied(accent_col.r(), accent_col.g(), accent_col.b(), 65);
    ui.painter().rect_stroke(
        dock_rect,
        CornerRadius::same(27),
        Stroke::new(1.0_f32, border_col),
        egui::StrokeKind::Inside,
    );

    let capsule_resp = ui.interact(dock_rect, capsule_id, Sense::click());

    // Carátula circular 38x38 izquierda (se oculta durante el morphing físico a pantalla completa)
    let cover_rect = Rect::from_min_size(
        Pos2::new(dock_rect.left() + 10.0, dock_rect.center().y - 19.0),
        Vec2::splat(38.0),
    );
    player_state.last_mini_cover_rect = Some(cover_rect);
    if morph_t < 0.02 {
        VelvaTheme::paint_cover_art(
            ui,
            cover_rect,
            VelvaTheme::RADIUS_PILL,
            cover_tex,
            false,
            None,
        );
    }

    // Botones principales derecha: Play/Pause blanco 36x36 + Next 34x34 (y Prev + Audio al hover)
    let next_rect = Rect::from_min_size(
        Pos2::new(dock_rect.right() - 10.0 - 34.0, dock_rect.center().y - 17.0),
        Vec2::splat(34.0),
    );
    let play_rect = Rect::from_min_size(
        Pos2::new(next_rect.left() - 8.0 - 36.0, dock_rect.center().y - 18.0),
        Vec2::splat(36.0),
    );
    let prev_rect = Rect::from_min_size(
        Pos2::new(play_rect.left() - 6.0 - 32.0, dock_rect.center().y - 16.0),
        Vec2::splat(32.0),
    );
    let audio_rect = Rect::from_min_size(
        Pos2::new(prev_rect.left() - 6.0 - 32.0, dock_rect.center().y - 16.0),
        Vec2::splat(32.0),
    );
    let devices_rect = Rect::from_min_size(
        Pos2::new(audio_rect.left() - 6.0 - 32.0, dock_rect.center().y - 16.0),
        Vec2::splat(32.0),
    );

    let play_resp = ui.interact(
        play_rect,
        ui.make_persistent_id("velva_mini_play"),
        Sense::click(),
    );
    let next_resp = ui.interact(
        next_rect,
        ui.make_persistent_id("velva_mini_next"),
        Sense::click(),
    );
    let prev_resp = if hover_controls_t > 0.35 {
        Some(ui.interact(
            prev_rect,
            ui.make_persistent_id("velva_mini_prev"),
            Sense::click(),
        ))
    } else {
        None
    };
    let audio_resp = if hover_controls_t > 0.35 {
        Some(ui.interact(
            audio_rect,
            ui.make_persistent_id("velva_mini_audio"),
            Sense::click(),
        ))
    } else {
        None
    };
    let devices_resp = if hover_controls_t > 0.35 {
        Some(ui.interact(
            devices_rect,
            ui.make_persistent_id("velva_mini_devices"),
            Sense::click(),
        ))
    } else {
        None
    };

    let painter = ui.painter();

    // Play/Pause blanco sólido (#FFFFFF) con icono negro (#000000)
    let play_fill = if play_resp.hovered() {
        Color32::from_rgb(232, 232, 236)
    } else {
        VelvaTheme::ACCENT_PRIMARY
    };
    painter.circle_filled(play_rect.center(), 18.0, play_fill);
    match status {
        VelvaPlaybackStatus::Playing => {
            paint_icon(
                painter,
                play_rect.center(),
                14.0,
                VelvaIcon::Pause,
                VelvaTheme::ACCENT_ON_PRIMARY,
            );
        }
        VelvaPlaybackStatus::Loading => {
            painter.text(
                play_rect.center(),
                egui::Align2::CENTER_CENTER,
                "…",
                FontId::proportional(14.0),
                VelvaTheme::ACCENT_ON_PRIMARY,
            );
        }
        _ => {
            paint_icon(
                painter,
                play_rect.center() + Vec2::new(1.2, 0.0),
                14.0,
                VelvaIcon::Play,
                VelvaTheme::ACCENT_ON_PRIMARY,
            );
        }
    }

    // Next
    painter.circle_filled(
        next_rect.center(),
        17.0,
        if next_resp.hovered() {
            VelvaTheme::FILL_HOVER
        } else {
            VelvaTheme::FILL_DEFAULT
        },
    );
    painter.circle_stroke(
        next_rect.center(),
        17.0,
        Stroke::new(1.0_f32, VelvaTheme::GLASS_BORDER),
    );
    paint_icon(
        painter,
        next_rect.center(),
        13.5,
        VelvaIcon::Next,
        VelvaTheme::TEXT_PRIMARY,
    );

    // Controles ocultos que emergen suavemente al pasar el mouse
    if hover_controls_t > 0.05 {
        let alpha = (hover_controls_t * 255.0) as u8;
        let icon_col = Color32::from_rgba_unmultiplied(255, 255, 255, alpha);

        if prev_resp.as_ref().map(|r| r.hovered()).unwrap_or(false) {
            painter.circle_filled(prev_rect.center(), 15.0, VelvaTheme::FILL_HOVER);
        }
        paint_icon(painter, prev_rect.center(), 13.0, VelvaIcon::Prev, icon_col);

        if audio_resp.as_ref().map(|r| r.hovered()).unwrap_or(false)
            || player_state.dock_popover_open
        {
            painter.circle_filled(audio_rect.center(), 15.0, VelvaTheme::FILL_HOVER);
        }
        paint_icon(
            painter,
            audio_rect.center(),
            13.0,
            VelvaIcon::Volume(volume <= 0.001),
            icon_col,
        );

        if devices_resp.as_ref().map(|r| r.hovered()).unwrap_or(false)
            || player_state.devices_popover_open
        {
            painter.circle_filled(devices_rect.center(), 15.0, VelvaTheme::FILL_HOVER);
        }
        paint_icon(
            painter,
            devices_rect.center(),
            13.0,
            VelvaIcon::Devices,
            icon_col,
        );
    }

    // Título y artista
    let right_limit = lerp_f32(
        play_rect.left() - 10.0,
        devices_rect.left() - 8.0,
        hover_controls_t,
    );
    let text_rect = Rect::from_min_max(
        Pos2::new(cover_rect.right() + 10.0, dock_rect.top() + 8.0),
        Pos2::new(right_limit, dock_rect.bottom() - 8.0),
    );
    if text_rect.width() > 36.0 {
        let text_p = painter.with_clip_rect(text_rect);
        text_p.text(
            Pos2::new(text_rect.left(), text_rect.top() + 1.5),
            egui::Align2::LEFT_TOP,
            &t.title,
            FontId::proportional(14.5),
            VelvaTheme::TEXT_PRIMARY,
        );
        text_p.text(
            Pos2::new(text_rect.left(), text_rect.top() + 20.5),
            egui::Align2::LEFT_TOP,
            t.primary_artist_name(),
            FontId::proportional(12.0),
            VelvaTheme::TEXT_SECONDARY,
        );
    }

    // Barra de progreso de 2px integrada dentro de la curva inferior de la cápsula
    let bar_rect = Rect::from_min_max(
        Pos2::new(dock_rect.left() + 28.0, dock_rect.bottom() - 4.0),
        Pos2::new(dock_rect.right() - 28.0, dock_rect.bottom() - 2.0),
    );
    painter.rect_filled(
        bar_rect,
        CornerRadius::same(1),
        Color32::from_rgba_unmultiplied(255, 255, 255, 31),
    );
    let dur = t.duration_ms.max(1) as f32;
    let frac = (pos_ms as f32 / dur).clamp(0.0, 1.0);
    if frac > 0.0 {
        let fill_rect = Rect::from_min_max(
            bar_rect.min,
            Pos2::new(bar_rect.left() + bar_rect.width() * frac, bar_rect.bottom()),
        );
        painter.rect_filled(fill_rect, CornerRadius::same(1), accent_col);
    }

    if player_state.dock_popover_open {
        let pop_w = 240.0_f32;
        let pop_h = 108.0_f32;
        let pop_x = (audio_rect.center().x - pop_w * 0.5)
            .clamp(area_rect.left() + 12.0, area_rect.right() - pop_w - 12.0);
        let pop_rect = Rect::from_min_size(
            Pos2::new(pop_x, dock_rect.top() - pop_h - 10.0),
            Vec2::new(pop_w, pop_h),
        );
        egui::Area::new(egui::Id::new("velva_dock_audio_popover"))
            .order(egui::Order::Foreground)
            .fixed_pos(pop_rect.min)
            .show(ui.ctx(), |ui| {
                VelvaTheme::elevated_modal_frame()
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(pop_w - 28.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Volumen")
                                    .size(13.0)
                                    .strong()
                                    .color(VelvaTheme::TEXT_PRIMARY),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{}%", (volume * 100.0).round() as i32))
                                        .size(12.0)
                                        .color(VelvaTheme::TEXT_SECONDARY),
                                );
                            });
                        });
                        if let Some(new_vol) = paint_velva_bar(
                            ui,
                            "velva_popover_vol_bar",
                            pop_w - 28.0,
                            volume,
                            power_saver,
                        ) {
                            actions.push(PlayerAction::SetVolume(new_vol));
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            for &spd in &SUPPORTED_PLAYBACK_SPEEDS {
                                let active = (speed - spd).abs() < 0.01;
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(format!("{spd}x")).size(11.5).color(
                                                if active {
                                                    VelvaTheme::ACCENT_ON_PRIMARY
                                                } else {
                                                    VelvaTheme::TEXT_PRIMARY
                                                },
                                            ),
                                        )
                                        .fill(if active {
                                            VelvaTheme::ACCENT_PRIMARY
                                        } else {
                                            VelvaTheme::FILL_DEFAULT
                                        })
                                        .corner_radius(CornerRadius::same(10)),
                                    )
                                    .clicked()
                                {
                                    actions.push(PlayerAction::SetSpeed(spd));
                                }
                            }
                        });
                    });
            });

        if ui.input(|i| i.pointer.any_pressed()) {
            if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                if !pop_rect.contains(pos) && !audio_rect.contains(pos) {
                    player_state.dock_popover_open = false;
                }
            }
        }
    }

    if play_resp.clicked() {
        actions.push(PlayerAction::TogglePlayPause);
    } else if next_resp.clicked() {
        actions.push(PlayerAction::Next);
    } else if prev_resp.as_ref().map(|r| r.clicked()).unwrap_or(false) {
        actions.push(PlayerAction::Prev);
    } else if audio_resp.as_ref().map(|r| r.clicked()).unwrap_or(false) {
        player_state.dock_popover_open = !player_state.dock_popover_open;
        player_state.devices_popover_open = false;
    } else if devices_resp.as_ref().map(|r| r.clicked()).unwrap_or(false) {
        player_state.devices_popover_open = !player_state.devices_popover_open;
        player_state.dock_popover_open = false;
    } else if capsule_resp.clicked() {
        player_state.dock_popover_open = false;
        player_state.devices_popover_open = false;
        actions.push(PlayerAction::OpenFullscreen);
    }

    if player_state.devices_popover_open {
        if render_devices_popover(
            ui,
            devices_rect,
            area_rect,
            status,
            remote_state,
            lan_peer,
            actions,
        ) {
            player_state.devices_popover_open = false;
        }
    }
}

/// Reproductor inmersivo con carátula con halo Kawarp y letras líquidas por sílaba
#[allow(clippy::too_many_arguments)]
pub fn render_fullscreen_player(
    ui: &mut Ui,
    rt: &tokio::runtime::Runtime,
    media: &mut VelvaMediaCache,
    player_state: &mut PlayerUiState,
    track: Option<&VelvaTrack>,
    status: VelvaPlaybackStatus,
    pos_ms: u64,
    volume: f32,
    speed: f32,
    is_shuffle: bool,
    repeat_mode: VelvaRepeatMode,
    is_liked: bool,
    power_saver: bool,
    _blur_intensity: f32,
    accent_mode: AccentTintMode,
    lyrics: Option<&VelvaParsedLyrics>,
    queue: &[VelvaTrack],
    queue_index: usize,
    track_mixes: &[VelvaTrackMix],
    spectrum: (f32, f32, f32),
    morph_t: f32,
    remote_state: Option<&VelvaPlaybackState>,
    lan_peer: Option<&str>,
    actions: &mut Vec<PlayerAction>,
) {
    let full_rect = ui.max_rect();
    let dt = ui.input(|i| i.stable_dt);

    let target_scale = if status == VelvaPlaybackStatus::Playing {
        1.0
    } else {
        0.92
    };
    let is_minimized = ui.ctx().input(|i| i.viewport().minimized.unwrap_or(false));
    if player_state
        .cover_scale_spring
        .step(target_scale, dt, power_saver)
        && !is_minimized
    {
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }

    let dom_color = media.ambient.blended_color(power_saver);
    let sec_color = media.ambient.blended_secondary_color(power_saver);
    let accent_col = VelvaTheme::vibrant_accent_color(dom_color);

    // 1. Botón discreto de cerrar + píldora rápida para alternar tema
    let close_pos = Pos2::new(full_rect.left() + 18.0, full_rect.top() + 16.0);
    let close_rect = Rect::from_min_size(close_pos, Vec2::splat(38.0));
    let close_hovered = ui.rect_contains_pointer(close_rect);
    let close_alpha = if close_hovered { 1.0 } else { 0.50 };
    paint_icon(
        ui.painter(),
        close_rect.center(),
        20.0,
        VelvaIcon::Collapse,
        Color32::from_white_alpha((close_alpha * 255.0) as u8),
    );
    if ui
        .interact(
            close_rect,
            ui.make_persistent_id("velva_fs_close_btn"),
            Sense::click(),
        )
        .clicked()
    {
        actions.push(PlayerAction::CloseFullscreen);
    }

    let sky_btn_rect = Rect::from_min_size(
        Pos2::new(close_rect.right() + 8.0, full_rect.top() + 19.0),
        Vec2::new(138.0, 26.0),
    );
    let sky_hov = ui.rect_contains_pointer(sky_btn_rect);
    if sky_hov {
        ui.painter().rect_filled(
            sky_btn_rect,
            CornerRadius::same(13),
            Color32::from_rgba_unmultiplied(12, 16, 26, 165),
        );
        ui.painter().rect_stroke(
            sky_btn_rect,
            CornerRadius::same(13),
            Stroke::new(1.0_f32, VelvaTheme::white_alpha(45)),
            egui::StrokeKind::Inside,
        );
    }
    let mode_lbl = match accent_mode {
        AccentTintMode::AutoSky => "☀ Cielo 24h",
        AccentTintMode::StarryNight => "✦ Noche",
        AccentTintMode::PureBlack => "● Negro",
        AccentTintMode::Dynamic | AccentTintMode::Vibrant => "🎨 Carátula",
    };
    ui.painter().text(
        sky_btn_rect.center(),
        egui::Align2::CENTER_CENTER,
        mode_lbl,
        FontId::proportional(11.5),
        VelvaTheme::white_alpha(if sky_hov { 240 } else { 125 }),
    );
    if ui
        .interact(
            sky_btn_rect,
            ui.make_persistent_id("velva_fs_cycle_sky_btn"),
            Sense::click(),
        )
        .on_hover_text("Alternar tema: Cielo 24h / Noche / Negro / Carátula")
        .clicked()
    {
        actions.push(PlayerAction::CycleSkyMode);
    }

    // 2. Botón discreto de Cola en esquina inferior derecha
    let queue_rect = Rect::from_min_size(
        Pos2::new(
            full_rect.right() - 22.0 - 38.0,
            full_rect.bottom() - 20.0 - 38.0,
        ),
        Vec2::splat(38.0),
    );
    let queue_hovered = ui.rect_contains_pointer(queue_rect);
    let queue_alpha = if player_state.show_queue_drawer || queue_hovered {
        1.0
    } else {
        0.55
    };
    if player_state.show_queue_drawer {
        ui.painter().rect_filled(
            queue_rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(255, 255, 255, 36),
        );
    }
    paint_icon(
        ui.painter(),
        queue_rect.center(),
        20.0,
        VelvaIcon::Queue,
        Color32::from_white_alpha((queue_alpha * 255.0) as u8),
    );
    if ui
        .interact(
            queue_rect,
            ui.make_persistent_id("velva_fs_q_toggle_btn"),
            Sense::click(),
        )
        .clicked()
    {
        player_state.show_queue_drawer = !player_state.show_queue_drawer;
    }

    // 3. Columnas acercadas un 12% hacia el centro y carátula +15% más grande
    let center_inward = (full_rect.width() * 0.06).clamp(32.0, 92.0);
    let left_start_x = full_rect.left() + 62.0 + center_inward;
    let right_end_x = full_rect.right() - 28.0 - center_inward;
    let gutter = 20.0_f32;
    let total_avail_w = (right_end_x - left_start_x).max(320.0);
    let left_w = ((total_avail_w - gutter) * 0.49).max(270.0);
    let right_w = (total_avail_w - gutter - left_w).max(240.0);

    let cover_target_h = if left_w >= 300.0 {
        (left_w * 0.391).clamp(128.0, 242.0)
    } else {
        (left_w * 0.391).clamp(110.0, 148.0)
    };

    // Slider de volumen vertical alineado con la carátula
    let vol_center_y = full_rect.center().y;
    let vol_top_y = vol_center_y - cover_target_h * 0.5;
    let vol_bot_y = vol_center_y + cover_target_h * 0.5;
    let vol_interact_w = 26.0_f32;
    let vol_x = (left_start_x - 36.0).max(full_rect.left() + 24.0);
    let icon_center = Pos2::new(vol_x + 2.0, vol_top_y + 9.0);
    let icon_rect = Rect::from_center_size(icon_center, Vec2::splat(24.0));
    let icon_resp = ui.interact(
        icon_rect,
        ui.make_persistent_id("velva_fs_vol_mute_btn"),
        Sense::click(),
    );
    paint_icon(
        ui.painter(),
        icon_center,
        14.0,
        VelvaIcon::Volume(volume <= 0.001),
        if icon_resp.hovered() {
            Color32::WHITE
        } else {
            accent_col
        },
    );
    if icon_resp.clicked() {
        let next_vol = if volume <= 0.001 { 0.85 } else { 0.0 };
        actions.push(PlayerAction::SetVolume(next_vol));
    }

    let track_top = vol_top_y + 24.0;
    let track_h = (vol_bot_y - track_top).max(70.0);
    let track_rect = Rect::from_min_size(Pos2::new(vol_x, track_top), Vec2::new(4.5, track_h));
    let vol_interact_rect = Rect::from_center_size(
        track_rect.center(),
        Vec2::new(vol_interact_w, track_h + 12.0),
    );
    let track_resp = ui.interact(
        vol_interact_rect,
        ui.make_persistent_id("velva_fs_vert_vol"),
        Sense::click_and_drag(),
    );

    if track_resp.clicked() || track_resp.dragged() {
        if let Some(mouse) = track_resp.interact_pointer_pos() {
            let norm = 1.0 - ((mouse.y - track_rect.top()) / track_rect.height()).clamp(0.0, 1.0);
            actions.push(PlayerAction::SetVolume(norm));
        }
    }
    if ui.rect_contains_pointer(vol_interact_rect) {
        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y + i.raw_scroll_delta.y);
        if scroll_y.abs() > 0.5 {
            actions.push(PlayerAction::SetVolume(
                (volume + scroll_y * 0.002).clamp(0.0, 1.0),
            ));
        }
    }

    ui.painter().rect_filled(
        track_rect,
        CornerRadius::same(2),
        VelvaTheme::white_alpha(52),
    );
    let filled_h = (track_rect.height() * volume.clamp(0.0, 1.0)).max(0.0);
    if filled_h > 0.0 {
        let fill_rect = Rect::from_min_max(
            Pos2::new(track_rect.left(), track_rect.bottom() - filled_h),
            track_rect.right_bottom(),
        );
        let soft_bar_col = crate::media::lerp_color(Color32::WHITE, accent_col, 0.55);
        ui.painter()
            .rect_filled(fill_rect, CornerRadius::same(2), soft_bar_col);
    }

    let left_zone_rect = Rect::from_min_size(
        Pos2::new(left_start_x, full_rect.top() + 16.0),
        Vec2::new(left_w, full_rect.height() - 32.0),
    );
    let right_zone_rect = Rect::from_min_size(
        Pos2::new(left_start_x + left_w + gutter, full_rect.top() + 16.0),
        Vec2::new(right_w, (full_rect.height() - 56.0).max(160.0)),
    );

    let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(left_zone_rect));
    left_ui.set_clip_rect(left_zone_rect.expand(28.0));
    render_player_left_horizontal_block(
        &mut left_ui,
        left_zone_rect,
        rt,
        media,
        player_state,
        track,
        status,
        pos_ms,
        speed,
        is_shuffle,
        repeat_mode,
        is_liked,
        power_saver,
        spectrum,
        morph_t,
        remote_state,
        lan_peer,
        actions,
    );

    if player_state.show_queue_drawer {
        let mut queue_ui = ui.new_child(egui::UiBuilder::new().max_rect(right_zone_rect));
        queue_ui.set_clip_rect(right_zone_rect);
        VelvaTheme::list_panel_frame().show(&mut queue_ui, |ui| {
            render_queue_panel(
                ui,
                rt,
                media,
                track,
                status,
                queue,
                queue_index,
                power_saver,
                track_mixes,
                actions,
            );
        });
    } else {
        let mut lyrics_ui = ui.new_child(egui::UiBuilder::new().max_rect(right_zone_rect));
        lyrics_ui.set_clip_rect(right_zone_rect);
        render_synced_lyrics_canvas(
            &mut lyrics_ui,
            player_state,
            lyrics,
            pos_ms,
            power_saver,
            accent_col,
            sec_color,
            accent_mode,
            spectrum,
            actions,
        );
    }
}

/// Bloque horizontal único de la mitad izquierda con carátula + halo Kawarp
#[allow(clippy::too_many_arguments)]
fn render_player_left_horizontal_block(
    ui: &mut Ui,
    zone_rect: Rect,
    rt: &tokio::runtime::Runtime,
    media: &mut VelvaMediaCache,
    player_state: &mut PlayerUiState,
    track: Option<&VelvaTrack>,
    status: VelvaPlaybackStatus,
    pos_ms: u64,
    speed: f32,
    is_shuffle: bool,
    repeat_mode: VelvaRepeatMode,
    is_liked: bool,
    power_saver: bool,
    spectrum: (f32, f32, f32),
    morph_t: f32,
    remote_state: Option<&VelvaPlaybackState>,
    lan_peer: Option<&str>,
    actions: &mut Vec<PlayerAction>,
) {
    let left_w = zone_rect.width();
    let is_wide = left_w >= 300.0;
    let cover_size = if is_wide {
        (left_w * 0.391).clamp(128.0, 242.0)
    } else {
        (left_w * 0.391).clamp(110.0, 148.0)
    };
    let scaled_cover = cover_size * player_state.cover_scale_spring.value;

    let block_hover_id = ui.make_persistent_id("velva_fs_left_block_hov");
    let is_block_hovered = player_state.devices_popover_open
        || ui.input(|i| {
            i.pointer
                .hover_pos()
                .map(|pos| zone_rect.contains(pos))
                .unwrap_or(false)
        });
    let hover_t = ui.ctx().animate_bool_with_time(
        block_hover_id,
        is_block_hovered,
        if power_saver { 0.0 } else { 0.22 },
    );

    let cover_tex = track
        .and_then(|t| t.best_cover_url())
        .and_then(|u| media.get_full(rt, u).map(|c| c.texture.clone()));

    let dom_color = media.ambient.blended_color(power_saver);
    let accent_col = VelvaTheme::vibrant_accent_color(dom_color);
    let title_size = (left_w * 0.072).clamp(22.0, 40.0);
    let artist_size = (title_size * 0.54).clamp(14.0, 20.0);
    let cover_blur_tex = track
        .and_then(|t| t.best_cover_url())
        .and_then(|u| media.get_full(rt, u).map(|c| c.kawarp_blur.clone()));

    if is_wide {
        let cover_x = zone_rect.left() + 6.0;
        let gap = (left_w * 0.045).clamp(14.0, 24.0);
        let center_y = zone_rect.center().y;

        let cover_rect = Rect::from_center_size(
            Pos2::new(cover_x + cover_size / 2.0, center_y),
            Vec2::splat(scaled_cover),
        );
        player_state.last_fs_cover_rect = Some(cover_rect);

        if morph_t >= 0.98 {
            if let Some(blur) = cover_blur_tex.as_ref() {
                paint_cover_halo(ui, cover_rect, blur);
            }
            VelvaTheme::paint_cover_art(
                ui,
                cover_rect,
                16.0,
                cover_tex.as_ref(),
                !power_saver,
                None,
            );
        }

        let info_x = cover_x + cover_size + gap;
        let info_w = (zone_rect.right() - info_x - 6.0).max(160.0);
        let est_lines = if track.map(|t| t.title.len() > 18).unwrap_or(false) {
            2.0
        } else {
            1.0
        };
        let content_h =
            (est_lines * (title_size * 1.12) + artist_size + 56.0).clamp(104.0, cover_size);
        let info_rect = Rect::from_min_size(
            Pos2::new(info_x, center_y - content_h * 0.5),
            Vec2::new(info_w, content_h + 44.0),
        );

        let mut info_ui = ui.new_child(egui::UiBuilder::new().max_rect(info_rect));
        info_ui.vertical(|ui| {
            if let Some(t) = track {
                render_left_title_artist(
                    ui,
                    t,
                    title_size,
                    artist_size,
                    accent_col,
                    spectrum.0,
                    power_saver,
                    player_state,
                    actions,
                );
                ui.add_space(12.0);
                render_left_controls_and_bar(
                    ui,
                    t,
                    status,
                    pos_ms,
                    speed,
                    is_shuffle,
                    repeat_mode,
                    is_liked,
                    hover_t,
                    accent_col,
                    power_saver,
                    player_state,
                    remote_state,
                    lan_peer,
                    actions,
                );
            }
        });
    } else {
        let block_h = (cover_size + 118.0).min(zone_rect.height());
        let start_y = zone_rect.center().y - (block_h / 2.0);
        let stacked_rect = Rect::from_min_size(
            Pos2::new(zone_rect.left(), start_y),
            Vec2::new(left_w, block_h),
        );
        let mut s_ui = ui.new_child(egui::UiBuilder::new().max_rect(stacked_rect));
        s_ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let (cov_slot, _) = ui.allocate_exact_size(Vec2::splat(cover_size), Sense::hover());
                let cover_rect =
                    Rect::from_center_size(cov_slot.center(), Vec2::splat(scaled_cover));
                player_state.last_fs_cover_rect = Some(cover_rect);
                if morph_t >= 0.98 {
                    if let Some(blur) = cover_blur_tex.as_ref() {
                        paint_cover_halo(ui, cover_rect, blur);
                    }
                    VelvaTheme::paint_cover_art(
                        ui,
                        cover_rect,
                        16.0,
                        cover_tex.as_ref(),
                        !power_saver,
                        None,
                    );
                }
                ui.add_space(14.0);
                if let Some(t) = track {
                    ui.vertical(|ui| {
                        ui.add_space(4.0);
                        render_left_title_artist(
                            ui,
                            t,
                            title_size,
                            17.0,
                            accent_col,
                            spectrum.0,
                            power_saver,
                            player_state,
                            actions,
                        );
                    });
                }
            });
            ui.add_space(14.0);
            if let Some(t) = track {
                render_left_controls_and_bar(
                    ui,
                    t,
                    status,
                    pos_ms,
                    speed,
                    is_shuffle,
                    repeat_mode,
                    is_liked,
                    hover_t,
                    accent_col,
                    power_saver,
                    player_state,
                    remote_state,
                    lan_peer,
                    actions,
                );
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn render_left_title_artist(
    ui: &mut Ui,
    t: &VelvaTrack,
    title_size: f32,
    artist_size: f32,
    accent_col: Color32,
    bass: f32,
    power_saver: bool,
    player_state: &mut PlayerUiState,
    actions: &mut Vec<PlayerAction>,
) {
    let avail_w = ui.available_width().max(120.0);
    let width_key = avail_w.round() as u32;
    let size_key = title_size.to_bits();
    let galley = match player_state.cached_title_galley.as_ref() {
        Some((title, width, size, galley))
            if title == &t.title && *width == width_key && *size == size_key =>
        {
            Arc::clone(galley)
        }
        _ => {
            let mut job = LayoutJob::default();
            job.wrap.max_width = avail_w;
            job.append(
                &t.title,
                0.0,
                TextFormat {
                    font_id: VelvaTheme::bold_font_id(title_size),
                    color: Color32::WHITE,
                    ..Default::default()
                },
            );
            let galley = ui.fonts(|f| f.layout_job(job));
            player_state.cached_title_galley =
                Some((t.title.clone(), width_key, size_key, Arc::clone(&galley)));
            galley
        }
    };
    let g_size = galley.size();
    let (title_rect, _) = ui.allocate_exact_size(g_size, Sense::hover());

    if !power_saver {
        let alpha = (16.0 + bass.clamp(0.0, 1.0) * 8.0) as u8;
        let shadow =
            Color32::from_rgba_unmultiplied(accent_col.r(), accent_col.g(), accent_col.b(), alpha);
        ui.painter().galley_with_override_text_color(
            title_rect.min + Vec2::new(0.0, 1.5),
            Arc::clone(&galley),
            shadow,
        );
    }
    ui.painter().galley(title_rect.min, galley, Color32::WHITE);

    ui.add_space(4.0);
    let artist_name = t.primary_artist_name();
    let artist_tint = crate::media::lerp_color(Color32::WHITE, accent_col, 0.32);
    let artist_lbl = ui.add(
        egui::Label::new(RichText::new(artist_name).size(artist_size).color(
            Color32::from_rgba_unmultiplied(artist_tint.r(), artist_tint.g(), artist_tint.b(), 220),
        ))
        .sense(Sense::click()),
    );
    if artist_lbl.clicked() {
        let browse_id = t.artists.first().and_then(|a| {
            a.browse_id
                .clone()
                .or_else(|| (!a.id.is_empty()).then(|| a.id.clone()))
        });
        actions.push(PlayerAction::OpenArtist(artist_name.to_string(), browse_id));
    }
}

#[allow(clippy::too_many_arguments)]
fn render_left_controls_and_bar(
    ui: &mut Ui,
    t: &VelvaTrack,
    status: VelvaPlaybackStatus,
    pos_ms: u64,
    speed: f32,
    is_shuffle: bool,
    repeat_mode: VelvaRepeatMode,
    is_liked: bool,
    hover_t: f32,
    accent_col: Color32,
    _power_saver: bool,
    player_state: &mut PlayerUiState,
    remote_state: Option<&VelvaPlaybackState>,
    lan_peer: Option<&str>,
    actions: &mut Vec<PlayerAction>,
) {
    let tight = ui.available_width() < 260.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(if tight { 6.0 } else { 10.0 }, 0.0);

        let (prev_r, prev_resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
        paint_icon(
            ui.painter(),
            prev_r.center(),
            18.0,
            VelvaIcon::Prev,
            Color32::WHITE,
        );
        if prev_resp.clicked() {
            actions.push(PlayerAction::Prev);
        }

        let (pp_r, pp_resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
        let pp_icon =
            if status == VelvaPlaybackStatus::Playing || status == VelvaPlaybackStatus::Loading {
                VelvaIcon::Pause
            } else {
                VelvaIcon::Play
            };
        paint_icon(ui.painter(), pp_r.center(), 20.0, pp_icon, Color32::WHITE);
        if pp_resp.clicked() {
            actions.push(PlayerAction::TogglePlayPause);
        }

        let (next_r, next_resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
        paint_icon(
            ui.painter(),
            next_r.center(),
            18.0,
            VelvaIcon::Next,
            Color32::WHITE,
        );
        if next_resp.clicked() {
            actions.push(PlayerAction::Next);
        }

        ui.add_space(2.0);

        ui.label(
            RichText::new(format_duration(pos_ms))
                .size(13.0)
                .color(Color32::from_rgba_unmultiplied(255, 255, 255, 180)),
        );

        let dur_ms = t.duration_ms.max(1);
        let progress = (pos_ms as f32 / dur_ms as f32).clamp(0.0, 1.0);
        let prog_bar_w = (ui.available_width() - 38.0).clamp(38.0, 210.0);

        let (bar_rect, bar_resp) =
            ui.allocate_exact_size(Vec2::new(prog_bar_w, 16.0), Sense::click_and_drag());
        let inner_bar = Rect::from_center_size(bar_rect.center(), Vec2::new(prog_bar_w, 4.5));

        if bar_resp.clicked() || bar_resp.dragged() {
            if let Some(pos) = bar_resp.interact_pointer_pos() {
                let norm = ((pos.x - inner_bar.left()) / inner_bar.width()).clamp(0.0, 1.0);
                let target_ms = (norm * dur_ms as f32) as u64;
                actions.push(PlayerAction::SeekMs(target_ms));
            }
        }

        ui.painter().rect_filled(
            inner_bar,
            CornerRadius::same(2),
            VelvaTheme::white_alpha(56),
        );
        let filled_w = inner_bar.width() * progress;
        if filled_w > 0.0 {
            let fill_rect =
                Rect::from_min_size(inner_bar.min, Vec2::new(filled_w, inner_bar.height()));
            let soft_bar_col = crate::media::lerp_color(Color32::WHITE, accent_col, 0.55);
            ui.painter()
                .rect_filled(fill_rect, CornerRadius::same(2), soft_bar_col);
        }

        ui.label(
            RichText::new(format_duration(dur_ms))
                .size(13.0)
                .color(Color32::from_rgba_unmultiplied(255, 255, 255, 140)),
        );
    });

    let sub_alpha = if player_state.devices_popover_open {
        0.90
    } else {
        (hover_t * 0.90).clamp(0.0, 0.90)
    };
    let mut devices_anchor = None;
    if sub_alpha > 0.02 {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 0.0);
            let sub_color = Color32::from_white_alpha((sub_alpha * 255.0) as u8);

            let (hr_r, hr_resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            let heart_col = if is_liked {
                Color32::from_rgb(0xFF, 0x3B, 0x5C)
            } else {
                sub_color
            };
            paint_icon(
                ui.painter(),
                hr_r.center(),
                17.5,
                VelvaIcon::Heart(is_liked),
                heart_col,
            );
            if hr_resp.clicked() {
                actions.push(PlayerAction::ToggleLike(t.clone()));
            }

            let (sh_r, sh_resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            let sh_col = if is_shuffle {
                Color32::WHITE
            } else {
                sub_color
            };
            paint_icon(
                ui.painter(),
                sh_r.center(),
                17.5,
                VelvaIcon::Shuffle,
                sh_col,
            );
            if sh_resp.clicked() {
                actions.push(PlayerAction::ToggleShuffle);
            }

            let (rp_r, rp_resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            let rep_active = repeat_mode != VelvaRepeatMode::Off;
            let rp_col = if rep_active {
                Color32::WHITE
            } else {
                sub_color
            };
            let rp_icon = if repeat_mode == VelvaRepeatMode::One {
                VelvaIcon::RepeatOne
            } else {
                VelvaIcon::Repeat
            };
            paint_icon(ui.painter(), rp_r.center(), 17.5, rp_icon, rp_col);
            if rp_resp.clicked() {
                actions.push(PlayerAction::CycleRepeat);
            }

            let next_speed = {
                let idx = SUPPORTED_PLAYBACK_SPEEDS
                    .iter()
                    .position(|&s| (s - speed).abs() < 0.01)
                    .unwrap_or(1);
                SUPPORTED_PLAYBACK_SPEEDS[(idx + 1) % SUPPORTED_PLAYBACK_SPEEDS.len()]
            };
            let (sp_r, sp_resp) = ui.allocate_exact_size(Vec2::new(42.0, 32.0), Sense::click());
            ui.painter().text(
                sp_r.center(),
                egui::Align2::CENTER_CENTER,
                format!("{speed:.2}x"),
                FontId::proportional(13.5),
                sub_color,
            );
            if sp_resp.clicked() {
                actions.push(PlayerAction::SetSpeed(next_speed));
            }

            let (rd_r, rd_resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            paint_icon(
                ui.painter(),
                rd_r.center(),
                17.5,
                VelvaIcon::Radio,
                sub_color,
            );
            if rd_resp.clicked() {
                actions.push(PlayerAction::StartRadio(t.clone()));
            }

            let (dev_r, dev_resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
            devices_anchor = Some(dev_r);
            let dev_col = if player_state.devices_popover_open {
                accent_col
            } else {
                sub_color
            };
            paint_icon(
                ui.painter(),
                dev_r.center(),
                17.5,
                VelvaIcon::Devices,
                dev_col,
            );
            if dev_resp
                .on_hover_text("Dispositivos conectados (Handoff)")
                .clicked()
            {
                player_state.devices_popover_open = !player_state.devices_popover_open;
            }
        });
    }

    if player_state.devices_popover_open {
        let full_rect = ui.ctx().screen_rect();
        if let Some(anchor) = devices_anchor {
            let dismissed = render_devices_popover(
                ui,
                anchor,
                full_rect,
                status,
                remote_state,
                lan_peer,
                actions,
            );
            if dismissed {
                player_state.devices_popover_open = false;
            }
        }
    }
}

/// Letras cinematograficas centradas de 4 lineas y CERO temblor con bokeh optico tipo Apple Music / Kid Cudi

/// Panel de Cola de Reproducción con botón "Mezclar Ahora (DJ Mix Now)" en vivo
#[allow(clippy::too_many_arguments)]
fn render_queue_panel(
    ui: &mut Ui,
    rt: &tokio::runtime::Runtime,
    media: &mut VelvaMediaCache,
    current: Option<&VelvaTrack>,
    status: VelvaPlaybackStatus,
    queue: &[VelvaTrack],
    queue_index: usize,
    power_saver: bool,
    track_mixes: &[VelvaTrackMix],
    actions: &mut Vec<PlayerAction>,
) {
    let accent_col = VelvaTheme::vibrant_accent_color(media.ambient.blended_color(power_saver));
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Cola de Reproducción")
                    .size(20.0)
                    .strong()
                    .color(VelvaTheme::TEXT_PRIMARY),
            );
            let sub = if queue.len() == 1 {
                "1 canción".to_string()
            } else {
                format!("{} canciones", queue.len())
            };
            ui.label(
                RichText::new(sub)
                    .size(12.5)
                    .color(VelvaTheme::TEXT_SECONDARY),
            );
        });
        if queue.len() > 1 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mix_btn = egui::Button::new(
                    RichText::new("⇄  Mezclar Ahora")
                        .size(12.0)
                        .strong()
                        .color(Color32::BLACK),
                )
                .fill(accent_col)
                .corner_radius(CornerRadius::same(14));
                if ui
                    .add(mix_btn)
                    .on_hover_text(
                        "Disparar transición DJ Crossfade inmediatamente hacia la siguiente pista",
                    )
                    .clicked()
                {
                    actions.push(PlayerAction::Next);
                }
            });
        }
    });
    ui.add_space(10.0);

    if queue.is_empty() {
        ui.add_space(32.0);
        ui.label(
            RichText::new("La cola de reproducción está vacía.")
                .size(15.0)
                .color(VelvaTheme::TEXT_MUTED),
        );
        return;
    }

    egui::ScrollArea::vertical()
        .id_salt("velva_fs_queue")
        .show_rows(ui, 64.0, queue.len(), |ui, row_range| {
            let full_w = ui.available_width();
            for idx in row_range {
                let item = &queue[idx];
                let is_cur =
                    idx == queue_index || current.map(|c| c.id == item.id).unwrap_or(false);
                let row_id = ui.make_persistent_id(("velva_q_row", &item.id, idx));
                let (row_rect, row_resp) =
                    ui.allocate_exact_size(Vec2::new(full_w, 60.0), Sense::click());
                if !ui.is_rect_visible(row_rect) {
                    continue;
                }
                let is_hovered = ui.rect_contains_pointer(row_rect);
                let hov_t = ui.ctx().animate_bool_with_time(
                    row_id.with("anim"),
                    is_hovered,
                    if power_saver { 0.0 } else { 0.14 },
                );

                let bg = if is_cur {
                    Color32::from_rgba_unmultiplied(
                        accent_col.r(),
                        accent_col.g(),
                        accent_col.b(),
                        20,
                    )
                } else {
                    crate::media::lerp_color(Color32::TRANSPARENT, VelvaTheme::FILL_HOVER, hov_t)
                };
                if bg != Color32::TRANSPARENT {
                    ui.painter()
                        .rect_filled(row_rect, CornerRadius::same(12), bg);
                }
                if is_cur {
                    ui.painter().rect_stroke(
                        row_rect,
                        CornerRadius::same(12),
                        Stroke::new(
                            1.0_f32,
                            Color32::from_rgba_unmultiplied(
                                accent_col.r(),
                                accent_col.g(),
                                accent_col.b(),
                                65,
                            ),
                        ),
                        egui::StrokeKind::Inside,
                    );
                }

                let mut removed = false;
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(row_rect.shrink2(Vec2::new(10.0, 8.0))),
                    |ui| {
                        ui.horizontal(|ui| {
                            let tex = item.best_cover_url().and_then(|u| media.get_thumb(rt, u));
                            let (cov_r, _) =
                                ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                            let overlay = if is_cur {
                                Some(status == VelvaPlaybackStatus::Playing)
                            } else if is_hovered {
                                Some(false)
                            } else {
                                None
                            };
                            VelvaTheme::paint_cover_art(
                                ui,
                                cov_r,
                                10.0,
                                tex.as_ref(),
                                false,
                                overlay,
                            );

                            ui.add_space(12.0);

                            let text_max_w = (ui.available_width() - 96.0).max(110.0);
                            ui.vertical(|ui| {
                                ui.set_max_width(text_max_w);
                                ui.add_space(2.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&item.title)
                                            .size(14.5)
                                            .strong()
                                            .color(VelvaTheme::TEXT_PRIMARY),
                                    )
                                    .truncate(),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(item.primary_artist_name())
                                            .size(12.5)
                                            .color(VelvaTheme::TEXT_SECONDARY),
                                    )
                                    .truncate(),
                                );
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let (rm_r, rm_resp) =
                                    ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
                                if rm_resp.hovered() {
                                    ui.painter().circle_filled(
                                        rm_r.center(),
                                        15.0,
                                        VelvaTheme::FILL_HOVER,
                                    );
                                }
                                paint_icon(
                                    ui.painter(),
                                    rm_r.center(),
                                    11.0,
                                    VelvaIcon::Close,
                                    if rm_resp.hovered() {
                                        VelvaTheme::TEXT_PRIMARY
                                    } else {
                                        VelvaTheme::TEXT_MUTED
                                    },
                                );
                                if rm_resp.on_hover_text("Quitar de la cola").clicked() {
                                    removed = true;
                                }

                                if item.duration_ms > 0 {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(format_duration(item.duration_ms))
                                            .size(12.0)
                                            .color(VelvaTheme::TEXT_MUTED),
                                    );
                                }
                            });
                        });
                    },
                );

                if removed {
                    actions.push(PlayerAction::RemoveQueueIndex(idx));
                } else if row_resp.clicked() {
                    actions.push(PlayerAction::PlayQueueIndex(idx));
                }
                ui.add_space(4.0);
                if let Some(next) = queue.get(idx + 1) {
                    let saved_mix = track_mixes
                        .iter()
                        .find(|mix| mix.from_track_id == item.id && mix.to_track_id == next.id);
                    let label = saved_mix
                        .map(|mix| format!("Mix · {:.0}s · {}", mix.overlap_secs, mix.eq_mode))
                        .unwrap_or_else(|| "Mix".to_string());
                    let pill_fill = Color32::from_rgba_unmultiplied(
                        accent_col.r(),
                        accent_col.g(),
                        accent_col.b(),
                        20,
                    );
                    let pill_stroke = Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(
                            accent_col.r(),
                            accent_col.g(),
                            accent_col.b(),
                            65,
                        ),
                    );
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(label)
                                    .size(11.5)
                                    .strong()
                                    .color(VelvaTheme::TEXT_PRIMARY),
                            )
                            .fill(pill_fill)
                            .stroke(pill_stroke)
                            .corner_radius(CornerRadius::same(12)),
                        )
                        .clicked()
                    {
                        actions.push(PlayerAction::EditTrackMix(item.clone(), next.clone()));
                    }
                    ui.add_space(4.0);
                }
            }
            ui.add_space(36.0);
        });
}

fn paint_animated_dots(
    painter: &egui::Painter,
    center: Pos2,
    progress: f32,
    time: f64,
    base_col: Color32,
    max_alpha: u8,
) {
    let spacing = 16.0_f32;
    let base_r = 4.2_f32;
    for k in 0..3 {
        let dot_t = (progress * 3.0 - k as f32).clamp(0.0, 1.0);
        let pulse = ((time * 3.2 + k as f64 * 0.7).sin() * 0.5 + 0.5) as f32;
        let alpha = ((0.22 + 0.78 * dot_t) * (0.82 + 0.18 * pulse) * max_alpha as f32)
            .clamp(0.0, 255.0) as u8;
        let radius = base_r * (0.82 + 0.28 * dot_t);
        let x = center.x + (k as f32 - 1.0) * spacing;
        let pr = ((base_col.r() as u16 * alpha as u16) / 255) as u8;
        let pg = ((base_col.g() as u16 * alpha as u16) / 255) as u8;
        let pb = ((base_col.b() as u16 * alpha as u16) / 255) as u8;
        painter.circle_filled(
            Pos2::new(x, center.y),
            radius,
            Color32::from_rgba_premultiplied(pr, pg, pb, alpha),
        );
    }
}

#[inline]
fn premul_color(c: Color32, alpha: u8) -> Color32 {
    let pr = ((c.r() as u16 * alpha as u16) / 255) as u8;
    let pg = ((c.g() as u16 * alpha as u16) / 255) as u8;
    let pb = ((c.b() as u16 * alpha as u16) / 255) as u8;
    Color32::from_rgba_premultiplied(pr, pg, pb, alpha)
}

#[allow(clippy::too_many_arguments)]
pub fn render_synced_lyrics_canvas(
    ui: &mut Ui,
    player_state: &mut PlayerUiState,
    lyrics: Option<&VelvaParsedLyrics>,
    pos_ms: u64,
    power_saver: bool,
    accent_col: Color32,
    secondary_col: Color32,
    accent_mode: AccentTintMode,
    spectrum: (f32, f32, f32),
    actions: &mut Vec<PlayerAction>,
) {
    let scroll_rect = ui.available_rect_before_wrap();
    let viewport_h = scroll_rect.height();
    let right_w = scroll_rect.width();
    let is_minimized = ui.ctx().input(|i| i.viewport().minimized.unwrap_or(false));
    let (bass, vocal_energy, _high) = if power_saver {
        (0.0, 0.0, 0.0)
    } else {
        spectrum
    };

    let is_auto_sky = accent_mode == AccentTintMode::AutoSky;
    let sec_vibrant = VelvaTheme::vibrant_accent_color(secondary_col);
    let base_inactive_rgb = crate::media::lerp_color(accent_col, sec_vibrant, 0.42);
    let inactive_chromatic_rgb = crate::media::lerp_color(base_inactive_rgb, Color32::WHITE, 0.28);
    let active_peak_rgb = if is_auto_sky {
        crate::media::lerp_color(accent_col, Color32::from_rgb(255, 244, 210), 0.35)
    } else {
        crate::media::lerp_color(accent_col, Color32::WHITE, 0.18)
    };

    let hovered = ui.rect_contains_pointer(scroll_rect);
    let user_scrolled = hovered
        && ui.input(|i| {
            i.smooth_scroll_delta.y.abs() > 0.5
                || i.raw_scroll_delta.y.abs() > 0.5
                || (i.pointer.is_moving() && i.pointer.primary_down())
        });
    if user_scrolled {
        player_state.manual_scroll_until = Some(Instant::now() + Duration::from_secs(3));
    }
    let auto_scroll_paused = player_state
        .manual_scroll_until
        .map(|until| Instant::now() < until)
        .unwrap_or(false);

    let Some(parsed) = lyrics else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Cargando letras...")
                    .size(16.0)
                    .color(premul_color(inactive_chromatic_rgb, 145)),
            );
        });
        return;
    };

    if parsed.synced_lines.is_empty() {
        egui::ScrollArea::vertical()
            .id_salt("velva_plain_lyrics")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.add_space(40.0);
                let txt = parsed
                    .plain_lyrics
                    .as_deref()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("SIN LETRAS DISPONIBLES");
                let size = if parsed.plain_lyrics.is_some() {
                    22.0
                } else {
                    13.0
                };
                let color = if parsed.plain_lyrics.is_some() {
                    premul_color(active_peak_rgb, 210)
                } else {
                    premul_color(inactive_chromatic_rgb, 110)
                };
                ui.label(RichText::new(txt).size(size).color(color));
                ui.add_space(68.0);
            });
        return;
    }

    let frame = VelvaLyricsEngine::compute_frame_state(
        &parsed.synced_lines,
        pos_ms,
        player_state.lyrics_offset_ms,
    );

    let dt = ui.input(|i| i.stable_dt).clamp(0.001, 0.05);
    let time = ui.input(|i| i.time);

    if frame.active_line_index < 0 && player_state.last_auto_line >= 0 {
        player_state.target_lyrics_scroll_y = 0.0;
        player_state.last_auto_line = -1;
        player_state.smooth_active_line = -1.0;
    }

    let target_line_f = frame.active_line_index as f32;
    if power_saver || (player_state.smooth_active_line - target_line_f).abs() > 5.0 {
        player_state.smooth_active_line = target_line_f;
    } else {
        let alpha_step = 1.0 - (-10.5 * dt).exp();
        player_state.smooth_active_line +=
            (target_line_f - player_state.smooth_active_line) * alpha_step;
        if (target_line_f - player_state.smooth_active_line).abs() > 0.004 {
            if !is_minimized {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        } else {
            player_state.smooth_active_line = target_line_f;
        }
    }

    let target_manual_blend = if auto_scroll_paused { 1.0_f32 } else { 0.0_f32 };
    if power_saver {
        player_state.manual_scroll_blend = target_manual_blend;
    } else {
        player_state.manual_scroll_blend +=
            (target_manual_blend - player_state.manual_scroll_blend) * (1.0 - (-10.0 * dt).exp());
        if (target_manual_blend - player_state.manual_scroll_blend).abs() > 0.005 {
            if !is_minimized {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
    }

    if !auto_scroll_paused && !power_saver {
        if player_state
            .lyrics_scroll_spring
            .step(player_state.target_lyrics_scroll_y, dt, false)
        {
            if !is_minimized {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
    }

    let mut scroll_area = egui::ScrollArea::vertical()
        .id_salt("velva_fs_cinematic_lyrics")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, false]);

    if !auto_scroll_paused && !power_saver {
        scroll_area =
            scroll_area.vertical_scroll_offset(player_state.lyrics_scroll_spring.value.max(0.0));
    }

    let viewport_vec = Vec2::new(right_w, viewport_h);

    let out = scroll_area.show(ui, |ui| {
        let content_top = ui.cursor().min.y;
        ui.add_space((viewport_h * 0.42).max(80.0));

        let max_wrap_w = (right_w - 44.0).max(160.0);
        if player_state.cached_line_heights.len() != parsed.synced_lines.len()
            || (player_state.cached_heights_width - max_wrap_w).abs() > 1.0
        {
            player_state
                .cached_line_heights
                .resize(parsed.synced_lines.len(), 0.0);
            player_state.cached_line_heights.fill(0.0);
            player_state.cached_heights_width = max_wrap_w;
        }

        if frame.active_line_index < 0 {
            let intro_end = parsed.synced_lines[0].time_ms.max(1) as f32;
            let progress = (pos_ms as f32 / intro_end).clamp(0.0, 1.0);
            let (dots_rect, _) = ui.allocate_exact_size(Vec2::new(right_w, 36.0), Sense::hover());
            paint_animated_dots(
                ui.painter(),
                dots_rect.center(),
                progress,
                time,
                active_peak_rgb,
                235,
            );
            if !power_saver && !is_minimized {
                ui.ctx().request_repaint_after(Duration::from_millis(33));
            }
            ui.add_space(18.0);
        }

        let scale = (right_w / 540.0).clamp(0.78, 1.08);
        let base_font_size = (29.0 * scale).round();
        let manual_w = player_state.manual_scroll_blend.clamp(0.0, 1.0);

        for (idx, line) in parsed.synced_lines.iter().enumerate() {
            let active_idx = frame.active_line_index;
            let is_active = (idx as isize) == active_idx;
            let cont_delta = (idx as f32) - player_state.smooth_active_line;
            let abs_d = cont_delta.abs();

            let raw_focus = (1.0 - abs_d).clamp(0.0, 1.0);
            let focus = raw_focus * raw_focus * (3.0 - 2.0 * raw_focus);

            let cine_presence = if cont_delta < 0.0 {
                if cont_delta >= -1.0 {
                    1.0
                } else {
                    (1.0 - ((-cont_delta - 1.0) / 1.45)).clamp(0.62, 1.0)
                }
            } else if cont_delta <= 1.0 {
                1.0
            } else if cont_delta <= 2.0 {
                lerp_f32(1.0, 0.82, cont_delta - 1.0)
            } else {
                (0.82 * (1.0 - ((cont_delta - 2.0) / 2.2))).clamp(0.58, 0.82)
            };

            let trimmed = line.text.trim();
            let is_dots_line = trimmed == "..." || trimmed == "♪";

            let estimated_lines = ((trimmed.chars().count() as f32 * base_font_size * 0.53)
                / max_wrap_w)
                .ceil()
                .max(1.0);
            let estimated_h = if let Some(cached) = player_state
                .cached_line_heights
                .get(idx)
                .copied()
                .filter(|height| *height > 0.0)
            {
                cached
            } else if is_dots_line {
                36.0
            } else {
                (estimated_lines * base_font_size * 1.25).max(28.0)
            };
            let estimated_rect =
                Rect::from_min_size(ui.cursor().min, Vec2::new(right_w, estimated_h));
            if !is_active && !ui.is_rect_visible(estimated_rect.expand2(Vec2::new(0.0, 120.0))) {
                ui.allocate_space(Vec2::new(right_w, estimated_h));
                ui.add_space(24.0);
                continue;
            }

            // Legibilidad reforzada: opacidad mínima ~0.38 (97/255) en líneas pasadas/futuras
            let inactive_base_a = if cont_delta < 0.0 {
                138.0
            } else if cont_delta <= 1.3 {
                128.0
            } else {
                104.0
            };
            let cine_alpha = lerp_f32((inactive_base_a * cine_presence).max(97.0), 255.0, focus);
            let manual_alpha = match (idx as isize - active_idx).unsigned_abs() {
                0 => 255.0,
                1 => 145.0,
                2 => 118.0,
                _ => 97.0,
            };
            let base_alpha = lerp_f32(cine_alpha, manual_alpha, manual_w)
                .round()
                .clamp(97.0, 255.0) as u8;

            let raw_blur = if abs_d <= 1.0 {
                (1.0 - focus) * 2.15 * scale
            } else {
                lerp_f32(
                    2.15 * scale,
                    3.10 * scale,
                    (abs_d - 1.0).clamp(0.0, 1.5) / 1.5,
                )
            };
            let blur_r = raw_blur * (1.0 - manual_w);

            let row_id = ui.make_persistent_id(("velva_cinematic_line", idx));
            let was_hov = ui
                .ctx()
                .data(|d| d.get_temp::<bool>(row_id).unwrap_or(false));

            let mut job = LayoutJob::default();
            job.halign = Align::Center;
            job.wrap.max_width = max_wrap_w;
            let font_id = VelvaTheme::bold_font_id(base_font_size);

            if is_active && focus > 0.20 {
                if let Some(words) = line.words.as_ref().filter(|w| !w.is_empty()) {
                    // Barrido líquido sílaba por sílaba / palabra por palabra
                    for (w_idx, w) in words.iter().enumerate() {
                        let w_idx_i = w_idx as isize;
                        let word_fill = if w_idx_i < frame.active_word_index {
                            1.0_f32
                        } else if w_idx_i == frame.active_word_index {
                            let u = (frame.word_progress as f32).clamp(0.0, 1.0);
                            (3.0 * u * u - 2.0 * u * u * u
                                + 0.10 * (std::f32::consts::PI * u).sin() * (vocal_energy - 0.35))
                                .clamp(0.0, 1.0)
                        } else {
                            0.0_f32
                        };
                        let unplayed_col = premul_color(inactive_chromatic_rgb, 112);
                        let sung_col = premul_color(active_peak_rgb, 255);
                        let w_col =
                            crate::media::lerp_color(unplayed_col, sung_col, word_fill * focus);
                        let needs_space = w_idx + 1 < words.len()
                            && !w.text.ends_with(' ')
                            && !words[w_idx + 1].text.starts_with(' ');
                        let token = if needs_space {
                            format!("{} ", w.text)
                        } else {
                            w.text.clone()
                        };
                        job.append(
                            &token,
                            0.0,
                            TextFormat {
                                font_id: font_id.clone(),
                                color: w_col,
                                ..Default::default()
                            },
                        );
                    }
                } else {
                    // Barrido progresivo carácter por carácter usando line_progress cuando el LRC es por línea
                    let total_chars = trimmed.chars().count().max(1);
                    let prog_chars = ((frame.line_progress as f32) * (total_chars as f32))
                        .clamp(0.0, total_chars as f32);
                    let full_lit = prog_chars.floor() as usize;
                    let partial_t = prog_chars.fract();

                    let mut byte_lit_end = 0usize;
                    let mut byte_partial_end = 0usize;
                    for (c_i, (b_i, ch)) in trimmed.char_indices().enumerate() {
                        let next_b = b_i + ch.len_utf8();
                        if c_i < full_lit {
                            byte_lit_end = next_b;
                            byte_partial_end = next_b;
                        } else if c_i == full_lit {
                            byte_partial_end = next_b;
                        }
                    }

                    let sung_col = crate::media::lerp_color(
                        premul_color(inactive_chromatic_rgb, 130),
                        premul_color(active_peak_rgb, 255),
                        focus,
                    );
                    let unsung_col = premul_color(inactive_chromatic_rgb, 125);
                    let mid_col = crate::media::lerp_color(unsung_col, sung_col, partial_t);

                    if byte_lit_end > 0 {
                        job.append(
                            &trimmed[..byte_lit_end],
                            0.0,
                            TextFormat {
                                font_id: font_id.clone(),
                                color: sung_col,
                                ..Default::default()
                            },
                        );
                    }
                    if byte_partial_end > byte_lit_end {
                        job.append(
                            &trimmed[byte_lit_end..byte_partial_end],
                            0.0,
                            TextFormat {
                                font_id: font_id.clone(),
                                color: mid_col,
                                ..Default::default()
                            },
                        );
                    }
                    if byte_partial_end < trimmed.len() {
                        job.append(
                            &trimmed[byte_partial_end..],
                            0.0,
                            TextFormat {
                                font_id,
                                color: unsung_col,
                                ..Default::default()
                            },
                        );
                    }
                }
            } else {
                let flat_alpha = if was_hov { 215 } else { base_alpha };
                job.append(
                    trimmed,
                    0.0,
                    TextFormat {
                        font_id,
                        color: premul_color(inactive_chromatic_rgb, flat_alpha),
                        ..Default::default()
                    },
                );
            }

            let galley = ui.fonts(|f| f.layout_job(job));
            let line_w = right_w;
            let line_h = if is_dots_line {
                36.0
            } else {
                galley.size().y.max(28.0)
            };
            player_state.cached_line_heights[idx] = line_h;

            let (line_rect, line_resp) =
                ui.allocate_exact_size(Vec2::new(line_w, line_h), Sense::click());

            ui.ctx().data_mut(|d| {
                d.insert_temp(row_id, line_resp.hovered());
            });

            if is_dots_line {
                let dot_prog = if is_active {
                    frame.line_progress as f32
                } else if cont_delta < 0.0 {
                    1.0
                } else {
                    0.0
                };
                let max_a = if is_active || was_hov {
                    240
                } else {
                    base_alpha
                };
                paint_animated_dots(
                    ui.painter(),
                    line_rect.center(),
                    dot_prog,
                    time,
                    if is_active {
                        active_peak_rgb
                    } else {
                        inactive_chromatic_rgb
                    },
                    max_a,
                );
                if is_active && !power_saver && !is_minimized {
                    ui.ctx().request_repaint_after(Duration::from_millis(33));
                }
            } else {
                // Elevación líquida en Y (-2.5px en la línea/sílaba activa) + transición de foco
                let active_word_lift = if is_active {
                    -2.5 * focus * (0.7 + 0.3 * (frame.word_progress as f32))
                } else {
                    0.0
                };
                let lift_y = if !power_saver && manual_w < 0.5 {
                    cont_delta.clamp(-1.5, 1.5) * 2.5 * (1.0 - focus) + active_word_lift
                } else {
                    active_word_lift
                };
                let galley_pos = Pos2::new(line_rect.center().x, line_rect.top() + lift_y);

                // Soft single-pass halo for the active lyric.
                if is_active && !power_saver && focus > 0.25 {
                    let glow_pulse = (1.0 + bass * 0.38) * focus;
                    let glow_alpha = (18.0 * glow_pulse).clamp(5.0, 24.0) as u8;
                    ui.painter().galley_with_override_text_color(
                        galley_pos + Vec2::new(0.0, 1.2),
                        galley.clone(),
                        premul_color(active_peak_rgb, glow_alpha),
                    );
                }

                if !was_hov && !power_saver && blur_r > 0.18 && focus < 0.92 {
                    let vis = (base_alpha as f32 / 96.0).clamp(0.0, 1.25);
                    let blur_mix = (1.0 - focus).clamp(0.0, 1.0);
                    let shadow_alpha = (8.0 + 14.0 * vis * blur_mix).round().clamp(8.0, 26.0) as u8;
                    ui.painter().galley_with_override_text_color(
                        galley_pos + Vec2::new(0.0, blur_r.min(1.0)),
                        galley.clone(),
                        premul_color(inactive_chromatic_rgb, shadow_alpha),
                    );
                }
                ui.painter().galley(galley_pos, galley, Color32::WHITE);
            }

            if line_resp.clicked() {
                player_state.manual_scroll_until = None;
                actions.push(PlayerAction::SeekMs(line.time_ms));
            }

            if is_active {
                let line_center_offset = line_rect.center().y - content_top;
                let has_next_line = idx + 1 < parsed.synced_lines.len();
                let anticipatory_offset = if has_next_line && frame.line_progress > 0.78 {
                    let t = (((frame.line_progress as f32) - 0.78) / (1.0 - 0.78)).clamp(0.0, 1.0);
                    let smooth = t * t * (3.0 - 2.0 * t);
                    let psi = smooth.powi(2);
                    psi * (line_h + 24.0)
                } else {
                    0.0
                };
                let desired_scroll = if pos_ms < 2500 && frame.active_line_index <= 0 {
                    0.0
                } else {
                    (line_center_offset - viewport_h * 0.50 + anticipatory_offset).max(0.0)
                };
                if player_state.last_auto_line < 0 {
                    player_state.lyrics_scroll_spring.snap(desired_scroll);
                }
                player_state.target_lyrics_scroll_y = desired_scroll;
                player_state.last_auto_line = frame.active_line_index;
                player_state.last_lyrics_viewport = viewport_vec;
                if anticipatory_offset > 0.0 && !power_saver && !is_minimized {
                    ui.ctx().request_repaint_after(Duration::from_millis(16));
                }
            }

            ui.add_space(24.0);
        }

        ui.add_space((viewport_h * 0.45).max(110.0));
    });

    if auto_scroll_paused {
        player_state.lyrics_scroll_spring.snap(out.state.offset.y);
        player_state.target_lyrics_scroll_y = out.state.offset.y;
    }
}
