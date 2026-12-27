use eframe::egui::{self, pos2, vec2, Color32, Rect, Sense, Ui};

pub const VIOLET: Color32 = Color32::from_rgb(124, 58, 237);
pub const PINK: Color32 = Color32::from_rgb(217, 87, 159);
pub const INK: Color32 = Color32::from_rgb(23, 18, 31);
pub const LILAC: Color32 = Color32::from_rgb(240, 234, 251);
pub const SIDE: Color32 = Color32::from_rgb(247, 244, 253);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.all_styles_mut(|s| {
        s.spacing.button_padding = vec2(14.0, 8.0);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.animation_time = 0.2;
        let v = &mut s.visuals;
        v.override_text_color = Some(INK);
        v.selection.bg_fill = Color32::from_rgb(214, 196, 250);
        v.extreme_bg_color = Color32::WHITE;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
            w.corner_radius = 14.into();
            w.weak_bg_fill = LILAC;
        }
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(228, 216, 252);
        v.widgets.hovered.expansion = 2.0;
        v.widgets.active.expansion = -1.0;
    });
}

pub fn card(fill: Color32) -> egui::Frame {
    egui::Frame::new().fill(fill).corner_radius(20).inner_margin(14)
}

pub fn primary(text: &str, fill: Color32) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE)).fill(fill)
}

pub fn backdrop(ui: &Ui) {
    let r = ui.ctx().screen_rect();
    let mut m = egui::Mesh::default();
    let (top, bottom) = (SIDE, Color32::from_rgb(226, 210, 249));
    for (p, c) in [(r.left_top(), top), (r.right_top(), top), (r.right_bottom(), bottom), (r.left_bottom(), bottom)] {
        m.colored_vertex(p, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    ui.painter().add(m);
}

pub fn orb(ui: &mut Ui, size: f32, active: bool) {
    let (rect, _): (Rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let t = if active { ui.ctx().request_repaint(); ui.input(|i| i.time) as f32 * 1.6 } else { 0.0 };
    let (c, r) = (rect.center(), size / 2.0);
    ui.painter().circle_filled(c, r, VIOLET);
    for (k, col) in [PINK, Color32::from_rgb(91, 22, 214), Color32::from_rgb(235, 196, 228)].iter().enumerate() {
        let a = t + k as f32 * 2.1;
        let p = pos2(c.x + a.cos() * r * 0.3, c.y + a.sin() * r * 0.3);
        ui.painter().circle_filled(p, r * 0.68, col.gamma_multiply(0.45));
    }
}
