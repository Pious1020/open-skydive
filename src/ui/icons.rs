//! Vector icons painted with egui shapes, plus the generated app icon.

use egui::{pos2, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke};

/// The Open Skydive pointer: a rounded arrowhead pointing up-left, with its tip
/// at `tip`. Drawn as two convex halves so it can be filled.
pub fn pointer(p: &Painter, tip: Pos2, size: f32, fill: Color32, outline: Option<Stroke>) {
    let s = size / 20.0;
    let pt = |x: f32, y: f32| tip + vec2(x * s, y * s);
    let a = pt(0.0, 0.0);
    let right = pt(18.0, 7.0);
    let notch = pt(9.5, 9.5);
    let bottom = pt(7.0, 18.0);
    if let Some(o) = outline {
        p.add(Shape::closed_line(vec![a, right, notch, bottom], o));
    }
    p.add(Shape::convex_polygon(vec![a, right, notch], fill, Stroke::NONE));
    p.add(Shape::convex_polygon(vec![a, notch, bottom], fill, Stroke::NONE));
    // Soften the joins.
    p.add(Shape::line(vec![a, right, notch, bottom, a], Stroke::new(1.6 * s, fill)));
}

/// The orb: soft blue glow with the pointer inside. Used for the status
/// indicator and the app icon look.
pub fn orb(p: &Painter, center: Pos2, radius: f32, glow: f32, core: Color32, pointer_fill: Color32) {
    let steps = 10;
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let r = radius * (1.0 + 0.55 * glow * (1.0 - t));
        let a = (18.0 + 40.0 * t) * (0.4 + 0.6 * glow);
        p.circle_filled(center, r, core.gamma_multiply(a / 255.0 * 2.0).linear_multiply(0.5));
    }
    p.circle_filled(center, radius, core);
    p.circle_filled(center + vec2(-radius * 0.25, -radius * 0.3), radius * 0.55, Color32::from_white_alpha(46));
    let size = radius * 1.05;
    pointer(p, center - vec2(size * 0.42, size * 0.42), size, pointer_fill, None);
}

pub fn mic(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let w = size * 0.36;
    let h = size * 0.56;
    let body = Rect::from_center_size(c - vec2(0.0, size * 0.12), vec2(w, h));
    p.rect_filled(body, w / 2.0, color);
    let st = Stroke::new(size * 0.09, color);
    let r = size * 0.32;
    let cy = c.y - size * 0.05;
    let arc: Vec<Pos2> = (0..=16)
        .map(|i| {
            let a = std::f32::consts::PI * (i as f32 / 16.0);
            pos2(c.x + r * a.cos(), cy + r * a.sin())
        })
        .collect();
    p.add(Shape::line(arc, st));
    p.line_segment([pos2(c.x, cy + r), pos2(c.x, c.y + size * 0.42)], st);
}

pub fn arrow_up(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let st = Stroke::new(size * 0.12, color);
    let top = c - vec2(0.0, size * 0.34);
    p.line_segment([c + vec2(0.0, size * 0.34), top], st);
    p.add(Shape::line(
        vec![top + vec2(-size * 0.28, size * 0.28), top, top + vec2(size * 0.28, size * 0.28)],
        st,
    ));
}

pub fn stop_square(p: &Painter, c: Pos2, size: f32, color: Color32) {
    p.rect_filled(Rect::from_center_size(c, vec2(size * 0.36, size * 0.36)), size * 0.06, color);
}

/// Two rounded bars.
pub fn pause(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let bar = vec2(size * 0.15, size * 0.46);
    for dx in [-size * 0.13, size * 0.13] {
        p.rect_filled(Rect::from_center_size(c + vec2(dx, 0.0), bar), bar.x * 0.45, color);
    }
}

pub fn sliders(p: &Painter, c: Pos2, size: f32, color: Color32, bg: Color32) {
    let st = Stroke::new(size * 0.08, color);
    for (dy, kx) in [(-0.2, 0.15), (0.2, -0.18)] {
        let y = c.y + dy * size;
        p.line_segment([pos2(c.x - size * 0.36, y), pos2(c.x + size * 0.36, y)], st);
        let k = pos2(c.x + kx * size, y);
        p.circle_filled(k, size * 0.11, bg);
        p.circle_stroke(k, size * 0.11, st);
    }
}

