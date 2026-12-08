use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Mesh, Pos2, Rect,
    Stroke, TextStyle, TextureHandle, Vec2,
};

use crate::config::{AccentTintMode, VelvaFontFamily};
use crate::icons::{paint_icon, VelvaIcon};
use crate::media::AmbientCrossfadeState;

/// Integrador de resorte amortiguado 1D equivalente a curves.interpolatingSpring de HarmonyOS.
#[derive(Debug, Clone, Copy)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Spring1D {
    pub const fn new(initial: f32, stiffness: f32, damping: f32) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            stiffness,
            damping,
        }
    }

    /// Resorte estándar de HarmonyOS: interpolatingSpring(0, 1, 240, 27)
    pub const fn harmony_smooth(initial: f32) -> Self {
        Self::new(initial, 240.0, 27.0)
    }

    /// Resorte táctil rápido de HarmonyOS: interpolatingSpring(0, 1, 300, 26)
    pub const fn harmony_snappy(initial: f32) -> Self {
        Self::new(initial, 300.0, 26.0)
    }

    pub fn snap(&mut self, target: f32) {
        self.value = target;
        self.velocity = 0.0;
    }

    /// Avanza el resorte un paso `dt` mediante solución analítica exacta O(1). Devuelve `true` si sigue en movimiento.
    pub fn step(&mut self, target: f32, dt: f32, instant: bool) -> bool {
        if instant || !self.stiffness.is_finite() || self.stiffness <= 0.0 {
            self.snap(target);
            return false;
        }
        let dt_f = if dt.is_finite() {
            dt.clamp(0.001, 0.05) as f64
        } else {
            0.016
        };
        let omega_0 = (self.stiffness as f64).sqrt();
        let damping = (self.damping as f64).max(0.0);
        let zeta = damping / (2.0 * omega_0);
        let x0 = (self.value - target) as f64;
        let v0 = self.velocity as f64;

        let (x_dt, v_dt) = if zeta < 1.0 - 1e-4 {
            let omega_d = omega_0 * (1.0 - zeta * zeta).sqrt();
            let e = (-zeta * omega_0 * dt_f).exp();
            let (sin_wt, cos_wt) = (omega_d * dt_f).sin_cos();
            let x = e * (x0 * cos_wt + ((v0 + zeta * omega_0 * x0) / omega_d) * sin_wt);
            let v = e
                * (v0 * cos_wt
                    - ((omega_0 * omega_0 * x0 + zeta * omega_0 * v0) / omega_d) * sin_wt);
            (x, v)
        } else if (zeta - 1.0).abs() <= 1e-4 {
            let e = (-omega_0 * dt_f).exp();
            let x = e * (x0 + (v0 + omega_0 * x0) * dt_f);
            let v = e * (v0 - (v0 + omega_0 * x0) * omega_0 * dt_f);
            (x, v)
        } else {
            let gamma = omega_0 * (zeta * zeta - 1.0).sqrt();
            let r1 = -zeta * omega_0 + gamma;
            let r2 = -zeta * omega_0 - gamma;
            let c2 = (v0 - r1 * x0) / (r2 - r1);
            let c1 = x0 - c2;
            let e1 = (r1 * dt_f).exp();
            let e2 = (r2 * dt_f).exp();
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        };

        self.value = target + x_dt as f32;
        self.velocity = v_dt as f32;
        if (target - self.value).abs() < 0.0015 && self.velocity.abs() < 0.01 {
            self.value = target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

pub struct VelvaTheme;

#[allow(dead_code)]
impl VelvaTheme {
    // Paleta oficial exacta de LinerTheme.ets (HarmonyOS)
    pub const BG_BASE: Color32 = Color32::from_rgb(0x07, 0x07, 0x0B);
    pub const BG_ELEVATED: Color32 = Color32::from_rgb(0x0E, 0x0E, 0x12);
    pub const BG_SURFACE: Color32 = Color32::from_rgb(0x14, 0x14, 0x18);

    // Superficies dark-glass (premultiplied alpha exacto)
    pub const GLASS_BG: Color32 = Color32::from_rgba_premultiplied(13, 13, 17, 238);
    pub const GLASS_SIDEBAR: Color32 = Color32::from_rgba_premultiplied(11, 11, 14, 198);
    pub const GLASS_SIDEBAR_SOLID: Color32 = Color32::from_rgba_premultiplied(12, 12, 16, 246);
    pub const GLASS_DOCK: Color32 = Color32::from_rgba_premultiplied(15, 15, 19, 214);
    pub const GLASS_DOCK_SOLID: Color32 = Color32::from_rgba_premultiplied(17, 17, 21, 246);
    pub const GLASS_SURFACE: Color32 = Color32::from_rgba_premultiplied(15, 15, 15, 15); // rgba(255,255,255,0.06)
    pub const GLASS_HERO: Color32 = Color32::from_rgba_premultiplied(23, 23, 23, 23); // rgba(255,255,255,0.09)
    pub const PANEL_LIST_BG: Color32 = Color32::from_rgba_premultiplied(10, 10, 10, 10); // rgba(255,255,255,0.04)
    pub const PANEL_LIST_BORDER: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20); // rgba(255,255,255,0.08)

    pub const FILL_SUBTLE: Color32 = Color32::from_rgba_premultiplied(10, 10, 10, 10);
    pub const FILL_DEFAULT: Color32 = Color32::from_rgba_premultiplied(20, 20, 20, 20); // 0.08
    pub const FILL_HOVER: Color32 = Color32::from_rgba_premultiplied(26, 26, 26, 26); // 0.10
    pub const FILL_ACTIVE: Color32 = Color32::from_rgba_premultiplied(31, 31, 31, 31); // 0.12
    pub const GLASS_BORDER: Color32 = Color32::from_rgba_premultiplied(26, 26, 26, 26); // 0.10
    pub const GLASS_BORDER_STRONG: Color32 = Color32::from_rgba_premultiplied(36, 36, 36, 36); // 0.14

    // Acentos y estados
    pub const ACCENT_PRIMARY: Color32 = Color32::WHITE;
    pub const ACCENT_ON_PRIMARY: Color32 = Color32::BLACK;
    pub const HEART_ACTIVE: Color32 = Color32::from_rgb(0xFF, 0x3B, 0x5C);
    pub const ERROR_TEXT: Color32 = Color32::from_rgb(0xFF, 0x5A, 0x5A);

    // Tipografía
    pub const TEXT_PRIMARY: Color32 = Color32::WHITE;
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgba_premultiplied(179, 179, 179, 179); // 0.70
    pub const TEXT_MUTED: Color32 = Color32::from_rgba_premultiplied(115, 115, 115, 115); // 0.45

    // Letras sincronizadas idénticas a SyncedLyricsCanvas.ets
    pub const LYRICS_ACTIVE: Color32 = Color32::WHITE;
    pub const LYRICS_PASSED: Color32 = Color32::from_rgba_premultiplied(184, 184, 184, 184); // 0.72
    pub const LYRICS_INACTIVE: Color32 = Color32::from_rgba_premultiplied(66, 66, 66, 66); // 0.26

    pub const RADIUS_CARD: f32 = 16.0;
    pub const RADIUS_ROW: f32 = 12.0;
    pub const RADIUS_PILL: f32 = 999.0;

    pub fn bold_font_id(size: f32) -> FontId {
        FontId::new(size, FontFamily::Name(Arc::from("velva_bold")))
    }

    #[inline]
    pub const fn white_alpha(a: u8) -> Color32 {
        Color32::from_rgba_premultiplied(a, a, a, a)
    }

    /// Devuelve una versión viva y luminosa del color dominante de la carátula para barras, sliders y brillo de letras.
    pub fn vibrant_accent_color(c: Color32) -> Color32 {
        let r = c.r() as f32;
        let g = c.g() as f32;
        let b = c.b() as f32;
        let max_c = r.max(g).max(b).max(1.0);
        let min_c = r.min(g).min(b);
        let gray = 0.299 * r + 0.587 * g + 0.114 * b;
        let sat_boost = if (max_c - min_c) < 35.0 { 1.85 } else { 1.45 };
        let mut nr = gray + (r - gray) * sat_boost;
        let mut ng = gray + (g - gray) * sat_boost;
        let mut nb = gray + (b - gray) * sat_boost;
        let peak = nr.max(ng).max(nb).max(1.0);
        let target_peak = peak.max(215.0);
        let scale = target_peak / peak;
        nr = (nr * scale + 18.0).clamp(55.0, 255.0);
        ng = (ng * scale + 18.0).clamp(55.0, 255.0);
        nb = (nb * scale + 18.0).clamp(55.0, 255.0);
        Color32::from_rgb(nr as u8, ng as u8, nb as u8)
    }

    fn install_differentiated_fonts(ctx: &egui::Context, font_family: VelvaFontFamily) {
        let (font_name, candidate_paths, bold_name, bold_candidate_paths) = match font_family {
            VelvaFontFamily::SystemSans => (
                "velva_system_sans",
                vec![
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                    "/usr/share/fonts/opentype/cantarell/Cantarell-VF.otf",
                    "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
                ],
                "velva_system_sans_bold",
                vec![
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                    "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
                    "/usr/share/fonts/opentype/urw-base35/NimbusSans-Bold.otf",
                    "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
                ],
            ),
            VelvaFontFamily::CleanInter => (
                "velva_clean_inter",
                vec![
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                    "/usr/share/fonts/opentype/urw-base35/NimbusSans-Regular.otf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                ],
                "velva_clean_inter_bold",
                vec![
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                    "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
                    "/usr/share/fonts/opentype/urw-base35/NimbusSans-Bold.otf",
                    "/usr/share/fonts/truetype/ubuntu/Ubuntu-B.ttf",
                ],
            ),
            VelvaFontFamily::RoundedSoft => (
                "velva_rounded_soft",
                vec![
                    "/usr/share/fonts/truetype/quicksand/Quicksand-Medium.ttf",
                    "/usr/share/fonts/truetype/quicksand/Quicksand-Regular.ttf",
                    "/usr/share/fonts/opentype/cantarell/Cantarell-VF.otf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                ],
                "velva_rounded_soft_bold",
                vec![
                    "/usr/share/fonts/truetype/quicksand/Quicksand-Bold.ttf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                ],
            ),
            VelvaFontFamily::Monospace => (
                "velva_monospace",
                vec![
                    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
                    "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
                    "/usr/share/fonts/truetype/noto/NotoMono-Regular.ttf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
                ],
                "velva_monospace_bold",
                vec![
                    "/usr/share/fonts/truetype/liberation/LiberationMono-Bold.ttf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
                ],
            ),
        };

        for path in candidate_paths {
            if let Ok(bytes) = std::fs::read(path) {
                let mut fonts = FontDefinitions::default();
                fonts
                    .font_data
                    .insert(font_name.to_owned(), Arc::new(FontData::from_owned(bytes)));
                let target_family = if font_family == VelvaFontFamily::Monospace {
                    FontFamily::Monospace
                } else {
                    FontFamily::Proportional
                };
                if let Some(vec) = fonts.families.get_mut(&target_family) {
                    vec.insert(0, font_name.to_owned());
                }

                let mut bold_loaded = false;
                for bpath in &bold_candidate_paths {
                    if let Ok(bbytes) = std::fs::read(bpath) {
                        fonts
                            .font_data
                            .insert(bold_name.to_owned(), Arc::new(FontData::from_owned(bbytes)));
                        bold_loaded = true;
                        break;
                    }
                }
                let bold_family_list = if bold_loaded {
                    vec![bold_name.to_owned(), font_name.to_owned()]
                } else {
                    vec![font_name.to_owned()]
                };
                fonts
                    .families
                    .insert(FontFamily::Name(Arc::from("velva_bold")), bold_family_list);

                ctx.set_fonts(fonts);
                break;
            }
        }
    }

    pub fn apply(ctx: &egui::Context, font_family: VelvaFontFamily, ui_scale: f32) {
        Self::install_differentiated_fonts(ctx, font_family);

        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = Color32::TRANSPARENT;
        visuals.window_fill = Self::BG_ELEVATED;
        visuals.faint_bg_color = Self::BG_ELEVATED;
        visuals.extreme_bg_color = Color32::from_rgb(0x0B, 0x0B, 0x0F);
        visuals.widgets.noninteractive.bg_fill = Self::BG_SURFACE;
        visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, Self::TEXT_PRIMARY);
        visuals.widgets.inactive.bg_fill = Self::FILL_DEFAULT;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Self::GLASS_BORDER);
        visuals.widgets.inactive.corner_radius = CornerRadius::same(12);
        visuals.widgets.hovered.bg_fill = Self::FILL_HOVER;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Self::GLASS_BORDER_STRONG);
        visuals.widgets.hovered.corner_radius = CornerRadius::same(12);
        visuals.widgets.active.bg_fill = Self::GLASS_HERO;
        visuals.widgets.active.corner_radius = CornerRadius::same(12);
        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 42);
        visuals.window_corner_radius = CornerRadius::same(18);
        ctx.set_visuals(visuals);

        let scale = ui_scale.clamp(0.90, 1.15);
        let family = match font_family {
            VelvaFontFamily::Monospace => FontFamily::Monospace,
            VelvaFontFamily::SystemSans
            | VelvaFontFamily::CleanInter
            | VelvaFontFamily::RoundedSoft => FontFamily::Proportional,
        };
        let extra = match font_family {
            VelvaFontFamily::CleanInter => 0.98,
            VelvaFontFamily::RoundedSoft => 1.04,
            _ => 1.0,
        };
        let s = scale * extra;

        ctx.style_mut(|style| {
            style.visuals.slider_trailing_fill = true;
            style.spacing.button_padding = Vec2::new(11.0, 5.0);
            style.spacing.scroll = egui::style::ScrollStyle::floating();
            style.spacing.scroll.bar_width = 4.0;
            style.spacing.scroll.floating_width = 4.0;
            style
                .text_styles
                .insert(TextStyle::Small, FontId::new(13.0 * s, family.clone()));
            style
                .text_styles
                .insert(TextStyle::Body, FontId::new(15.5 * s, family.clone()));
            style
                .text_styles
                .insert(TextStyle::Button, FontId::new(15.5 * s, family.clone()));
            style
                .text_styles
                .insert(TextStyle::Heading, FontId::new(22.5 * s, family.clone()));
            style.text_styles.insert(
                TextStyle::Monospace,
                FontId::new(13.0 * s, FontFamily::Monospace),
            );
        });
    }

    pub fn glass_frame() -> egui::Frame {
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(8, 10, 16, 184))
            .stroke(Stroke::new(1.0_f32, Self::GLASS_BORDER))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(egui::Margin::same(16))
    }

    /// Panel de lista transparente para que las filas floten sobre el fondo ambiental.
    pub fn list_panel_frame() -> egui::Frame {
        egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(16))
            .inner_margin(egui::Margin::ZERO)
    }

    pub fn elevated_modal_frame() -> egui::Frame {
        egui::Frame::new()
            .fill(Self::GLASS_BG)
            .stroke(Stroke::new(1.0_f32, Self::GLASS_BORDER_STRONG))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(egui::Margin::same(20))
    }

    /// Fondo dinámico para los 5 temas: Dynamic, AutoSky (24h), StarryNight (Noche fija), PureBlack (OLED) y Vibrant.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_ambient_background(
        painter: &egui::Painter,
        rect: Rect,
        ambient: &AmbientCrossfadeState,
        subtle: bool,
        power_saver: bool,
        blur_intensity: f32,
        accent_mode: AccentTintMode,
        time: f64,
        spectrum: (f32, f32, f32),
        pointer_norm: Vec2,
    ) {
        let p = painter.with_clip_rect(rect);

        if accent_mode == AccentTintMode::PureBlack {
            paint_vertical_gradient(
                &p,
                rect,
                Color32::from_rgb(0x04, 0x04, 0x06),
                Color32::BLACK,
                0.0,
            );
            return;
        }

        if matches!(
            accent_mode,
            AccentTintMode::StarryNight | AccentTintMode::AutoSky
        ) {
            paint_sky_background(
                &p,
                rect,
                subtle,
                power_saver,
                time,
                accent_mode == AccentTintMode::AutoSky,
                spectrum,
                pointer_norm,
            );
            return;
        }

        p.rect_filled(rect, 0.0, Self::BG_BASE);

        if power_saver {
            return;
        }

        // Dynamic and Vibrant show the cover itself through a softened glass layer.
        let intensity = blur_intensity.clamp(0.20, 1.50);
        let layer_opacity = if subtle {
            (0.82 * intensity).clamp(0.35, 0.94)
        } else {
            (0.92 * intensity).clamp(0.45, 0.98)
        };
        let progress = ambient.progress(power_saver);
        let expanded_rect = rect.expand(rect.width().max(rect.height()) * 0.015);

        if progress < 1.0 {
            if let Some(prev) = &ambient.prev_blur {
                let alpha = ((1.0 - progress) * layer_opacity * 255.0).round() as u8;
                if alpha > 0 {
                    let uv = cover_uv_rect(prev.size_vec2(), expanded_rect.size());
                    p.image(
                        prev.id(),
                        expanded_rect,
                        uv,
                        Color32::from_white_alpha(alpha),
                    );
                }
            }
        }
        if let Some(curr) = &ambient.curr_blur {
            let alpha = (progress * layer_opacity * 255.0).round() as u8;
            if alpha > 0 {
                let uv = cover_uv_rect(curr.size_vec2(), expanded_rect.size());
                p.image(
                    curr.id(),
                    expanded_rect,
                    uv,
                    Color32::from_white_alpha(alpha),
                );
            }
        }

        p.rect_filled(
            rect,
            0.0,
            Color32::from_rgba_unmultiplied(6, 8, 12, if subtle { 64 } else { 36 }),
        );
    }

    /// Máscara de desvanecimiento vertical superior/inferior: no-op para no pintar franjas negras
    pub fn paint_vertical_fade_mask(
        _painter: &egui::Painter,
        _rect: Rect,
        _top_fade_px: f32,
        _bottom_fade_px: f32,
        _edge_color: Color32,
    ) {
    }

    /// Carátula estilo LinerCoverArt.ets con borde interno 0.8px y sombra elevada opcional.
    pub fn paint_cover_art(
        ui: &egui::Ui,
        rect: Rect,
        radius: f32,
        texture: Option<&TextureHandle>,
        elevated_shadow: bool,
        overlay_playing: Option<bool>,
    ) {
        let painter = ui.painter();
        let clamped_r = radius.clamp(0.0, (rect.width().min(rect.height()) * 0.5).min(255.0)) as u8;

        if elevated_shadow {
            for (expand, dy, alpha) in [(12.0, 10.0, 28u8), (6.0, 7.0, 48u8), (2.0, 4.0, 62u8)] {
                let sh_r = rect.expand(expand).translate(Vec2::new(0.0, dy));
                painter.rect_filled(
                    sh_r,
                    CornerRadius::same(clamped_r.saturating_add(expand as u8 / 2)),
                    Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
                );
            }
        }

        if let Some(tex) = texture {
            let uv = cover_uv_rect(tex.size_vec2(), rect.size());
            egui::Image::from_texture((tex.id(), rect.size()))
                .uv(uv)
                .corner_radius(CornerRadius::same(clamped_r))
                .paint_at(ui, rect);
            painter.rect_stroke(
                rect,
                clamped_r,
                Stroke::new(0.9_f32, Self::GLASS_BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
        } else {
            paint_vertical_gradient(
                painter,
                rect,
                Self::BG_SURFACE,
                Self::BG_ELEVATED,
                clamped_r as f32,
            );
            painter.rect_stroke(
                rect,
                clamped_r,
                Stroke::new(1.0_f32, Self::GLASS_BORDER),
                egui::StrokeKind::Inside,
            );
            paint_icon(
                painter,
                rect.center(),
                (rect.width() * 0.42).clamp(14.0, 44.0),
                VelvaIcon::Library,
                Self::TEXT_MUTED,
            );
        }

        if let Some(is_playing) = overlay_playing {
            painter.rect_filled(
                rect,
                clamped_r,
                Color32::from_rgba_unmultiplied(0, 0, 0, 118),
            );
            paint_icon(
                painter,
                rect.center(),
                (rect.width() * 0.36).clamp(13.0, 22.0),
                if is_playing {
                    VelvaIcon::Pause
                } else {
                    VelvaIcon::Play
                },
                Color32::WHITE,
            );
        }
    }

    pub fn paint_rounded_texture(ui: &egui::Ui, rect: Rect, radius: u8, texture: &TextureHandle) {
        let uv = cover_uv_rect(texture.size_vec2(), rect.size());
        egui::Image::from_texture((texture.id(), rect.size()))
            .uv(uv)
            .corner_radius(CornerRadius::same(radius))
            .paint_at(ui, rect);
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(0.8_f32, Self::GLASS_BORDER_STRONG),
            egui::StrokeKind::Inside,
        );
    }

    /// Tarjeta cuadrada MIX 1..5 exacta de Index.ets (carátula + degradado 45° + borde blanco si está activa).
    pub fn paint_mix_card(
        ui: &egui::Ui,
        rect: Rect,
        tint: Color32,
        cover_tex: Option<&TextureHandle>,
        radius: f32,
        active: bool,
        hovered: bool,
    ) {
        let clamped_r = radius.clamp(0.0, (rect.width().min(rect.height()) * 0.5).min(255.0));
        let painter = ui.painter();

        if let Some(tex) = cover_tex {
            let uv = cover_uv_rect(tex.size_vec2(), rect.size());
            egui::Image::from_texture((tex.id(), rect.size()))
                .uv(uv)
                .corner_radius(CornerRadius::same(clamped_r as u8))
                .paint_at(ui, rect);
        } else {
            paint_vertical_gradient(
                painter,
                rect,
                Self::BG_SURFACE,
                Self::BG_ELEVATED,
                clamped_r,
            );
        }

        // Degradado diagonal 45° idéntico a HarmonyOS buildMixCard
        let tl = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 158);
        let tr = Color32::from_rgba_unmultiplied(tint.r() / 2, tint.g() / 2, tint.b() / 2, 76);
        let bl = Color32::from_rgba_unmultiplied(0, 0, 0, 72);
        let br = Color32::from_rgba_unmultiplied(0, 0, 0, 110);
        paint_rounded_gradient_rect(painter, rect, clamped_r, tl, tr, br, bl);

        let border = if active {
            Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 210))
        } else if hovered {
            Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 110))
        } else {
            Stroke::new(0.8_f32, Self::GLASS_BORDER_STRONG)
        };
        painter.rect_stroke(rect, clamped_r as u8, border, egui::StrokeKind::Inside);
    }

    /// Hero card "My Wave" con silueta nítida de carátula y velo uniforme de cristal.
    pub fn paint_hero_banner(
        ui: &egui::Ui,
        rect: Rect,
        frosted_cover_tex: Option<&TextureHandle>,
        _dom_color: Color32,
        radius: f32,
    ) {
        let clamped_r = radius.clamp(0.0, (rect.width().min(rect.height()) * 0.5).min(255.0));
        let painter = ui.painter();

        painter.rect_filled(
            rect,
            CornerRadius::same(clamped_r as u8),
            Self::GLASS_SURFACE,
        );

        if let Some(tex) = frosted_cover_tex {
            let uv = cover_uv_rect(tex.size_vec2(), rect.size());
            egui::Image::from_texture((tex.id(), rect.size()))
                .uv(uv)
                .corner_radius(CornerRadius::same(clamped_r as u8))
                .tint(Color32::from_white_alpha(195))
                .paint_at(ui, rect);
        }

        painter.rect_filled(
            rect,
            CornerRadius::same(clamped_r as u8),
            Color32::from_rgba_unmultiplied(8, 10, 14, 68),
        );

        painter.rect_stroke(
            rect,
            clamped_r as u8,
            Stroke::new(1.0_f32, Self::GLASS_BORDER),
            egui::StrokeKind::Inside,
        );
    }
}

