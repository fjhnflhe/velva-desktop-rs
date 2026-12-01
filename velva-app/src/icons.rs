use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

const HEART_POINTS: [(f32, f32); 20] = [
    (0.000000, 0.780000),
    (-0.215040, 0.627680),
    (-0.467520, 0.439840),
    (-0.708480, 0.224160),
    (-0.888960, -0.011680),
    (-0.960000, -0.260000),
    (-0.890880, -0.468480),
    (-0.714240, -0.603040),
    (-0.476160, -0.647360),
    (-0.222720, -0.585120),
    (0.000000, -0.400000),
    (0.222720, -0.585120),
    (0.476160, -0.647360),
    (0.714240, -0.603040),
    (0.890880, -0.468480),
    (0.960000, -0.260000),
    (0.888960, -0.011680),
    (0.708480, 0.224160),
    (0.467520, 0.439840),
    (0.215040, 0.627680),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VelvaIcon {
    Home,
    Search,
    Library,
    Settings,
    Play,
    Pause,
    Prev,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart(bool),
    Volume(bool),
    Devices,
    Expand,
    Collapse,
    Equalizer,
    Queue,
    Radio,
    More,
    Minimize,
    Maximize(bool),
    Close,
    Waveform,
    Flame,
    Plus,
    Trash,
    ChevronLeft,
    ChevronRight,
    Sync,
}

pub fn paint_icon(
    painter: &egui::Painter,
    center: Pos2,
    size: f32,
    icon: VelvaIcon,
    color: Color32,
) {
    let r = size * 0.5;
    let stroke = Stroke::new((size * 0.11).clamp(1.25, 2.2), color);

    match icon {
        VelvaIcon::Home => {
            let top = center + Vec2::new(0.0, -r * 0.78);
            let left_eave = center + Vec2::new(-r * 0.82, -r * 0.05);
            let right_eave = center + Vec2::new(r * 0.82, -r * 0.05);
            painter.line_segment([left_eave, top], stroke);
            painter.line_segment([top, right_eave], stroke);
            let bl = center + Vec2::new(-r * 0.56, r * 0.76);
            let br = center + Vec2::new(r * 0.56, r * 0.76);
            let tl = center + Vec2::new(-r * 0.56, -r * 0.16);
            let tr = center + Vec2::new(r * 0.56, -r * 0.16);
            painter.line_segment([tl, bl], stroke);
            painter.line_segment([bl, br], stroke);
            painter.line_segment([br, tr], stroke);
            let dl = center + Vec2::new(-r * 0.16, r * 0.76);
            let dr = center + Vec2::new(r * 0.16, r * 0.76);
            let dtl = center + Vec2::new(-r * 0.16, r * 0.24);
            let dtr = center + Vec2::new(r * 0.16, r * 0.24);
            painter.line_segment([dl, dtl], stroke);
            painter.line_segment([dtl, dtr], stroke);
            painter.line_segment([dtr, dr], stroke);
        }
        VelvaIcon::Search => {
            let lens_c = center + Vec2::new(-r * 0.14, -r * 0.14);
            let lens_r = r * 0.52;
            painter.circle_stroke(lens_c, lens_r, stroke);
            let handle_start = lens_c + Vec2::splat(lens_r * 0.72);
            let handle_end = center + Vec2::new(r * 0.74, r * 0.74);
            painter.line_segment([handle_start, handle_end], stroke);
        }
        VelvaIcon::Library => {
            let head1 = center + Vec2::new(-r * 0.36, r * 0.48);
            let head2 = center + Vec2::new(r * 0.36, r * 0.34);
            painter.circle_filled(head1, r * 0.24, color);
            painter.circle_filled(head2, r * 0.24, color);
            let stem1_top = center + Vec2::new(-r * 0.17, -r * 0.56);
            let stem2_top = center + Vec2::new(r * 0.55, -r * 0.70);
            painter.line_segment([head1 + Vec2::new(r * 0.19, 0.0), stem1_top], stroke);
            painter.line_segment([head2 + Vec2::new(r * 0.19, 0.0), stem2_top], stroke);
            painter.line_segment(
                [stem1_top, stem2_top],
                Stroke::new(stroke.width * 1.4, color),
            );
        }
        VelvaIcon::Settings => {
            painter.circle_stroke(center, r * 0.44, stroke);
            painter.circle_filled(center, r * 0.16, color);
            for i in 0..8 {
                let a = (i as f32 / 8.0) * std::f32::consts::TAU;
                let dir = Vec2::new(a.cos(), a.sin());
                painter.line_segment(
                    [center + dir * (r * 0.56), center + dir * (r * 0.80)],
                    stroke,
                );
            }
        }
        VelvaIcon::Play => {
            let pts = vec![
                center + Vec2::new(-r * 0.36, -r * 0.58),
                center + Vec2::new(r * 0.58, 0.0),
                center + Vec2::new(-r * 0.36, r * 0.58),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        VelvaIcon::Pause => {
            let w = (r * 0.28).max(2.0);
            let h = r * 1.16;
            let left_r =
                Rect::from_center_size(center + Vec2::new(-r * 0.32, 0.0), Vec2::new(w, h));
            let right_r =
                Rect::from_center_size(center + Vec2::new(r * 0.32, 0.0), Vec2::new(w, h));
            painter.rect_filled(left_r, 1.5, color);
            painter.rect_filled(right_r, 1.5, color);
        }
        VelvaIcon::Prev => {
            let bar = Rect::from_center_size(
                center + Vec2::new(-r * 0.54, 0.0),
                Vec2::new((r * 0.16).max(1.8), r * 1.05),
            );
            painter.rect_filled(bar, 1.0, color);
            let pts = vec![
                center + Vec2::new(r * 0.54, -r * 0.54),
                center + Vec2::new(-r * 0.30, 0.0),
                center + Vec2::new(r * 0.54, r * 0.54),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        VelvaIcon::Next => {
            let bar = Rect::from_center_size(
                center + Vec2::new(r * 0.54, 0.0),
                Vec2::new((r * 0.16).max(1.8), r * 1.05),
            );
            painter.rect_filled(bar, 1.0, color);
            let pts = vec![
                center + Vec2::new(-r * 0.54, -r * 0.54),
                center + Vec2::new(r * 0.30, 0.0),
                center + Vec2::new(-r * 0.54, r * 0.54),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        VelvaIcon::Shuffle => {
            let tl = center + Vec2::new(-r * 0.70, -r * 0.40);
            let br = center + Vec2::new(r * 0.70, r * 0.40);
            let bl = center + Vec2::new(-r * 0.70, r * 0.40);
            let tr = center + Vec2::new(r * 0.70, -r * 0.40);
            painter.line_segment([tl, center + Vec2::new(-r * 0.22, -r * 0.40)], stroke);
            painter.line_segment(
                [
                    center + Vec2::new(-r * 0.22, -r * 0.40),
                    center + Vec2::new(r * 0.22, r * 0.40),
                ],
                stroke,
            );
            painter.line_segment([center + Vec2::new(r * 0.22, r * 0.40), br], stroke);

            painter.line_segment([bl, center + Vec2::new(-r * 0.22, r * 0.40)], stroke);
            painter.line_segment(
                [
                    center + Vec2::new(-r * 0.22, r * 0.40),
                    center + Vec2::new(r * 0.22, -r * 0.40),
                ],
                stroke,
            );
            painter.line_segment([center + Vec2::new(r * 0.22, -r * 0.40), tr], stroke);

            painter.line_segment([tr, tr + Vec2::new(-r * 0.26, -r * 0.18)], stroke);
            painter.line_segment([tr, tr + Vec2::new(-r * 0.26, r * 0.18)], stroke);
            painter.line_segment([br, br + Vec2::new(-r * 0.26, -r * 0.18)], stroke);
            painter.line_segment([br, br + Vec2::new(-r * 0.26, r * 0.18)], stroke);
        }
        VelvaIcon::Repeat | VelvaIcon::RepeatOne => {
            let tl = center + Vec2::new(-r * 0.66, -r * 0.36);
            let tr = center + Vec2::new(r * 0.66, -r * 0.36);
            let bl = center + Vec2::new(-r * 0.66, r * 0.36);
            let br = center + Vec2::new(r * 0.66, r * 0.36);
            painter.line_segment([tl, tr], stroke);
            painter.line_segment([tl, center + Vec2::new(-r * 0.66, r * 0.06)], stroke);
            painter.line_segment([br, bl], stroke);
            painter.line_segment([br, center + Vec2::new(r * 0.66, -r * 0.06)], stroke);
            painter.line_segment([tr, tr + Vec2::new(-r * 0.24, -r * 0.20)], stroke);
            painter.line_segment([tr, tr + Vec2::new(-r * 0.24, r * 0.20)], stroke);
            painter.line_segment([bl, bl + Vec2::new(r * 0.24, -r * 0.20)], stroke);
            painter.line_segment([bl, bl + Vec2::new(r * 0.24, r * 0.20)], stroke);
            if matches!(icon, VelvaIcon::RepeatOne) {
                painter.text(
                    center,
                    egui::Align2::CENTER_CENTER,
                    "1",
                    egui::FontId::proportional((size * 0.45).max(8.0)),
                    color,
                );
            }
        }
        VelvaIcon::Heart(filled) => {
            let pts = HEART_POINTS.map(|(x, y)| center + Vec2::new(x, y) * (r * 0.92));
            if filled {
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(center + Vec2::new(0.0, 0.05 * r), color);
                for &pt in &pts {
                    mesh.colored_vertex(pt, color);
                }
                let n = pts.len() as u32;
                for i in 0..n {
                    mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % n));
                }
                painter.add(egui::Shape::mesh(mesh));
            } else {
                painter.add(egui::Shape::closed_line(pts.to_vec(), stroke));
            }
        }
        VelvaIcon::Volume(muted) => {
            let cone = vec![
                center + Vec2::new(-r * 0.66, -r * 0.24),
                center + Vec2::new(-r * 0.30, -r * 0.24),
                center + Vec2::new(r * 0.08, -r * 0.58),
                center + Vec2::new(r * 0.08, r * 0.58),
                center + Vec2::new(-r * 0.30, r * 0.24),
                center + Vec2::new(-r * 0.66, r * 0.24),
            ];
            painter.add(egui::Shape::convex_polygon(cone, color, Stroke::NONE));
            if muted {
                painter.line_segment(
                    [
                        center + Vec2::new(r * 0.30, -r * 0.28),
                        center + Vec2::new(r * 0.74, r * 0.28),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        center + Vec2::new(r * 0.74, -r * 0.28),
                        center + Vec2::new(r * 0.30, r * 0.28),
                    ],
                    stroke,
                );
            } else {
                painter.line_segment(
                    [
                        center + Vec2::new(r * 0.34, -r * 0.26),
                        center + Vec2::new(r * 0.34, r * 0.26),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        center + Vec2::new(r * 0.60, -r * 0.44),
                        center + Vec2::new(r * 0.60, r * 0.44),
                    ],
                    stroke,
                );
            }
        }
        VelvaIcon::Devices => {
            let mon_w = r * 1.05;
            let mon_h = r * 0.72;
            let mon_rect = Rect::from_center_size(
                center + Vec2::new(-r * 0.16, -r * 0.16),
                Vec2::new(mon_w, mon_h),
            );
            painter.rect_stroke(mon_rect, 2.0, stroke, egui::StrokeKind::Inside);
            let stand_top = center + Vec2::new(-r * 0.16, -r * 0.16 + mon_h * 0.5);
            let stand_bot = stand_top + Vec2::new(0.0, r * 0.30);
            painter.line_segment([stand_top, stand_bot], stroke);
            painter.line_segment(
                [
                    stand_bot + Vec2::new(-r * 0.28, 0.0),
                    stand_bot + Vec2::new(r * 0.28, 0.0),
                ],
                stroke,
            );

            let ph_w = r * 0.44;
            let ph_h = r * 0.84;
            let ph_rect = Rect::from_center_size(
                center + Vec2::new(r * 0.52, r * 0.14),
                Vec2::new(ph_w, ph_h),
            );
            painter.rect_filled(ph_rect, 2.0, Color32::from_rgb(14, 14, 18));
            painter.rect_stroke(ph_rect, 2.0, stroke, egui::StrokeKind::Inside);
            painter.circle_filled(center + Vec2::new(r * 0.52, r * 0.46), 1.0, color);
        }
        VelvaIcon::Expand => {
            let tr = center + Vec2::new(r * 0.64, -r * 0.64);
            let bl = center + Vec2::new(-r * 0.64, r * 0.64);
            painter.line_segment([center + Vec2::new(r * 0.14, -r * 0.14), tr], stroke);
            painter.line_segment([tr, tr + Vec2::new(-r * 0.36, 0.0)], stroke);
            painter.line_segment([tr, tr + Vec2::new(0.0, r * 0.36)], stroke);
            painter.line_segment([center + Vec2::new(-r * 0.14, r * 0.14), bl], stroke);
            painter.line_segment([bl, bl + Vec2::new(r * 0.36, 0.0)], stroke);
            painter.line_segment([bl, bl + Vec2::new(0.0, -r * 0.36)], stroke);
        }
        VelvaIcon::Collapse => {
            // Chevron hacia abajo estilo HarmonyOS FullscreenPlayerPage
            let l = center + Vec2::new(-r * 0.54, -r * 0.18);
            let m = center + Vec2::new(0.0, r * 0.34);
            let ri = center + Vec2::new(r * 0.54, -r * 0.18);
            painter.line_segment([l, m], stroke);
            painter.line_segment([m, ri], stroke);
        }
        VelvaIcon::Equalizer => {
            let xs = [-r * 0.50, 0.0, r * 0.50];
            let knob_ys = [r * 0.18, -r * 0.28, r * 0.04];
            for (x, ky) in xs.iter().zip(knob_ys.iter()) {
                painter.line_segment(
                    [
                        center + Vec2::new(*x, -r * 0.68),
                        center + Vec2::new(*x, r * 0.68),
                    ],
                    stroke,
                );
                painter.circle_filled(center + Vec2::new(*x, *ky), (r * 0.20).max(2.0), color);
            }
        }
        VelvaIcon::Queue => {
            for dy in [-r * 0.44, 0.0, r * 0.44] {
                painter.line_segment(
                    [
                        center + Vec2::new(-r * 0.62, dy),
                        center + Vec2::new(r * 0.62, dy),
                    ],
                    stroke,
                );
            }
        }
        VelvaIcon::Radio => {
            painter.circle_filled(center, (r * 0.20).max(2.0), color);
            painter.circle_stroke(center, r * 0.48, stroke);
            painter.circle_stroke(
                center,
                r * 0.78,
                Stroke::new(stroke.width * 0.85, color.gamma_multiply(0.75)),
            );
        }
        VelvaIcon::More => {
            let dot_r = (r * 0.15).max(1.5);
            for dy in [-r * 0.46, 0.0, r * 0.46] {
                painter.circle_filled(center + Vec2::new(0.0, dy), dot_r, color);
            }
        }
        VelvaIcon::Minimize => {
            painter.line_segment(
                [
                    center + Vec2::new(-r * 0.56, 0.0),
                    center + Vec2::new(r * 0.56, 0.0),
                ],
                stroke,
            );
        }
        VelvaIcon::Maximize(is_maximized) => {
            if is_maximized {
                let back = Rect::from_center_size(
                    center + Vec2::new(r * 0.14, -r * 0.14),
                    Vec2::splat(r * 0.86),
                );
                let front = Rect::from_center_size(
                    center + Vec2::new(-r * 0.12, r * 0.12),
                    Vec2::splat(r * 0.86),
                );
                painter.rect_stroke(back, 2.0, stroke, egui::StrokeKind::Inside);
                painter.rect_filled(front, 2.0, Color32::from_rgb(12, 12, 16));
                painter.rect_stroke(front, 2.0, stroke, egui::StrokeKind::Inside);
            } else {
                let box_r = Rect::from_center_size(center, Vec2::splat(r * 1.05));
                painter.rect_stroke(box_r, 2.0, stroke, egui::StrokeKind::Inside);
            }
        }
        VelvaIcon::Close => {
            let d = r * 0.52;
            painter.line_segment(
                [center + Vec2::new(-d, -d), center + Vec2::new(d, d)],
                stroke,
            );
            painter.line_segment(
                [center + Vec2::new(d, -d), center + Vec2::new(-d, d)],
                stroke,
            );
        }
        VelvaIcon::Waveform => {
            let bars = [
                (-r * 0.64, r * 0.28),
                (-r * 0.32, r * 0.66),
                (0.0, r * 0.44),
                (r * 0.32, r * 0.78),
                (r * 0.64, r * 0.32),
            ];
            let bar_stroke = Stroke::new((size * 0.12).clamp(1.4, 2.4), color);
            for (dx, half_h) in bars {
                painter.line_segment(
                    [
                        center + Vec2::new(dx, -half_h),
                        center + Vec2::new(dx, half_h),
                    ],
                    bar_stroke,
                );
            }
        }
        VelvaIcon::Flame => {
            // Silueta curva de llama real (12 puntos suaves)
            let pts = vec![
                center + Vec2::new(0.0, -r * 0.88),
                center + Vec2::new(r * 0.22, -r * 0.48),
                center + Vec2::new(r * 0.42, -r * 0.22),
                center + Vec2::new(r * 0.54, r * 0.12),
                center + Vec2::new(r * 0.48, r * 0.48),
                center + Vec2::new(r * 0.24, r * 0.74),
                center + Vec2::new(0.0, r * 0.82),
                center + Vec2::new(-r * 0.24, r * 0.74),
                center + Vec2::new(-r * 0.48, r * 0.48),
                center + Vec2::new(-r * 0.54, r * 0.12),
                center + Vec2::new(-r * 0.36, -r * 0.16),
                center + Vec2::new(-r * 0.12, -r * 0.56),
            ];
            let mut mesh = egui::Mesh::default();
            mesh.colored_vertex(center + Vec2::new(0.0, r * 0.15), color);
            for &pt in &pts {
                mesh.colored_vertex(pt, color);
            }
            let n = pts.len() as u32;
            for i in 0..n {
                let next = (i + 1) % n;
                mesh.add_triangle(0, 1 + i, 1 + next);
            }
            painter.add(egui::Shape::mesh(mesh));
        }
        VelvaIcon::Plus => {
            let d = r * 0.56;
            painter.line_segment(
                [center + Vec2::new(-d, 0.0), center + Vec2::new(d, 0.0)],
                stroke,
            );
            painter.line_segment(
                [center + Vec2::new(0.0, -d), center + Vec2::new(0.0, d)],
                stroke,
            );
        }
        VelvaIcon::Trash => {
            painter.line_segment(
                [
                    center + Vec2::new(-r * 0.58, -r * 0.44),
                    center + Vec2::new(r * 0.58, -r * 0.44),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    center + Vec2::new(-r * 0.22, -r * 0.66),
                    center + Vec2::new(r * 0.22, -r * 0.66),
                ],
                stroke,
            );
            let body = Rect::from_min_max(
                center + Vec2::new(-r * 0.42, -r * 0.36),
                center + Vec2::new(r * 0.42, r * 0.68),
            );
            painter.rect_stroke(body, 2.0, stroke, egui::StrokeKind::Inside);
        }
        VelvaIcon::ChevronLeft => {
            let t = center + Vec2::new(r * 0.24, -r * 0.52);
            let m = center + Vec2::new(-r * 0.28, 0.0);
            let b = center + Vec2::new(r * 0.24, r * 0.52);
            painter.line_segment([t, m], stroke);
            painter.line_segment([m, b], stroke);
        }
        VelvaIcon::ChevronRight => {
            let t = center + Vec2::new(-r * 0.24, -r * 0.52);
            let m = center + Vec2::new(r * 0.28, 0.0);
            let b = center + Vec2::new(-r * 0.24, r * 0.52);
            painter.line_segment([t, m], stroke);
            painter.line_segment([m, b], stroke);
        }
        VelvaIcon::Sync => {
            painter.circle_stroke(center, r * 0.58, stroke);
            painter.circle_filled(
                center + Vec2::new(r * 0.58, 0.0),
                (r * 0.16).max(1.8),
                color,
            );
            painter.circle_filled(
                center + Vec2::new(-r * 0.58, 0.0),
                (r * 0.16).max(1.8),
                color,
            );
        }
    }
}