pub fn chevron(p: &Painter, c: Pos2, size: f32, color: Color32, up: bool) {
    let st = Stroke::new(size * 0.1, color);
    let d = if up { -1.0 } else { 1.0 };
    p.add(Shape::line(
        vec![
            c + vec2(-size * 0.25, -d * size * 0.12),
            c + vec2(0.0, d * size * 0.13),
            c + vec2(size * 0.25, -d * size * 0.12),
        ],
        st,
    ));
}

pub fn plus(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let st = Stroke::new(size * 0.09, color);
    p.line_segment([c - vec2(size * 0.3, 0.0), c + vec2(size * 0.3, 0.0)], st);
    p.line_segment([c - vec2(0.0, size * 0.3), c + vec2(0.0, size * 0.3)], st);
}

pub fn close(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let st = Stroke::new(size * 0.09, color);
    let d = size * 0.22;
    p.line_segment([c + vec2(-d, -d), c + vec2(d, d)], st);
    p.line_segment([c + vec2(-d, d), c + vec2(d, -d)], st);
}

/// A speech bubble (open the chat window).
pub fn chat_bubble(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let st = Stroke::new(size * 0.085, color);
    let r = Rect::from_center_size(c - vec2(0.0, size * 0.06), vec2(size * 0.7, size * 0.52));
    p.rect_stroke(r, size * 0.16, st, egui::StrokeKind::Middle);
    let tail = vec![
        pos2(r.left() + size * 0.14, r.bottom() - size * 0.02),
        pos2(r.left() + size * 0.08, r.bottom() + size * 0.17),
        pos2(r.left() + size * 0.3, r.bottom() - size * 0.02),
    ];
    p.add(Shape::convex_polygon(tail, color, Stroke::NONE));
}

/// Sidebar toggle: a rounded window with a left pane.
pub fn sidebar(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let st = Stroke::new(size * 0.08, color);
    let r = Rect::from_center_size(c, vec2(size * 0.72, size * 0.6));
    p.rect_stroke(r, size * 0.12, st, egui::StrokeKind::Middle);
    let x = r.left() + size * 0.25;
    p.line_segment([pos2(x, r.top()), pos2(x, r.bottom())], st);
}

/// New chat: a square with a pencil.
pub fn compose(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let st = Stroke::new(size * 0.08, color);
    let r = Rect::from_center_size(c + vec2(-size * 0.04, size * 0.04), vec2(size * 0.6, size * 0.6));
    p.add(Shape::line(
        vec![
            pos2(r.center().x, r.top()),
            pos2(r.left(), r.top()),
            pos2(r.left(), r.bottom()),
            pos2(r.right(), r.bottom()),
            pos2(r.right(), r.center().y),
        ],
        st,
    ));
    let a = c + vec2(size * 0.32, -size * 0.32);
    let b = c + vec2(-size * 0.02, size * 0.02);
    p.line_segment([a, b], Stroke::new(size * 0.11, color));
}

/// A small monitor with a pointer: "use the computer".
pub fn computer(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let st = Stroke::new(size * 0.08, color);
    let r = Rect::from_center_size(c - vec2(0.0, size * 0.08), vec2(size * 0.72, size * 0.48));
    p.rect_stroke(r, size * 0.07, st, egui::StrokeKind::Middle);
    p.line_segment([pos2(c.x, r.bottom()), pos2(c.x, r.bottom() + size * 0.14)], st);
    p.line_segment(
        [pos2(c.x - size * 0.18, r.bottom() + size * 0.16), pos2(c.x + size * 0.18, r.bottom() + size * 0.16)],
        st,
    );
    pointer(p, r.center() - vec2(size * 0.08, size * 0.1), size * 0.3, color, None);
}

