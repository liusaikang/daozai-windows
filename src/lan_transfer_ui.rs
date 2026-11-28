//! 扫码传文件的岛上详情页。

#![cfg(all(windows, feature = "lite"))]

use crate::app::{App, Cmd};
use crate::paint::{self, Card, H};
use crate::theme::{self, W};
use eframe::egui::{self, Color32};
use qrcode::{Color, QrCode};
use std::time::{Duration, Instant};

pub(crate) const SETTINGS_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">
  <rect x=".5" y=".5" width="31" height="31" rx="8" fill="#27735D"/>
  <rect x="1" y="1" width="30" height="30" rx="7.5" fill="none" stroke="white" stroke-opacity=".12"/>
  <path d="M8 13V8h5m6 0h5v5m0 6v5h-5m-6 0H8v-5M12 16h8" fill="none" stroke="white" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"##;

const QR_CACHE: &str = "lan-transfer-qr";
const QR_SIZE: f32 = 144.0;

#[derive(Clone)]
struct SessionQr {
    url: String,
    image: Option<(usize, egui::TextureHandle)>,
}

impl SessionQr {
    fn for_url(ctx: &egui::Context, url: &str) -> Self {
        let id = egui::Id::new(QR_CACHE);
        if let Some(cached) = ctx.data(|data| data.get_temp::<Self>(id)) {
            if cached.url == url {
                return cached;
            }
        }

        let image = QrCode::new(url.as_bytes()).ok().map(|code| {
            // The white quiet zone must be at least four modules on each side.
            const QUIET_ZONE: usize = 4;
            let width = code.width();
            let side = width + 2 * QUIET_ZONE;
            let mut pixels = egui::ColorImage::new([side, side], Color32::WHITE);
            for y in 0..width {
                for x in 0..width {
                    if code[(x, y)] == Color::Dark {
                        pixels.pixels[(y + QUIET_ZONE) * side + x + QUIET_ZONE] = Color32::BLACK;
                    }
                }
            }
            let texture = ctx.load_texture(QR_CACHE, pixels, egui::TextureOptions::NEAREST);
            (side, texture)
        });
        let qr = Self {
            url: url.into(),
            image,
        };
        ctx.data_mut(|data| data.insert_temp(id, qr.clone()));
        qr
    }

    fn paint(&self, c: &Card) {
        let Some((side, texture)) = &self.image else {
            c.centered_text(115.0, 116.0, "请复制链接", 12.0, W::Regular, theme::GRAY, H::Center);
            return;
        };

        // Snap each module to whole physical pixels so the QR stays sharp at odd DPI settings.
        let ppp = c.ui.ctx().pixels_per_point();
        let module_px = (QR_SIZE * c.s * ppp / *side as f32).floor().max(1.0);
        let size = module_px * *side as f32 / ppp;
        let corner = c.pos(115.0, 116.0) - egui::Vec2::splat(size / 2.0);
        let corner = egui::pos2((corner.x * ppp).round() / ppp, (corner.y * ppp).round() / ppp);
        c.painter.image(
            texture.id(),
            egui::Rect::from_min_size(corner, egui::Vec2::splat(size)),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
}

fn receiver_button(
    c: &Card,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    label: &str,
    primary: bool,
) -> bool {
    let (base, hover) = if primary {
        (Color32::from_rgb(31, 110, 87), Color32::from_rgb(40, 130, 102))
    } else {
        (theme::BTN, theme::BTN_HOVER)
    };
    let (response, button) = paint::capsule(c, x, y, width, height, label, base, hover);
    button.centered_text(x + width / 2.0, y + height / 2.0, label, 12.0, W::Semibold, theme::WHITE, H::Center);
    response.clicked()
}

impl App {
    pub(crate) fn page_transfer(&mut self, c: &Card) {
        let ctx = c.ui.ctx();
        if let Some(info) = self.transfer_info() {
            SessionQr::for_url(ctx, &info.url).paint(c);
            let remaining = info.expires_at.saturating_duration_since(Instant::now());
            let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
            let clock = format!("{:02}:{:02}", seconds / 60, seconds % 60);

            c.circle(214.0, 57.0, 3.0, theme::SOFT_GREEN);
            c.centered_text(223.0, 57.0, "正在接收", 12.0, W::Semibold, theme::SOFT_GREEN, H::Left);
            c.centered_text(210.0, 87.0, "用手机相机扫描二维码", 13.0, W::Semibold, theme::WHITE, H::Left);
            c.centered_text(210.0, 106.0, "手机和电脑需连接同一网络", 11.0, W::Regular, theme::GRAY, H::Left);
            c.centered_text(210.0, 132.0, &format!("剩余 {clock}"), 13.0, W::Semibold, theme::WHITE, H::Left);

            if receiver_button(c, 210.0, 154.0, 79.0, 28.0, "停止接收", false) {
                self.stop_transfer();
            } else if receiver_button(c, 297.0, 154.0, 79.0, 28.0, "复制链接", false) {
                self.pending.push(Cmd::Copy(info.url.clone()));
            }
            if c.live && !remaining.is_zero() {
                let until_next_second = remaining.subsec_nanos();
                ctx.request_repaint_after(if until_next_second == 0 {
                    Duration::from_secs(1)
                } else {
                    Duration::from_nanos(u64::from(until_next_second))
                });
            }
        } else {
            ctx.data_mut(|data| data.remove::<SessionQr>(egui::Id::new(QR_CACHE)));
            c.fill(43.0, 48.0, 333.0, 137.0, 13.0, theme::CARD);
            c.centered_text(209.5, 76.0, "手机和电脑需连接同一网络", 13.0, W::Semibold, theme::WHITE, H::Center);
            c.centered_text(209.5, 97.0, "开始接收后，用手机相机扫码上传", 11.0, W::Regular, theme::GRAY, H::Center);
            if receiver_button(c, 158.5, 117.0, 102.0, 32.0, "开始接收", true) {
                self.start_transfer(ctx);
            }
            let limits = format!(
                "开放 {} 分钟 · 单文件上限 {} MiB",
                self.settings.transfer.minutes, self.settings.transfer.file_limit_mib
            );
            c.centered_text(209.5, 166.0, &limits, 10.5, W::Regular, theme::GRAY, H::Center);
        }

        let status = self.transfer_status();
        if !status.is_empty() {
            let short = c.fit(status, 11.0, W::Regular, 333.0);
            c.centered_text(209.5, 197.0, &short, 11.0, W::Regular, theme::GRAY, H::Center);
            if short != status {
                c.hit(43.0, 190.0, 333.0, 14.0, "transfer-status")
                    .on_hover_text(status);
            }
        }

        let directory = self.transfer_info().map_or_else(
            || self.transfer_directory(),
            |info| info.directory.clone(),
        );
        let path = format!("保存到 {}", directory.display());
        let short = c.fit(&path, 11.0, W::Regular, 231.0);
        c.centered_text(43.0, 222.0, &short, 11.0, W::Regular, theme::GRAY, H::Left);
        if short != path {
            c.hit(43.0, 213.0, 231.0, 18.0, "transfer-directory")
                .on_hover_text(path);
        }
        if receiver_button(c, 278.0, 209.0, 98.0, 26.0, "打开接收目录", false) {
            if directory.is_dir() {
                self.pending.push(Cmd::Open(directory));
            } else {
                self.say("接收目录会在开始接收时创建");
            }
        }
    }
}