pub fn cover_uv_rect(tex_size: Vec2, target_size: Vec2) -> Rect {
    if tex_size.x <= 0.0 || tex_size.y <= 0.0 || target_size.x <= 0.0 || target_size.y <= 0.0 {
        return Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    }
    let tex_aspect = tex_size.x / tex_size.y;
    let target_aspect = target_size.x / target_size.y;
    if (tex_aspect - target_aspect).abs() < 0.002 {
        return Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    }
    if tex_aspect > target_aspect {
        let u_span = target_aspect / tex_aspect;
        let u_pad = (1.0 - u_span) * 0.5;
        Rect::from_min_max(Pos2::new(u_pad, 0.0), Pos2::new(1.0 - u_pad, 1.0))
    } else {
        let v_span = tex_aspect / target_aspect;
        let v_pad = (1.0 - v_span) * 0.5;
        Rect::from_min_max(Pos2::new(0.0, v_pad), Pos2::new(1.0, 1.0 - v_pad))
    }
}

pub fn paint_feathered_rounded_rect(
    painter: &egui::Painter,
    rect: Rect,
    base_radius: f32,
    feather_px: f32,
    color: Color32,
    total_opacity: f32,
) {
    let max_expand = feather_px.clamp(0.0, 7.0);
    for i in 0..2 {
        let falloff = 1.0 - i as f32 * 0.5;
        let expand = max_expand * falloff;
        let a = (total_opacity * falloff * 14.0).round().clamp(0.0, 14.0) as u8;
        if a == 0 {
            continue;
        }
        let r_col = ((color.r() as u16 * a as u16) / 255) as u8;
        let g_col = ((color.g() as u16 * a as u16) / 255) as u8;
        let b_col = ((color.b() as u16 * a as u16) / 255) as u8;
        let rad = (base_radius + expand * 0.55).clamp(0.0, 255.0) as u8;
        painter.rect_filled(
            rect.expand(expand),
            CornerRadius::same(rad),
            Color32::from_rgba_premultiplied(r_col, g_col, b_col, a),
        );
    }
}

