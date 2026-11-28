//! 资源监控的岛上指示条和详情页。

use crate::app::App;
use crate::paint::{Card, H};
use crate::resource_monitor::{Options, Snapshot};
use crate::theme::{self, W};
use eframe::egui::Color32;

#[cfg(all(windows, feature = "lite"))]
pub(crate) const SETTINGS_ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32">
  <rect x=".5" y=".5" width="31" height="31" rx="8" fill="#316D9D"/>
  <rect x="1" y="1" width="30" height="30" rx="7.5" fill="none" stroke="white" stroke-opacity=".12"/>
  <path d="M8 20v3m8-10v10m8-15v15" fill="none" stroke="white" stroke-width="3.5" stroke-linecap="round"/>
</svg>"##;

fn memory_color(data: &Snapshot) -> Color32 {
    if data.memory_warning {
        theme::YELLOW
    } else {
        theme::SOFT_GREEN
    }
}

/// `x` and `y` are the center of the 26-point slot.
pub(crate) fn badge(c: &Card, x: f32, y: f32, options: Options, data: Snapshot) {
    let bars = [
        (options.cpu, data.cpu, theme::CYAN),
        (
            options.memory,
            data.memory.as_ref().map(|memory| memory.percent),
            memory_color(&data),
        ),
        (options.gpu, data.gpu, theme::BLUE),
    ];
    let bars = bars.into_iter().filter(|(enabled, _, _)| *enabled);
    let width = 4.0;
    let gap = 3.0;
    let height = 12.0;
    let start = x + (gap - (width + gap) * bars.clone().count() as f32) / 2.0;
    for (i, (_, percent, color)) in bars.enumerate() {
        let left = start + (width + gap) * i as f32;
        let bottom = y + height / 2.0;
        c.fill(left, bottom - height, width, height, 2.0, Color32::from_gray(62));
        if let Some(percent) = percent {
            let used = (height * percent.clamp(0.0, 100.0) / 100.0).max(2.0);
            c.fill(left, bottom - used, width, used, 2.0, color);
        }
    }
}

impl App {
    pub(crate) fn page_resources(&self, c: &Card) {
        let options = &self.settings.resources;
        let data = self.resource_snapshot();
        let memory = data.memory.as_ref();
        const GIB: f64 = (1_u64 << 30) as f64;
        let memory_detail = memory.map(|memory| {
            format!(
                "{:.1} / {:.1} GiB",
                memory.used_bytes as f64 / GIB,
                memory.total_bytes as f64 / GIB,
            )
        });
        let metrics = [
            (
                options.cpu,
                "CPU",
                data.cpu,
                theme::CYAN,
                if data.cpu.is_none() { "暂无 CPU 读数" } else { "" },
            ),
            (
                options.memory,
                "内存",
                memory.map(|memory| memory.percent),
                memory_color(&data),
                memory_detail.as_deref().unwrap_or("暂无内存读数"),
            ),
            (
                options.gpu,
                "GPU",
                data.gpu,
                theme::BLUE,
                if data.gpu.is_none() { "GPU 数据不可用" } else { "" },
            ),
        ];
        let metrics = metrics.into_iter().filter(|(enabled, ..)| *enabled);
        let count = metrics.clone().count();
        if count == 0 {
            c.centered_text(
                209.5,
                84.0,
                "所有监控指标均已关闭",
                13.0,
                W::Regular,
                theme::GRAY,
                H::Center,
            );
            return;
        }

        let gap = 8.0;
        let width = (333.0 + gap) / count as f32 - gap;
        for (i, (_, name, percent, accent, detail)) in metrics.enumerate() {
            let x = 43.0 + (width + gap) * i as f32;
            c.fill(x, 45.0, width, 77.0, 11.0, theme::CARD);
            c.centered_text(x + 11.0, 59.0, name, 11.0, W::Semibold, theme::GRAY, H::Left);
            if accent == theme::YELLOW {
                c.centered_text(x + width - 11.0, 59.0, "偏高", 10.0, W::Regular, accent, H::Right);
            }

            let value = percent.map_or_else(|| "—".to_owned(), |value| format!("{value:.0}%"));
            let value_color = if percent.is_some() { accent } else { theme::DIM };
            c.centered_text(x + 11.0, 79.0, &value, 22.0, W::Bold, value_color, H::Left);
            let detail = c.fit(detail, 10.0, W::Regular, width - 22.0);
            c.centered_text(x + 11.0, 98.0, &detail, 10.0, W::Regular, theme::GRAY, H::Left);

            let track_width = width - 22.0;
            c.fill(x + 11.0, 110.0, track_width, 3.0, 1.5, theme::TRACK);
            if let Some(percent) = percent.filter(|percent| *percent > 0.0) {
                c.fill(
                    x + 11.0,
                    110.0,
                    track_width * percent.min(100.0) / 100.0,
                    3.0,
                    1.5,
                    accent,
                );
            }
        }
    }
}
