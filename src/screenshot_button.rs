use eframe::egui::{Color32, Rect, Ui};

use crate::paint::Card;

pub(crate) fn draw(card: &Card, x: f32, y: f32, color: Color32) {
    for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
        let corner = (x + dx * 5.5, y + dy * 5.0);
        card.seg(corner, (x + dx * 2.3, corner.1), 1.25, color);
        card.seg(corner, (corner.0, y + dy * 1.8), 1.25, color);
    }
    card.circle(x, y, 0.85, color);
}

pub(crate) fn tile(ui: &Ui, rect: Rect) {
    ui.painter().rect_filled(rect, rect.width()/4.0, Color32::from_rgb(44,122,165));
    let center = rect.center();
    let card = Card::new(ui, center, rect).scaled(0.0, 0.0, rect.width()/16.0);
    draw(&card, 0.0, 0.0, Color32::WHITE);
}