pub fn paint_rounded_gradient_rect(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    tl: Color32,
    tr: Color32,
    br: Color32,
    bl: Color32,
) {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    if r <= 0.5 {
        let mut mesh = Mesh::default();
        mesh.colored_vertex(rect.left_top(), tl);
        mesh.colored_vertex(rect.right_top(), tr);
        mesh.colored_vertex(rect.right_bottom(), br);
        mesh.colored_vertex(rect.left_bottom(), bl);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(mesh);
        return;
    }

    let sample_color = |pos: Pos2| -> Color32 {
        let u = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        let v = ((pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        let top = lerp_c(tl, tr, u);
        let bot = lerp_c(bl, br, u);
        lerp_c(top, bot, v)
    };

    let mut mesh = Mesh::default();
    let center = rect.center();
    mesh.colored_vertex(center, sample_color(center));

    let segs = 6usize;
    let corners = [
        (
            Pos2::new(rect.right() - r, rect.top() + r),
            -std::f32::consts::FRAC_PI_2,
            0.0,
        ),
        (
            Pos2::new(rect.right() - r, rect.bottom() - r),
            0.0,
            std::f32::consts::FRAC_PI_2,
        ),
        (
            Pos2::new(rect.left() + r, rect.bottom() - r),
            std::f32::consts::FRAC_PI_2,
            std::f32::consts::PI,
        ),
        (
            Pos2::new(rect.left() + r, rect.top() + r),
            std::f32::consts::PI,
            3.0 * std::f32::consts::FRAC_PI_2,
        ),
    ];

    let mut perimeter = Vec::with_capacity(corners.len() * (segs + 1));
    for (c_center, a0, a1) in corners {
        for i in 0..=segs {
            let a = a0 + (a1 - a0) * (i as f32 / segs as f32);
            perimeter.push(Pos2::new(
                c_center.x + r * a.cos(),
                c_center.y + r * a.sin(),
            ));
        }
    }

    let count = perimeter.len();
    for pt in &perimeter {
        mesh.colored_vertex(*pt, sample_color(*pt));
    }
    for i in 0..count {
        let next = (i + 1) % count;
        mesh.add_triangle(0, (i + 1) as u32, (next + 1) as u32);
    }
    painter.add(mesh);
}

fn lerp_c(a: Color32, b: Color32, t: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
        (a.a() as f32 + (b.a() as f32 - a.a() as f32) * t) as u8,
    )
}

fn paint_vertical_gradient(
    painter: &egui::Painter,
    rect: Rect,
    top: Color32,
    bottom: Color32,
    radius: f32,
) {
    paint_rounded_gradient_rect(painter, rect, radius, top, top, bottom, bottom);
}

fn paint_vertical_scrim(painter: &egui::Painter, rect: Rect, subtle: bool) {
    let y0 = rect.top();
    let y1 = rect.top() + rect.height() * 0.50;
    let y2 = rect.bottom();
    let c0 = Color32::from_rgba_unmultiplied(0, 0, 0, 18);
    let c1 = Color32::from_rgba_unmultiplied(0, 0, 0, if subtle { 54 } else { 42 });
    let c2 = Color32::from_rgba_unmultiplied(0, 0, 0, if subtle { 96 } else { 78 });

    let mut mesh = Mesh::default();
    mesh.colored_vertex(Pos2::new(rect.left(), y0), c0);
    mesh.colored_vertex(Pos2::new(rect.right(), y0), c0);
    mesh.colored_vertex(Pos2::new(rect.left(), y1), c1);
    mesh.colored_vertex(Pos2::new(rect.right(), y1), c1);
    mesh.colored_vertex(Pos2::new(rect.left(), y2), c2);
    mesh.colored_vertex(Pos2::new(rect.right(), y2), c2);

    for band in 0..2u32 {
        let b = band * 2;
        mesh.add_triangle(b, b + 1, b + 3);
        mesh.add_triangle(b, b + 3, b + 2);
    }

    painter.add(mesh);
}

pub fn paint_radial_glow(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    color: Color32,
    opacity: f32,
) {
    let steps = 28usize;
    let mid_r = radius * 0.48;
    let center_alpha = (opacity * 255.0).round().clamp(0.0, 255.0) as u8;
    let mid_alpha = (opacity * 0.40 * 255.0).round().clamp(0.0, 255.0) as u8;
    let c_center = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), center_alpha);
    let c_mid = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), mid_alpha);
    let c_edge = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 0);

    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, c_center);
    for i in 0..=steps {
        let angle = (i as f32 / steps as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(
            Pos2::new(
                center.x + mid_r * angle.cos(),
                center.y + mid_r * angle.sin(),
            ),
            c_mid,
        );
    }
    for i in 0..=steps {
        let angle = (i as f32 / steps as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(
            Pos2::new(
                center.x + radius * angle.cos(),
                center.y + radius * angle.sin(),
            ),
            c_edge,
        );
    }
    let ring_stride = (steps + 1) as u32;
    for i in 0..steps as u32 {
        mesh.add_triangle(0, 1 + i, 2 + i);
        let m0 = 1 + i;
        let m1 = 2 + i;
        let o0 = 1 + ring_stride + i;
        let o1 = 2 + ring_stride + i;
        mesh.add_triangle(m0, o0, o1);
        mesh.add_triangle(m0, o1, m1);
    }
    painter.add(mesh);
}

/// PRNG SplitMix64 criptográficamente bien distribuido (CERO líneas diagonales).
#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E3779B97F4A7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

#[inline]
fn rand_f32(seed: u64, salt: u64) -> f32 {
    let h = splitmix64(seed ^ salt.wrapping_mul(0x517CC1B727220A95));
    ((h >> 40) as u32 as f32) / 16777215.0
}

const REAL_CONSTELLATION_STARS: &[(f32, f32, f32, [u8; 3])] = &[
    // Orion
    (5.9195, 7.4071, 0.50, [255, 190, 145]),  // Betelgeuse
    (5.2423, -8.2016, 0.13, [175, 205, 255]), // Rigel
    (5.4189, 6.3497, 1.64, [190, 215, 255]),  // Bellatrix
    (5.6793, -1.9426, 1.77, [205, 225, 255]), // Alnitak
    (5.6036, -1.2019, 1.69, [205, 225, 255]), // Alnilam
    (5.5334, -0.2991, 2.23, [205, 225, 255]), // Mintaka
    (5.7959, -9.6696, 2.06, [200, 220, 255]), // Saiph
    // Ursa Major
    (11.0621, 61.7508, 1.79, [220, 230, 255]), // Dubhe
    (11.0307, 56.3824, 2.37, [220, 230, 255]), // Merak
    (11.8972, 53.6948, 2.44, [220, 230, 255]), // Phecda
    (12.2571, 57.0326, 3.31, [220, 230, 255]), // Megrez
    (12.9005, 55.9598, 1.77, [220, 230, 255]), // Alioth
    (13.3987, 54.9254, 2.23, [220, 230, 255]), // Mizar
    (13.7923, 49.3133, 1.86, [220, 230, 255]), // Alkaid
    // Cassiopeia
    (0.1528, 59.1498, 2.27, [220, 230, 255]), // Caph
    (0.6751, 56.5373, 2.24, [220, 230, 255]), // Schedar
    (0.9451, 60.7167, 2.47, [220, 230, 255]), // Gamma Cassiopeiae
    (1.4303, 60.2353, 2.68, [220, 230, 255]), // Ruchbah
    (1.9066, 63.6700, 3.37, [220, 230, 255]), // Segin
    // Crux
    (12.4433, -63.0991, 0.76, [205, 225, 255]), // Acrux
    (12.7953, -59.6888, 1.25, [205, 225, 255]), // Mimosa
    (12.5194, -57.1132, 1.63, [255, 220, 190]), // Gacrux
    (12.2524, -58.7489, 2.79, [205, 225, 255]), // Delta Crucis
    // Scorpius
    (16.0056, -22.6217, 2.32, [205, 225, 255]), // Dschubba
    (16.0906, -19.8054, 2.62, [205, 225, 255]), // Acrab
    (16.4901, -26.4320, 1.06, [255, 190, 145]), // Antares
    (17.5601, -37.1038, 1.62, [205, 225, 255]), // Shaula
    (17.6219, -42.9978, 1.86, [205, 225, 255]), // Sargas
    (17.5127, -37.2958, 2.70, [205, 225, 255]), // Lesath
    // Cygnus
    (20.6905, 45.2803, 1.25, [220, 230, 255]), // Deneb
    (20.3705, 40.2567, 2.20, [220, 230, 255]), // Sadr
    (20.7702, 33.9703, 2.46, [220, 230, 255]), // Gienah
    (19.7496, 45.1308, 2.87, [220, 230, 255]), // Delta Cygni
    (19.5120, 27.9597, 3.08, [255, 225, 190]), // Albireo
    // Lyra
    (18.6156, 38.7837, 0.03, [205, 225, 255]), // Vega
    (18.8347, 33.3627, 3.52, [220, 230, 255]), // Sheliak
    (18.9824, 32.6896, 3.24, [220, 230, 255]), // Sulafat
    // Taurus
    (4.5987, 16.5093, 0.85, [255, 205, 160]), // Aldebaran
    (5.4382, 28.6075, 1.65, [220, 230, 255]), // Elnath
    (3.7914, 24.1051, 2.87, [220, 230, 255]), // Alcyone
    (3.8194, 24.0533, 3.63, [220, 230, 255]), // Atlas
    (3.7479, 24.1133, 3.70, [220, 230, 255]), // Electra
    (3.7638, 24.3678, 3.87, [220, 230, 255]), // Maia
];

const REAL_CONSTELLATION_LINES: &[(usize, usize)] = &[
    (0, 2),
    (2, 5),
    (5, 4),
    (4, 3),
    (3, 5),
    (0, 6),
    (6, 1),
    (1, 2),
    (7, 8),
    (8, 9),
    (9, 10),
    (10, 7),
    (10, 11),
    (11, 12),
    (12, 13),
    (14, 15),
    (15, 16),
    (16, 17),
    (17, 18),
    (19, 20),
    (20, 21),
    (21, 22),
    (22, 19),
    (23, 24),
    (24, 25),
    (25, 23),
    (25, 26),
    (26, 28),
    (28, 27),
    (29, 30),
    (30, 31),
    (30, 32),
    (30, 33),
    (34, 35),
    (35, 36),
    (36, 34),
    (37, 38),
    (37, 39),
    (39, 40),
    (40, 41),
    (41, 42),
];

/// Convierte coordenadas ecuatoriales reales (RA en horas, Dec en grados) a pantalla
/// mediante refracción atmosférica de Bennett y proyección estereográfica conforme cenital.
fn project_celestial_to_screen(
    ra_hours: f32,
    dec_deg: f32,
    lst_deg: f32,
    lat_deg: f32,
    rect: Rect,
) -> Option<(Pos2, f32)> {
    let ha_rad = (lst_deg - ra_hours * 15.0).to_radians();
    let dec_rad = dec_deg.to_radians();
    let lat_rad = lat_deg.to_radians();

    let sin_alt = dec_rad.sin() * lat_rad.sin() + dec_rad.cos() * lat_rad.cos() * ha_rad.cos();
    let alt_rad = sin_alt.clamp(-1.0, 1.0).asin();
    if alt_rad < -0.12 {
        return None;
    }

    // Refracción atmosférica de Bennett (en minutos de arco, para altitudes positivas/cercanas al horizonte)
    let alt_deg = alt_rad.to_degrees();
    let r_arcmin = if alt_deg >= -1.0 {
        let arg_deg = alt_deg + 7.31 / (alt_deg + 4.4);
        (1.0 / arg_deg.to_radians().tan()).max(0.0)
    } else {
        // Suavizado hasta 0 por debajo de -1° para evitar la singularidad en -4.4°
        let arg_m1 = -1.0_f32 + 7.31 / (-1.0_f32 + 4.4);
        let r_m1 = (1.0 / arg_m1.to_radians().tan()).max(0.0);
        let t = ((alt_rad + 0.12) / ((-1.0_f32).to_radians() + 0.12)).clamp(0.0, 1.0);
        r_m1 * t
    };
    let a_app_deg = (alt_deg + r_arcmin / 60.0).min(90.0);
    let a_app_rad = a_app_deg.to_radians();

    let cos_alt = alt_rad.cos().max(0.001);
    let sin_az = -ha_rad.sin() * dec_rad.cos() / cos_alt;
    let cos_az = (dec_rad.sin() - lat_rad.sin() * sin_alt) / (lat_rad.cos().max(0.001) * cos_alt);
    let az_rad = sin_az.atan2(cos_az);

    // Proyección estereográfica conforme cenital: d_z = tan((FRAC_PI_2 - a_app_rad) / 2.0)
    let d_z = ((std::f32::consts::FRAC_PI_2 - a_app_rad) * 0.5)
        .tan()
        .clamp(0.0, 1.15);
    let sky_radius = rect.width().min(rect.height()) * 0.52;
    let cx = rect.center().x + az_rad.sin() * d_z * sky_radius;
    let cy = rect.center().y - az_rad.cos() * d_z * sky_radius;
    let horizon_fade = ((a_app_rad + 0.12) / 0.32).clamp(0.0, 1.0);
    Some((Pos2::new(cx, cy), horizon_fade))
}

fn cached_sky_clock() -> (
    chrono::DateTime<chrono::Local>,
    chrono::DateTime<chrono::Utc>,
) {
    static CLOCK: OnceLock<
        Mutex<(
            Instant,
            chrono::DateTime<chrono::Local>,
            chrono::DateTime<chrono::Utc>,
        )>,
    > = OnceLock::new();
    let clock = CLOCK
        .get_or_init(|| Mutex::new((Instant::now(), chrono::Local::now(), chrono::Utc::now())));
    let mut cached = clock.lock().unwrap_or_else(|err| err.into_inner());
    if cached.0.elapsed() >= Duration::from_secs(60) {
        cached.0 = Instant::now();
        cached.1 = chrono::Local::now();
        cached.2 = chrono::Utc::now();
    }
    (cached.1.clone(), cached.2.clone())
}

#[allow(clippy::too_many_arguments)]
fn paint_sky_background(
    painter: &egui::Painter,
    rect: Rect,
    subtle: bool,
    power_saver: bool,
    time: f64,
    auto_24h: bool,
    spectrum: (f32, f32, f32),
    pointer_norm: Vec2,
) {
    use chrono::{Datelike, Timelike};
    let (now_local, utc) = cached_sky_clock();
    let (bass, _mid, high) = if power_saver {
        (0.0, 0.0, 0.0)
    } else {
        spectrum
    };
    let w = rect.width().max(1.0);
    let h = rect.height().max(1.0);
    let t = if power_saver { 0.0 } else { time as f32 };

    // Fase del cielo:
    // - Si auto_24h == false (StarryNight): Noche estrellada fija 24/7 sin tinte de carátula.
    // - Si auto_24h == true (AutoSky): Día (06:00-17:29), Atardecer (17:30-19:29), Noche (19:30-05:59).
    let hr = now_local.hour() as f32 + (now_local.minute() as f32 / 60.0);
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SkyPhase {
        Day,
        Sunset,
        Night,
    }
    let phase = if !auto_24h {
        SkyPhase::Night
    } else if (6.0..17.5).contains(&hr) {
        SkyPhase::Day
    } else if (17.5..19.5).contains(&hr) {
        SkyPhase::Sunset
    } else {
        SkyPhase::Night
    };

    let (c_top, c_mid, c_bot) = match phase {
        SkyPhase::Day => (
            Color32::from_rgb(0x0A, 0x22, 0x42),
            Color32::from_rgb(0x1A, 0x46, 0x74),
            Color32::from_rgb(0x07, 0x0C, 0x16),
        ),
        SkyPhase::Sunset => (
            Color32::from_rgb(0x16, 0x12, 0x2A),
            Color32::from_rgb(0x4A, 0x25, 0x45),
            Color32::from_rgb(0x0E, 0x0B, 0x16),
        ),
        SkyPhase::Night => (
            Color32::from_rgb(0x03, 0x05, 0x0C),
            Color32::from_rgb(0x0A, 0x11, 0x28),
            Color32::from_rgb(0x02, 0x04, 0x0A),
        ),
    };

    let y0 = rect.top();
    let y1 = rect.top() + h * 0.56;
    let y2 = rect.bottom();
    let mut sky = Mesh::default();
    sky.colored_vertex(Pos2::new(rect.left(), y0), c_top);
    sky.colored_vertex(Pos2::new(rect.right(), y0), c_top);
    sky.colored_vertex(Pos2::new(rect.left(), y1), c_mid);
    sky.colored_vertex(Pos2::new(rect.right(), y1), c_mid);
    sky.colored_vertex(Pos2::new(rect.left(), y2), c_bot);
    sky.colored_vertex(Pos2::new(rect.right(), y2), c_bot);
    for band in 0..2u32 {
        let b = band * 2;
        sky.add_triangle(b, b + 1, b + 3);
        sky.add_triangle(b, b + 3, b + 2);
    }
    painter.add(sky);

    let bg_parallax = if power_saver {
        Vec2::ZERO
    } else {
        pointer_norm * -10.0
    };
    let fg_parallax = if power_saver {
        Vec2::ZERO
    } else {
        pointer_norm * -20.0
    };

    match phase {
        SkyPhase::Day => {
            // Halo solar suave arriba a la derecha + capas de neblina atmosférica translúcida sin quemar el texto
            let sun_pos =
                Pos2::new(rect.left() + w * 0.82, rect.top() + h * 0.16) + bg_parallax * 0.5;
            paint_radial_glow(
                painter,
                sun_pos,
                w.max(h) * (0.48 + bass * 0.04),
                Color32::from_rgb(120, 185, 245),
                0.20,
            );
            paint_radial_glow(
                painter,
                sun_pos,
                w.min(h) * 0.20,
                Color32::from_rgb(255, 240, 200),
                0.16,
            );
            if !power_saver {
                for layer in 0..3 {
                    let lf = layer as f32;
                    let drift = (t * (0.08 + lf * 0.03) + lf * 1.7).sin() * (w * 0.08);
                    let mist_center = Pos2::new(
                        rect.center().x + drift + bg_parallax.x * (0.4 + lf * 0.2),
                        rect.top() + h * (0.28 + lf * 0.18),
                    );
                    paint_radial_glow(
                        painter,
                        mist_center,
                        w * (0.44 + lf * 0.08),
                        Color32::from_rgb(155, 205, 250),
                        0.055,
                    );
                }
            }
            paint_vertical_scrim(painter, rect, subtle);
            return;
        }
        SkyPhase::Sunset => {
            // Resplandor dorado/coral suave en el horizonte + primeras estrellas tenues arriba
            let horizon_pos =
                Pos2::new(rect.left() + w * 0.72, rect.top() + h * 0.58) + bg_parallax * 0.4;
            paint_radial_glow(
                painter,
                horizon_pos,
                w.max(h) * (0.55 + bass * 0.05),
                Color32::from_rgb(235, 128, 95),
                0.22,
            );
            paint_radial_glow(
                painter,
                horizon_pos,
                w.min(h) * 0.26,
                Color32::from_rgb(255, 196, 125),
                0.15,
            );
        }
        SkyPhase::Night => {}
    }

    // Noche Estrellada pura (o estrellas suaves al atardecer) — CERO tinte rojizo/rosado de carátula
    let star_vis = if phase == SkyPhase::Sunset {
        0.45_f32
    } else {
        1.0_f32
    };
    let daily_seed: u64 = (now_local.year() as u64) * 10_000
        + (now_local.month() as u64) * 100
        + (now_local.day() as u64);

    let jd = utc.timestamp() as f64 / 86_400.0 + 2_440_587.5;
    let centuries = (jd - 2_451_545.0) / 36_525.0;
    let gmst = 280.460_618_37
        + 360.985_647_366_29 * (jd - 2_451_545.0)
        + 0.000_387_933 * centuries.powi(2)
        - centuries.powi(3) / 38_710_000.0;
    let lambda_obs = (now_local.offset().local_minus_utc() as f64 / 3600.0) * 15.0;
    let lst_deg = (gmst + lambda_obs + t as f64 * 0.15).rem_euclid(360.0) as f32;
    let lat_deg = 10.0;

    let mut constellation_positions = Vec::with_capacity(REAL_CONSTELLATION_STARS.len());
    for (idx, &(ra_hours, dec_deg, magnitude, tint)) in REAL_CONSTELLATION_STARS.iter().enumerate()
    {
        let projected = project_celestial_to_screen(ra_hours, dec_deg, lst_deg, lat_deg, rect).map(
            |(pos, horizon_fade)| {
                let depth = (1.0 - magnitude / 6.0).clamp(0.0, 1.0);
                let parallax = bg_parallax * (1.0 - depth) + fg_parallax * depth;
                let pos = pos + parallax;
                let twinkle = if power_saver {
                    1.0
                } else {
                    0.88 + 0.12 * (t * (0.7 + idx as f32 * 0.03) + idx as f32).sin()
                };
                let star_strength = ((6.0 - magnitude) / 6.0).clamp(0.20, 1.0);
                let alpha = (star_strength * horizon_fade * twinkle * star_vis * 230.0)
                    .clamp(0.0, 235.0) as u8;
                let radius = (1.5 - magnitude * 0.16).clamp(0.6, 1.5);
                painter.rect_filled(
                    Rect::from_center_size(pos, Vec2::splat(radius)),
                    0.0,
                    Color32::from_rgba_unmultiplied(tint[0], tint[1], tint[2], alpha),
                );
                (pos, horizon_fade)
            },
        );
        constellation_positions.push(projected);
    }

    // ~110 stars of field with restrained twinkle and depth parallax.
    let star_count = 110usize;
    for i in 0..star_count {
        let s_idx = i as u64;
        let rx = rand_f32(daily_seed, s_idx * 7 + 1);
        let ry = rand_f32(daily_seed, s_idx * 7 + 2);
        let r_mag = rand_f32(daily_seed, s_idx * 7 + 3);
        let r_temp = rand_f32(daily_seed, s_idx * 7 + 4);
        let r_phase = rand_f32(daily_seed, s_idx * 7 + 5) * std::f32::consts::TAU;

        let depth = 0.30 + 0.70 * (1.0 - r_mag);
        let par = bg_parallax * (1.0 - depth) + fg_parallax * depth;
        let x = rect.left() + (rx * w + par.x).rem_euclid(w);
        let y = rect.top() + (ry * h * 0.88 + par.y).rem_euclid(h);
        let pos = Pos2::new(x, y);
        let twinkle_speed = 0.75 + r_mag * 1.45;
        let twinkle = ((t * twinkle_speed + r_phase).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
        let audio_boost = 1.0 + bass * 0.20 + high * 0.15;
        let lum = (0.20 + 0.80 * (1.0 - r_mag)) * (0.58 + 0.42 * twinkle) * star_vis * audio_boost;
        let alpha = (lum * 210.0).clamp(18.0, 220.0) as u8;
        let radius = (0.5 + (1.0 - r_mag) * 1.0).clamp(0.6, 1.5);

        let col = if r_temp < 0.30 {
            Color32::from_rgba_unmultiplied(195, 224, 255, alpha)
        } else if r_temp > 0.78 {
            Color32::from_rgba_unmultiplied(235, 246, 255, alpha)
        } else {
            VelvaTheme::white_alpha(alpha)
        };
        painter.rect_filled(Rect::from_center_size(pos, Vec2::splat(radius)), 0.0, col);
    }

    if !power_saver && phase != SkyPhase::Day {
        for &(a, b) in REAL_CONSTELLATION_LINES {
            if let (Some(Some((pa, fade_a))), Some(Some((pb, fade_b)))) = (
                constellation_positions.get(a),
                constellation_positions.get(b),
            ) {
                let alpha = (22.0 * fade_a.min(*fade_b) * star_vis).round() as u8;
                let color = Color32::from_rgba_unmultiplied(170, 215, 255, alpha);
                painter.line_segment([*pa, *pb], Stroke::new(0.65_f32, color));
            }
        }
    }

    // 1 estrella fugaz ocasional cada pocos segundos (color blanco/celeste limpio, sin tinte de portada)
    if !power_saver && phase == SkyPhase::Night {
        let slot_dur = 14.0_f32;
        let cycle_id = (time / (slot_dur as f64)).floor() as u64;
        let m_seed = splitmix64(daily_seed ^ cycle_id.wrapping_mul(0x9E3779B97F4A7C15));
        let local_t = ((time % (slot_dur as f64)) as f32) / slot_dur;
        let delay = 0.15 + rand_f32(m_seed, 11) * 0.55;
        let dur = 0.16_f32;
        if local_t >= delay && local_t <= delay + dur {
            let p = (local_t - delay) / dur;
            let fade = (p * std::f32::consts::PI).sin().clamp(0.0, 1.0);
            let sx = rect.left() + w * (0.14 + rand_f32(m_seed, 13) * 0.72);
            let sy = rect.top() + h * (0.08 + rand_f32(m_seed, 14) * 0.38);
            let angle = (0.42 + rand_f32(m_seed, 15) * 0.55)
                * if rand_f32(m_seed, 16) > 0.5 {
                    1.0
                } else {
                    -1.0
                };
            let dir = Vec2::new(angle.cos(), angle.sin().abs().max(0.30)).normalized();
            let travel = 200.0 + rand_f32(m_seed, 17) * 140.0;
            let tail_len = 42.0 * fade;
            let head = Pos2::new(sx, sy) + dir * (p * travel);

            for seg in 0..8 {
                let f0 = seg as f32 / 8.0;
                let f1 = (seg + 1) as f32 / 8.0;
                let p0 = head - dir * (tail_len * f0);
                let p1 = head - dir * (tail_len * f1);
                let seg_a = ((1.0 - f0).powi(2) * fade * 210.0) as u8;
                let width = (1.7 * (1.0 - f0 * 0.7)).max(0.4);
                painter.line_segment(
                    [p0, p1],
                    Stroke::new(width, Color32::from_rgba_unmultiplied(215, 238, 255, seg_a)),
                );
            }
            painter.circle_filled(
                head,
                2.0,
                Color32::from_rgba_unmultiplied(245, 252, 255, (fade * 245.0) as u8),
            );
        }
    }
}