/// A gear (settings).
pub fn gear(p: &Painter, c: Pos2, size: f32, color: Color32, bg: Color32) {
    let teeth = 8;
    let (ro, ri) = (size * 0.4, size * 0.29);
    let n = teeth * 4;
    let pts: Vec<Pos2> = (0..n)
        .map(|i| {
            let a = std::f32::consts::TAU * (i as f32 + 0.5) / n as f32;
            let r = if (i / 2) % 2 == 0 { ro } else { ri };
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    p.add(Shape::closed_line(pts, Stroke::new(size * 0.075, color)));
    p.circle_filled(c, size * 0.13, bg);
    p.circle_stroke(c, size * 0.13, Stroke::new(size * 0.075, color));
}

/// The application icon (Dock / taskbar): a rounded light tile with a
/// glowing blue orb and a navy pointer. Rendered per pixel.
pub fn app_icon(size: u32) -> egui::IconData {
    let n = size as f32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let corner = n * 0.225;
    let margin = n * 0.06;
    let center = (n / 2.0, n / 2.0 + n * 0.01);
    let orb_r = n * 0.30;
    // Pointer triangle halves in icon space.
    let s = n * 0.26 / 20.0;
    let tip = (center.0 - n * 0.115, center.1 - n * 0.115);
    let pt = |x: f32, y: f32| (tip.0 + x * s, tip.1 + y * s);
    let tri1 = [pt(0.0, 0.0), pt(18.0, 7.0), pt(9.5, 9.5)];
    let tri2 = [pt(0.0, 0.0), pt(9.5, 9.5), pt(7.0, 18.0)];

    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Rounded-square tile with antialiased edge.
            let (lx, ly) = (fx - margin, fy - margin);
            let inner = n - 2.0 * margin;
            let dx = (corner - lx).max(lx - (inner - corner)).max(0.0);
            let dy = (corner - ly).max(ly - (inner - corner)).max(0.0);
            let dist = (dx * dx + dy * dy).sqrt() - corner;
            let inside_tile = lx >= 0.0 && ly >= 0.0 && lx <= inner && ly <= inner;
            let tile_a = if inside_tile { (0.5 - dist).clamp(0.0, 1.0) } else { 0.0 };
            if tile_a <= 0.0 {
                continue;
            }
            // Tile: white to pale blue.
            let t = fy / n;
            let mut c = [
                lerp(250.0, 226.0, t),
                lerp(252.0, 236.0, t),
                lerp(255.0, 252.0, t),
            ];
            // Orb glow.
            let d = ((fx - center.0).powi(2) + (fy - center.1).powi(2)).sqrt();
            let glow = (1.0 - (d / (orb_r * 1.55))).clamp(0.0, 1.0).powf(1.6);
            c = mix(c, [96.0, 180.0, 250.0], glow * 0.85);
            if d < orb_r {
                let k = d / orb_r;
                let core = [
                    lerp(56.0, 96.0, k),
                    lerp(130.0, 200.0, k),
                    lerp(246.0, 252.0, k),
                ];
                let edge = (orb_r - d).clamp(0.0, 1.0);
                c = mix(c, core, edge);
            }
            // Pointer.
            let p = (fx, fy);
            if in_tri(p, &tri1) || in_tri(p, &tri2) {
                let k = ((fy - tip.1) / (n * 0.26)).clamp(0.0, 1.0);
                c = [lerp(11.0, 8.0, k), lerp(70.0, 30.0, k), lerp(140.0, 90.0, k)];
            }
            let i = ((y * size + x) * 4) as usize;
            rgba[i] = c[0] as u8;
            rgba[i + 1] = c[1] as u8;
            rgba[i + 2] = c[2] as u8;
            rgba[i + 3] = (tile_a * 255.0) as u8;
        }
    }
    egui::IconData { rgba, width: size, height: size }
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

fn in_tri(p: (f32, f32), t: &[(f32, f32); 3]) -> bool {
    let sign = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| (a.0 - c.0) * (b.1 - c.1) - (b.0 - c.0) * (a.1 - c.1);
    let d1 = sign(p, t[0], t[1]);
    let d2 = sign(p, t[1], t[2]);
    let d3 = sign(p, t[2], t[0]);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_has_opaque_center_and_clear_corner() {
        let icon = super::app_icon(64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        let alpha = |x: usize, y: usize| icon.rgba[(y * 64 + x) * 4 + 3];
        assert_eq!(alpha(32, 32), 255);
        assert_eq!(alpha(0, 0), 0);
    }
}
