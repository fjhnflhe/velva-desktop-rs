use std::sync::Arc;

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

    /// Avanza el resorte un paso `dt`. Devuelve `true` si sigue en movimiento.
    pub fn step(&mut self, target: f32, dt: f32, instant: bool) -> bool {
        if instant {
            self.snap(target);
            return false;
        }
        let clamped_dt = dt.clamp(0.001, 0.05);
        let substeps = if clamped_dt > 0.016 { 2 } else { 1 };
        let h = clamped_dt / substeps as f32;
        for _ in 0..substeps {
            let force = self.stiffness * (target - self.value) - self.damping * self.velocity;
            self.velocity += force * h;
            self.value += self.velocity * h;
        }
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
                fonts.font_data.insert(
                    font_name.to_owned(),
                    Arc::new(FontData::from_owned(bytes)),
                );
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
                        fonts.font_data.insert(
                            bold_name.to_owned(),
                            Arc::new(FontData::from_owned(bbytes)),
                        );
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
            style.text_styles.insert(TextStyle::Small, FontId::new(12.0 * s, family.clone()));
            style.text_styles.insert(TextStyle::Body, FontId::new(14.5 * s, family.clone()));
            style.text_styles.insert(TextStyle::Button, FontId::new(14.5 * s, family.clone()));
            style.text_styles.insert(TextStyle::Heading, FontId::new(21.0 * s, family.clone()));
            style
                .text_styles
                .insert(TextStyle::Monospace, FontId::new(13.0 * s, FontFamily::Monospace));
        });
    }

    pub fn glass_frame() -> egui::Frame {
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(8, 10, 16, 184))
            .stroke(Stroke::new(1.0_f32, Self::GLASS_BORDER))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(egui::Margin::same(16))
    }

    /// Contenedor con respaldo oscuro translúcido (alpha >= 0.68) para legibilidad perfecta en cualquier tema
    pub fn list_panel_frame() -> egui::Frame {
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(8, 10, 16, 174))
            .stroke(Stroke::new(1.0_f32, Self::PANEL_LIST_BORDER))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(egui::Margin::same(10))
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

        if matches!(accent_mode, AccentTintMode::StarryNight | AccentTintMode::AutoSky) {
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

        // 1. Capa base oscura (#07070B)
        p.rect_filled(rect, 0.0, Self::BG_BASE);

        let intensity = blur_intensity.clamp(0.20, 1.50);
        let (dom, sec) = match accent_mode {
            AccentTintMode::Vibrant => {
                let c = Self::vibrant_accent_color(ambient.blended_color(power_saver));
                let s = Self::vibrant_accent_color(ambient.blended_secondary_color(power_saver));
                (c, s)
            }
            _ => (
                ambient.blended_color(power_saver),
                ambient.blended_secondary_color(power_saver),
            ),
        };
        let has_cover = !power_saver && ambient.curr_blur.is_some();

        // 2. Brillo radial dominante centrado en (50%, 26%), radio 92%
        let rad_op = if has_cover {
            if subtle { 0.16 } else { 0.28 }
        } else if subtle {
            0.24
        } else {
            0.46
        };
        paint_radial_glow(
            &p,
            Pos2::new(rect.left() + rect.width() * 0.50, rect.top() + rect.height() * 0.26),
            rect.width().max(rect.height()) * 0.92,
            dom,
            (rad_op * intensity).clamp(0.06, 0.52),
        );

        paint_radial_glow(
            &p,
            Pos2::new(rect.left() + rect.width() * 0.78, rect.top() + rect.height() * 0.68),
            rect.width().max(rect.height()) * 0.75,
            sec,
            ((if subtle { 0.15 } else { 0.26 }) * intensity).clamp(0.05, 0.42),
        );

        // 3. Capa reactiva Glass 160x160 ampliada a pantalla completa con protección anti-lavado
        if !power_saver {
            let mode_mul = if accent_mode == AccentTintMode::Vibrant {
                0.96_f32
            } else {
                0.86_f32
            };
            let base_op = (if subtle { 0.78_f32 } else { 0.88_f32 }) * mode_mul;
            let layer_opacity = (base_op * blur_intensity.clamp(0.5, 1.35)).clamp(0.22, 0.90);
            let t = ambient.progress(power_saver);

            let expanded_rect = rect.expand(rect.width().max(rect.height()) * 0.06);
            let uv = cover_uv_rect(Vec2::splat(160.0), expanded_rect.size());

            if t < 1.0 {
                if let Some(prev) = &ambient.prev_blur {
                    let a = ((1.0 - t) * layer_opacity * 255.0).round() as u8;
                    if a > 0 {
                        p.image(prev.id(), expanded_rect, uv, Color32::from_white_alpha(a));
                    }
                }
            }
            if let Some(curr) = &ambient.curr_blur {
                let a = (t * layer_opacity * 255.0).round() as u8;
                if a > 0 {
                    p.image(curr.id(), expanded_rect, uv, Color32::from_white_alpha(a));
                }
            }

            let dom_luma = (0.299 * dom.r() as f32 + 0.587 * dom.g() as f32 + 0.114 * dom.b() as f32) / 255.0;
            let extra_veil = if dom_luma > 0.52 { 38u8 } else { 0u8 };
            p.rect_filled(
                rect,
                0.0,
                Color32::from_rgba_unmultiplied(
                    7,
                    8,
                    13,
                    (if subtle { 98u8 } else { 78u8 }).saturating_add(extra_veil),
                ),
            );

            paint_radial_vignette(&p, rect, if subtle { 0.18 } else { 0.25 });
            paint_vertical_scrim(&p, rect, subtle);
        }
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

    pub fn paint_rounded_texture(
        ui: &egui::Ui,
        rect: Rect,
        radius: u8,
        texture: &TextureHandle,
    ) {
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
            paint_vertical_gradient(painter, rect, Self::BG_SURFACE, Self::BG_ELEVATED, clamped_r);
        }

        // Degradado diagonal 45° idéntico a HarmonyOS buildMixCard
        let tl = Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 158);
        let tr = Color32::from_rgba_unmultiplied(tint.r() / 2, tint.g() / 2, tint.b() / 2, 76);
        let bl = Color32::from_rgba_unmultiplied(0, 0, 0, 145);
        let br = Color32::from_rgba_unmultiplied(0, 0, 0, 198);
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

    /// Hero card "My Wave" exacta de HarmonyOS buildMyWaveHeroCard (186px, blur 0.32, glow 78%/24%, scrim 135°).
    pub fn paint_hero_banner(
        ui: &egui::Ui,
        rect: Rect,
        frosted_cover_tex: Option<&TextureHandle>,
        dom_color: Color32,
        radius: f32,
    ) {
        let clamped_r = radius.clamp(0.0, (rect.width().min(rect.height()) * 0.5).min(255.0));
        let painter = ui.painter();

        painter.rect_filled(rect, CornerRadius::same(clamped_r as u8), Self::GLASS_SURFACE);

        if let Some(tex) = frosted_cover_tex {
            let uv = cover_uv_rect(tex.size_vec2(), rect.size());
            egui::Image::from_texture((tex.id(), rect.size()))
                .uv(uv)
                .corner_radius(CornerRadius::same(clamped_r as u8))
                .tint(Color32::from_white_alpha(86))
                .paint_at(ui, rect);
        }

        {
            let clipped = painter.with_clip_rect(rect);
            paint_radial_glow(
                &clipped,
                Pos2::new(rect.left() + rect.width() * 0.78, rect.top() + rect.height() * 0.24),
                rect.width().max(rect.height()) * 0.90,
                dom_color,
                0.34,
            );
        }

        // Scrim esmerilado suave traslúcido estilo vidrio
        let s_tl = Color32::from_rgba_premultiplied(22, 22, 26, 26);
        let s_tr = Color32::from_rgba_unmultiplied(14, 14, 18, 64);
        let s_bl = Color32::from_rgba_unmultiplied(10, 10, 14, 96);
        let s_br = Color32::from_rgba_unmultiplied(10, 10, 14, 128);
        paint_rounded_gradient_rect(painter, rect, clamped_r, s_tl, s_tr, s_br, s_bl);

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
    // Glow de plasma de doble caída: atmósfera amplia (hasta 22px) + núcleo vivo cercano (6px)
    let atm_max = feather_px.max(18.0);
    let atm_layers = 6usize;
    for i in (1..=atm_layers).rev() {
        let t = i as f32 / atm_layers as f32;
        let expand = atm_max * t;
        let falloff = (1.0 - t).powi(2);
        let a = (total_opacity * falloff * 13.0).round().clamp(0.0, 26.0) as u8;
        if a == 0 {
            continue;
        }
        let r_col = ((color.r() as u16 * a as u16) / 255) as u8;
        let g_col = ((color.g() as u16 * a as u16) / 255) as u8;
        let b_col = ((color.b() as u16 * a as u16) / 255) as u8;
        let rad = (base_radius + expand * 0.70).clamp(0.0, 255.0) as u8;
        painter.rect_filled(
            rect.expand(expand),
            CornerRadius::same(rad),
            Color32::from_rgba_premultiplied(r_col, g_col, b_col, a),
        );
    }

    let core_max = 6.0_f32.min(feather_px);
    let core_layers = 4usize;
    for i in (1..=core_layers).rev() {
        let t = i as f32 / core_layers as f32;
        let expand = core_max * t;
        let falloff = (1.0 - t).powi(2);
        let a = (total_opacity * falloff * 22.0).round().clamp(0.0, 42.0) as u8;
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

/// Dibuja una corona acústica orgánica continua (Mesh líquido) alrededor de un rectángulo con esquinas redondeadas.
pub fn paint_acoustic_corona(
    painter: &egui::Painter,
    rect: Rect,
    corner_radius: f32,
    primary_col: Color32,
    secondary_col: Color32,
    spectrum: (f32, f32, f32),
    time: f64,
) {
    let (bass, mid, high) = spectrum;
    let energy = (bass * 0.55 + mid * 0.30 + high * 0.15).clamp(0.0, 1.0);
    let r = corner_radius.clamp(2.0, rect.width().min(rect.height()) * 0.48);
    let half_w = rect.width() * 0.5;
    let half_h = rect.height() * 0.5;
    let center = rect.center();
    let t = time as f32;

    // Función SDF de rectángulo redondeado para proyectar rayos suaves alrededor del borde exacto
    let sdf_point_and_normal = |angle: f32| -> (Pos2, Vec2) {
        let dir = Vec2::new(angle.cos(), angle.sin());
        let bx = (half_w - r).max(1.0);
        let by = (half_h - r).max(1.0);
        let tx = if dir.x.abs() > 1e-4 { bx / dir.x.abs() } else { 1e6 };
        let ty = if dir.y.abs() > 1e-4 { by / dir.y.abs() } else { 1e6 };
        let t_box = tx.min(ty);
        let inner_pt = dir * t_box;
        let clamped_inner = Vec2::new(inner_pt.x.clamp(-bx, bx), inner_pt.y.clamp(-by, by));
        let border_pt = center + clamped_inner + dir * r;
        (border_pt, dir)
    };

    let steps = 80usize;
    for layer in 0..2 {
        let is_outer = layer == 0;
        let base_thick = if is_outer { 7.5 + bass * 15.0 } else { 3.8 + mid * 8.5 };
        let alpha_peak = if is_outer {
            (26.0 + energy * 68.0).clamp(18.0, 96.0) as u8
        } else {
            (48.0 + energy * 115.0).clamp(36.0, 168.0) as u8
        };

        let mut mesh = Mesh::default();
        for i in 0..=steps {
            let frac = i as f32 / steps as f32;
            let angle = frac * std::f32::consts::TAU;
            let (base_pt, normal) = sdf_point_and_normal(angle);

            let wave1 = (angle * 4.0 + t * 2.6).sin() * (1.8 + bass * 6.5);
            let wave2 = (angle * 7.0 - t * 3.8).cos() * (1.1 + mid * 4.8);
            let wave3 = (angle * 12.0 + t * 5.4).sin() * (0.6 + high * 3.2);
            let displacement = (base_thick + wave1 + wave2 + wave3).max(1.5);

            let col_mix = (angle.sin() * 0.5 + 0.5).clamp(0.0, 1.0);
            let raw_c = lerp_c(primary_col, secondary_col, col_mix);
            let pr = ((raw_c.r() as u16 * alpha_peak as u16) / 255) as u8;
            let pg = ((raw_c.g() as u16 * alpha_peak as u16) / 255) as u8;
            let pb = ((raw_c.b() as u16 * alpha_peak as u16) / 255) as u8;
            let c_in = Color32::from_rgba_premultiplied(pr, pg, pb, alpha_peak);
            let c_out = Color32::from_rgba_premultiplied(0, 0, 0, 0);

            mesh.colored_vertex(base_pt, c_in);
            mesh.colored_vertex(base_pt + normal * displacement, c_out);
        }

        for i in 0..steps as u32 {
            let b = i * 2;
            mesh.add_triangle(b, b + 1, b + 3);
            mesh.add_triangle(b, b + 3, b + 2);
        }
        painter.add(mesh);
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
            perimeter.push(Pos2::new(c_center.x + r * a.cos(), c_center.y + r * a.sin()));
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

fn paint_radial_vignette(painter: &egui::Painter, rect: Rect, opacity: f32) {
    let center = Pos2::new(rect.left() + rect.width() * 0.50, rect.top() + rect.height() * 0.35);
    let outer_r = rect.width().max(rect.height()) * 0.98;
    let inner_r = outer_r * 0.36;
    let steps = 28usize;
    let edge_a = (opacity * 0.55 * 255.0).round().clamp(0.0, 255.0) as u8;
    let c_in = Color32::from_rgba_unmultiplied(0, 0, 0, 0);
    let c_out = Color32::from_rgba_unmultiplied(0, 0, 0, edge_a);

    let mut mesh = Mesh::default();
    for i in 0..=steps {
        let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(
            Pos2::new(center.x + inner_r * a.cos(), center.y + inner_r * a.sin()),
            c_in,
        );
    }
    for i in 0..=steps {
        let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(
            Pos2::new(center.x + outer_r * a.cos(), center.y + outer_r * a.sin()),
            c_out,
        );
    }
    let stride = (steps + 1) as u32;
    for i in 0..steps as u32 {
        let i0 = i;
        let i1 = i + 1;
        let o0 = stride + i;
        let o1 = stride + i + 1;
        mesh.add_triangle(i0, o0, o1);
        mesh.add_triangle(i0, o1, i1);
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
            Pos2::new(center.x + mid_r * angle.cos(), center.y + mid_r * angle.sin()),
            c_mid,
        );
    }
    for i in 0..=steps {
        let angle = (i as f32 / steps as f32) * std::f32::consts::TAU;
        mesh.colored_vertex(
            Pos2::new(center.x + radius * angle.cos(), center.y + radius * angle.sin()),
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

/// Convierte coordenadas ecuatoriales reales (RA en horas, Dec en grados) a pantalla (Azimut/Altitud -> proyección cenital).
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
    let cos_alt = alt_rad.cos().max(0.001);
    let sin_az = -ha_rad.sin() * dec_rad.cos() / cos_alt;
    let cos_az = (dec_rad.sin() - lat_rad.sin() * sin_alt) / (lat_rad.cos().max(0.001) * cos_alt);
    let az_rad = sin_az.atan2(cos_az);

    // Proyección estereográfica suave sobre la bóveda visible
    let zenith_dist = ((std::f32::consts::FRAC_PI_2 - alt_rad) / (std::f32::consts::FRAC_PI_2 + 0.12)).clamp(0.0, 1.05);
    let cx = rect.center().x + az_rad.sin() * zenith_dist * (rect.width() * 0.54);
    let cy = rect.center().y - az_rad.cos() * zenith_dist * (rect.height() * 0.52);
    let horizon_fade = ((alt_rad + 0.12) / 0.32).clamp(0.0, 1.0);
    Some((Pos2::new(cx, cy), horizon_fade))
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
    let now_local = chrono::Local::now();
    let (bass, mid, high) = if power_saver { (0.0, 0.0, 0.0) } else { spectrum };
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

    let bg_parallax = if power_saver { Vec2::ZERO } else { pointer_norm * -10.0 };
    let fg_parallax = if power_saver { Vec2::ZERO } else { pointer_norm * -20.0 };

    match phase {
        SkyPhase::Day => {
            // Halo solar suave arriba a la derecha + capas de neblina atmosférica translúcida sin quemar el texto
            let sun_pos = Pos2::new(rect.left() + w * 0.82, rect.top() + h * 0.16) + bg_parallax * 0.5;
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
            let horizon_pos = Pos2::new(rect.left() + w * 0.72, rect.top() + h * 0.58) + bg_parallax * 0.4;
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
    let star_vis = if phase == SkyPhase::Sunset { 0.45_f32 } else { 1.0_f32 };
    let daily_seed: u64 = (now_local.year() as u64) * 10_000
        + (now_local.month() as u64) * 100
        + (now_local.day() as u64);

    // ~55 estrellas titilando suavemente con profundidad y paralaje ligero
    let star_count = 55usize;
    let mut star_positions: Vec<Pos2> = Vec::with_capacity(star_count);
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
        star_positions.push(pos);

        let twinkle_speed = 0.75 + r_mag * 1.45;
        let twinkle = ((t * twinkle_speed + r_phase).sin() * 0.5 + 0.5).clamp(0.0, 1.0);
        let audio_boost = 1.0 + bass * 0.20 + high * 0.15;
        let lum = (0.35 + 0.65 * (1.0 - r_mag)) * (0.58 + 0.42 * twinkle) * star_vis * audio_boost;
        let alpha = (lum * 230.0).clamp(24.0, 245.0) as u8;
        let radius = (0.85 + (1.0 - r_mag).powi(2) * 1.35) * (1.0 + bass * 0.15);

        let col = if r_temp < 0.30 {
            Color32::from_rgba_unmultiplied(195, 224, 255, alpha)
        } else if r_temp > 0.78 {
            Color32::from_rgba_unmultiplied(235, 246, 255, alpha)
        } else {
            VelvaTheme::white_alpha(alpha)
        };
        if !power_saver && r_mag < 0.18 {
            painter.circle_filled(
                pos,
                radius * 1.7,
                Color32::from_rgba_unmultiplied(185, 225, 255, alpha / 4),
            );
        }
        painter.circle_filled(pos, radius, col);
    }

    // Constelaciones sutiles rgba(167, 243, 208, 0.10)
    if !power_saver && phase == SkyPhase::Night {
        let const_alpha = (26.0 + mid * 10.0).clamp(20.0, 38.0) as u8;
        let const_col = Color32::from_rgba_unmultiplied(167, 243, 208, const_alpha);
        const LINKS: &[(usize, usize)] = &[
            (2, 5), (5, 9), (9, 14), (14, 18),
            (21, 24), (24, 29), (29, 33),
            (37, 41), (41, 46), (46, 50),
        ];
        for &(a, b) in LINKS {
            if let (Some(&pa), Some(&pb)) = (star_positions.get(a), star_positions.get(b)) {
                if pa.distance(pb) < w * 0.28 {
                    painter.line_segment([pa, pb], Stroke::new(0.85_f32, const_col));
                }
            }
        }
    }

    // 1 estrella fugaz ocasional cada pocos segundos (color blanco/celeste limpio, sin tinte de portada)
    if !power_saver && phase == SkyPhase::Night {
        let slot_dur = 6.5_f32;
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
                * if rand_f32(m_seed, 16) > 0.5 { 1.0 } else { -1.0 };
            let dir = Vec2::new(angle.cos(), angle.sin().abs().max(0.30)).normalized();
            let travel = 200.0 + rand_f32(m_seed, 17) * 140.0;
            let tail_len = 72.0 * fade;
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
