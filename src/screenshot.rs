//! Capture the desktop only after the user clicks the screenshot button.
use std::{cell::RefCell, path::PathBuf, sync::Arc};

use image::RgbaImage;
use windows::core::{w, PCWSTR};
use windows::Win32::{
    Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, SetFocus},
        WindowsAndMessaging::*,
    },
};

use crate::tray::Event;

#[path = "capture_ocr.rs"]
mod ocr;

const OVERLAY: PCWSTR = w!("AlgScreenshotSelection");
const PIN: PCWSTR = w!("AlgScreenshotPin");
static IMAGE_ACTION: crate::resources::Lane = crate::resources::Lane::new("alg-screenshot", 1);
type Report = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Clone, Copy)]
enum Action {
    Pin,
    Save,
    Text,
    Cancel,
}

const BUTTONS: [(Action, &str); 4] = [
    (Action::Pin, "贴图"),
    (Action::Save, "置物架"),
    (Action::Text, "复制文字"),
    (Action::Cancel, ""),
];

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

pub(crate) fn start(owner: HWND, product_name: String, report: impl Fn(Event) + Send + Sync + 'static) {
    if SESSION.with(|slot| slot.borrow().is_some()) {
        return;
    }
    let report: Report = Arc::new(report);
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Capture after any pending changes to the island have reached the desktop.
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        let result = open_overlay(owner, product_name, report.clone());
        if !previous.0.is_null() {
            SetThreadDpiAwarenessContext(previous);
        }
        if let Err(error) = result {
            report(Event::ScreenshotStatus(format!("无法开始截图：{error}")));
        }
    }
}

unsafe fn open_overlay(owner: HWND, product_name: String, report: Report) -> windows::core::Result<()> {
    let hinst = HINSTANCE(GetModuleHandleW(None)?.0);
    let mut cursor = POINT::default();
    GetCursorPos(&mut cursor)?;
    let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    GetMonitorInfoW(monitor, &mut info).ok()?;
    let bounds = info.rcMonitor;
    let picture = Picture::capture(bounds)?;
    let mut shaded = picture.clone();
    for pixel in shaded.bgra.chunks_exact_mut(4) {
        for value in &mut pixel[..3] {
            *value = (*value as u16 * 58 / 100) as u8;
        }
    }
    let frame = PaintFrame::new(picture.size)?;
    let wc = WNDCLASSW {
        lpfnWndProc: Some(overlay_proc),
        hInstance: hinst,
        hCursor: LoadCursorW(None, IDC_CROSS)?,
        lpszClassName: OVERLAY,
        ..Default::default()
    };
    let _ = RegisterClassW(&wc);
    let title: Vec<u16> = format!("{product_name} 截图\0").encode_utf16().collect();
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        OVERLAY,
        PCWSTR(title.as_ptr()),
        WS_POPUP,
        bounds.left,
        bounds.top,
        width(bounds),
        height(bounds),
        owner,
        None,
        hinst,
        None,
    )?;
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
    SESSION.with(|slot| {
        *slot.borrow_mut() = Some(Session {
            owner, product_name, report, bounds, work: info.rcWork, picture, shaded, frame, dpi,
            anchor: None, selection: None, hovered: None,
        });
    });
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let _ = SetFocus(hwnd);
    Ok(())
}

#[derive(Clone)]
struct Picture {
    size: [i32; 2],
    bgra: Vec<u8>,
}

struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) { unsafe { ReleaseDC(None, self.0); } }
}

struct MemoryDc(HDC);
impl Drop for MemoryDc {
    fn drop(&mut self) { unsafe { let _ = DeleteDC(self.0); } }
}

struct GdiObject(HGDIOBJ);
impl Drop for GdiObject {
    fn drop(&mut self) { unsafe { let _ = DeleteObject(self.0); } }
}

struct PaintFrame {
    memory: MemoryDc,
    _bitmap: GdiObject,
    previous: HGDIOBJ,
}

impl PaintFrame {
    unsafe fn new([w, h]: [i32; 2]) -> windows::core::Result<Self> {
        let screen = ScreenDc(GetDC(None));
        if screen.0.is_invalid() {
            return Err(windows::core::Error::from_win32());
        }
        let memory = MemoryDc(CreateCompatibleDC(screen.0));
        if memory.0.is_invalid() {
            return Err(windows::core::Error::from_win32());
        }
        let bitmap = GdiObject(CreateCompatibleBitmap(screen.0, w, h).into());
        if bitmap.0.is_invalid() {
            return Err(windows::core::Error::from_win32());
        }
        let previous = SelectObject(memory.0, bitmap.0);
        if previous.is_invalid() {
            return Err(windows::core::Error::from_win32());
        }
        Ok(Self { memory, _bitmap: bitmap, previous })
    }
}

impl Drop for PaintFrame {
    fn drop(&mut self) { unsafe { SelectObject(self.memory.0, self.previous); } }
}

impl Picture {
    unsafe fn capture(bounds: RECT) -> windows::core::Result<Self> {
        let size = [width(bounds), height(bounds)];
        // DIBs use signed dimensions and four bytes per pixel. Bound the allocation before calling GDI.
        let bytes = match size {
            [w @ 1..=16384, h @ 1..=16384] if w * h <= 40_000_000 => (w * h * 4) as usize,
            _ => return Err(windows::core::Error::new(windows::core::HRESULT(0x80070057u32 as i32), "显示器分辨率超出截图范围")),
        };
        let screen = ScreenDc(GetDC(None));
        if screen.0.is_invalid() {
            return Err(windows::core::Error::from_win32());
        }
        let memory = MemoryDc(CreateCompatibleDC(screen.0));
        if memory.0.is_invalid() {
            return Err(windows::core::Error::from_win32());
        }
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(screen.0, &bitmap_info(size), DIB_RGB_COLORS, &mut bits, None, 0)?;
        let _bitmap = GdiObject(bitmap.into());
        let previous = SelectObject(memory.0, bitmap);
        if previous.is_invalid() {
            return Err(windows::core::Error::from_win32());
        }
        let copied = BitBlt(memory.0, 0, 0, size[0], size[1], screen.0, bounds.left, bounds.top, SRCCOPY | CAPTUREBLT);
        let _ = GdiFlush();
        SelectObject(memory.0, previous);
        copied?;
        Ok(Self { size, bgra: std::slice::from_raw_parts(bits.cast::<u8>(), bytes).to_vec() })
    }

    fn crop(&self, area: RECT) -> Self {
        let size = [width(area), height(area)];
        let mut bgra = Vec::with_capacity((size[0] * size[1] * 4) as usize);
        for y in area.top..area.bottom {
            let start = (y * self.size[0] + area.left) as usize * 4;
            bgra.extend_from_slice(&self.bgra[start..start + size[0] as usize * 4]);
        }
        Self { size, bgra }
    }

    fn into_rgba(mut self) -> RgbaImage {
        for pixel in self.bgra.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        RgbaImage::from_raw(self.size[0] as u32, self.size[1] as u32, self.bgra)
            .expect("a picture contains exactly four bytes per pixel")
    }

    unsafe fn paint(&self, dc: HDC, target: RECT) {
        StretchDIBits(
            dc, target.left, target.top, width(target), height(target),
            0, 0, self.size[0], self.size[1], Some(self.bgra.as_ptr().cast()),
            &bitmap_info(self.size), DIB_RGB_COLORS, SRCCOPY,
        );
    }
}

fn bitmap_info([w, h]: [i32; 2]) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn width(rect: RECT) -> i32 { rect.right - rect.left }
fn height(rect: RECT) -> i32 { rect.bottom - rect.top }

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x + w, bottom: y + h }
}

fn selection(a: POINT, b: POINT, [w, h]: [i32; 2]) -> RECT {
    RECT {
        left: a.x.min(b.x).clamp(0, w),
        top: a.y.min(b.y).clamp(0, h),
        right: a.x.max(b.x).clamp(0, w),
        bottom: a.y.max(b.y).clamp(0, h),
    }
}

fn contains(area: RECT, p: POINT) -> bool {
    p.x >= area.left && p.x < area.right && p.y >= area.top && p.y < area.bottom
}

struct Session {
    owner: HWND,
    product_name: String,
    report: Report,
    bounds: RECT,
    work: RECT,
    picture: Picture,
    shaded: Picture,
    frame: PaintFrame,
    dpi: u32,
    anchor: Option<POINT>,
    selection: Option<RECT>,
    hovered: Option<usize>,
}

struct Toolbar {
    panel: RECT,
    buttons: [RECT; 4],
}

impl Toolbar {
    fn place(selected: RECT, [w, h]: [i32; 2], scale: impl Fn(i32) -> i32) -> Self {
        let margin = scale(8).min(w / 4).min(h / 4);
        let panel_w = scale(310).min(w - margin * 2);
        let panel_h = scale(40).min(h - margin * 2);
        let x = (selected.right - panel_w).clamp(margin, w - panel_w - margin);
        let below = selected.bottom + margin;
        let y = if below + panel_h + margin <= h {
            below
        } else {
            (selected.top - margin - panel_h).clamp(margin, h - panel_h - margin)
        };
        let panel = rect(x, y, panel_w, panel_h);
        let padding = scale(4).min(panel_w / 8).min(panel_h / 4);
        let inner = panel_w - padding * 2;
        let cuts = [0, 74, 160, 263, 302].map(|n| x + padding + inner * n / 302);
        let buttons = std::array::from_fn(|i| {
            rect(cuts[i], y + padding, cuts[i + 1] - cuts[i], panel_h - padding * 2)
        });
        Self { panel, buttons }
    }
}

impl Session {
    fn scale(&self, px: i32) -> i32 {
        (px * self.dpi as i32 + 48) / 96
    }

    fn toolbar(&self) -> Option<Toolbar> {
        let selected = self.selection.filter(|r| width(*r) >= 2 && height(*r) >= 2)?;
        if self.anchor.is_some() {
            return None;
        }
        Some(Toolbar::place(selected, self.picture.size, |px| self.scale(px)))
    }

    fn button_at(&self, p: POINT) -> Option<usize> {
        self.toolbar()?.buttons.iter().position(|area| contains(*area, p))
    }

    fn size_badge(&self, selected: RECT) -> RECT {
        let [w, h] = self.picture.size;
        let gap = self.scale(6).min(w / 4);
        let badge_w = self.scale(114).min(w - gap * 2);
        let badge_h = self.scale(24).min(h);
        let x = selected.left.clamp(gap, w - badge_w - gap);
        let above = selected.top - gap - badge_h;
        let y = if above >= 0 { above } else { selected.top + gap };
        rect(x, y.clamp(0, h - badge_h), badge_w, badge_h)
    }

    fn drag_repaint(&self, selected: RECT) -> RECT {
        enclosing(selected, self.size_badge(selected))
    }

    unsafe fn paint(&self, screen: HDC, update: RECT) {
        if width(update) <= 0 || height(update) <= 0 { return; }
        let dc = self.frame.memory.0;
        let saved = SaveDC(dc);
        if saved == 0 { return; }
        IntersectClipRect(dc, update.left, update.top, update.right, update.bottom);
        self.paint_frame(dc);
        let _ = RestoreDC(dc, saved);
        let _ = BitBlt(screen, update.left, update.top, width(update), height(update),
            dc, update.left, update.top, SRCCOPY);
    }

    unsafe fn paint_frame(&self, dc: HDC) {
        let [w, h] = self.picture.size;
        let full = rect(0, 0, w, h);
        self.shaded.paint(dc, full);
        if let Some(selected) = self.selection {
            if width(selected) > 0 && height(selected) > 0 {
                let saved_dc = SaveDC(dc);
                if saved_dc != 0 {
                    IntersectClipRect(dc, selected.left, selected.top, selected.right, selected.bottom);
                    self.picture.paint(dc, full);
                    let _ = RestoreDC(dc, saved_dc);
                }
                self.paint_selection(dc, selected);
            }
        }
        let font = GdiObject(CreateFontW(
            -self.scale(13), 0, 0, 0, 500, 0, 0, 0, DEFAULT_CHARSET.0 as u32,
            0, 0, CLEARTYPE_QUALITY.0 as u32, 0, w!("Microsoft YaHei UI"),
        ).into());
        let previous = SelectObject(dc, font.0);
        SetBkMode(dc, TRANSPARENT);
        if let Some(toolbar) = self.toolbar() {
            self.paint_toolbar(dc, toolbar);
        } else if self.anchor.is_some() {
            if let Some(area) = self.selection.filter(|r| width(*r) > 0 && height(*r) > 0) {
                let badge = self.size_badge(area);
                rounded_fill(dc, badge, self.scale(7), 0x181b22);
                label(dc, badge, &format!("{} × {}", width(area), height(area)), 0xf0f3fa, DT_CENTER);
            }
        } else {
            let size = self.scale(194).min(w);
            let hint = rect((w - size) / 2, self.scale(24), size, self.scale(32));
            rounded_fill(dc, hint, self.scale(9), 0x181b22);
            label(dc, hint, "拖动选区  ·  Esc 取消", 0xf0f3fa, DT_CENTER);
        }
        if !previous.is_invalid() {
            SelectObject(dc, previous);
        }
    }

    unsafe fn paint_selection(&self, dc: HDC, selected: RECT) {
        let outline = GdiObject(CreateSolidBrush(rgb(0x6c9df2)).into());
        FrameRect(dc, &selected, HBRUSH(outline.0.0));
        let arm = self.scale(10).min(width(selected) / 2).min(height(selected) / 2);
        let thickness = self.scale(2).min(arm);
        for x in [selected.left, selected.right - arm] {
            let vertical = if x == selected.left { x } else { selected.right - thickness };
            for y in [selected.top, selected.bottom - arm] {
                let horizontal = if y == selected.top { y } else { selected.bottom - thickness };
                fill(dc, rect(x, horizontal, arm, thickness), 0xc8dfff);
                fill(dc, rect(vertical, y, thickness, arm), 0xc8dfff);
            }
        }
    }

    unsafe fn paint_toolbar(&self, dc: HDC, toolbar: Toolbar) {
        let radius = self.scale(11);
        rounded_fill(dc, toolbar.panel, radius, 0x505664);
        rounded_fill(dc, inset(toolbar.panel, 1), radius - 1, 0x181b22);
        let close = toolbar.buttons[3];
        let separator_y = close.top + self.scale(7);
        fill(dc, rect(close.left, separator_y, self.scale(1), close.bottom - separator_y - self.scale(7)), 0x414652);
        for (index, (area, (action, text))) in toolbar.buttons.into_iter().zip(BUTTONS).enumerate() {
            let hovered = self.hovered == Some(index);
            if hovered {
                rounded_fill(dc, inset(area, self.scale(1)), self.scale(6), 0x303949);
            }
            let is_close = matches!(action, Action::Cancel);
            let color = match (is_close, hovered) {
                (_, true) => 0xf3f7ff,
                (true, false) => 0xaab3c2,
                (false, false) => 0xa8c8ff,
            };
            let icon_x = if is_close {
                area.left + (width(area) - self.scale(16)) / 2
            } else {
                area.left + self.scale(10)
            };
            let icon_y = area.top + (height(area) - self.scale(16)) / 2;
            self.paint_icon(dc, action, icon_x, icon_y, color);
            if !is_close {
                let mut text_area = area;
                text_area.left = icon_x + self.scale(23);
                text_area.right -= self.scale(4);
                label(dc, text_area, text, 0xf0f3fa, DT_LEFT | DT_END_ELLIPSIS);
            }
        }
    }

    unsafe fn paint_icon(&self, dc: HDC, action: Action, x: i32, y: i32, color: u32) {
        let paths: &[&[(i32, i32)]] = match action {
            Action::Pin => &[
                &[(8, 2), (14, 8), (11, 8), (9, 10), (8, 13), (3, 8), (6, 7), (8, 5), (8, 2)],
                &[(5, 11), (2, 14)],
            ],
            Action::Save => &[
                &[(2, 8), (4, 4), (12, 4), (14, 8), (14, 13), (2, 13), (2, 8)],
                &[(2, 8), (6, 8), (7, 10), (9, 10), (10, 8), (14, 8)],
            ],
            Action::Text => &[
                &[(5, 3), (2, 3), (2, 6)], &[(11, 3), (14, 3), (14, 6)],
                &[(2, 10), (2, 13), (5, 13)], &[(14, 10), (14, 13), (11, 13)],
                &[(5, 6), (11, 6)], &[(5, 9), (10, 9)],
            ],
            Action::Cancel => &[&[(4, 4), (12, 12)], &[(12, 4), (4, 12)]],
        };
        let pen = GdiObject(CreatePen(PS_SOLID, self.scale(1), rgb(color)).into());
        let previous = SelectObject(dc, pen.0);
        if previous.is_invalid() { return; }
        let mut points = [POINT::default(); 9];
        for path in paths {
            for (point, &(dx, dy)) in points.iter_mut().zip(*path) {
                *point = POINT { x: x + self.scale(dx), y: y + self.scale(dy) };
            }
            let _ = Polyline(dc, &points[..path.len()]);
        }
        SelectObject(dc, previous);
    }
}

fn enclosing(a: RECT, b: RECT) -> RECT {
    RECT { left: a.left.min(b.left), top: a.top.min(b.top),
        right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

fn inset(area: RECT, by: i32) -> RECT {
    rect(area.left + by, area.top + by, width(area) - by * 2, height(area) - by * 2)
}

fn rgb(color: u32) -> COLORREF {
    COLORREF(((color & 0xff0000) >> 16) | (color & 0xff00) | ((color & 0xff) << 16))
}

unsafe fn fill(dc: HDC, area: RECT, color: u32) {
    if width(area) <= 0 || height(area) <= 0 { return; }
    let brush = GdiObject(CreateSolidBrush(rgb(color)).into());
    FillRect(dc, &area, HBRUSH(brush.0.0));
}

unsafe fn rounded_fill(dc: HDC, area: RECT, radius: i32, color: u32) {
    if width(area) <= 0 || height(area) <= 0 { return; }
    let brush = GdiObject(CreateSolidBrush(rgb(color)).into());
    let old_brush = SelectObject(dc, brush.0);
    let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
    let diameter = (radius * 2).min(width(area)).min(height(area));
    let _ = RoundRect(dc, area.left, area.top, area.right, area.bottom, diameter, diameter);
    if !old_pen.is_invalid() { SelectObject(dc, old_pen); }
    if !old_brush.is_invalid() { SelectObject(dc, old_brush); }
}

unsafe fn label(dc: HDC, mut area: RECT, label: &str, color: u32, align: DRAW_TEXT_FORMAT) {
    if width(area) <= 0 || height(area) <= 0 { return; }
    SetTextColor(dc, rgb(color));
    let mut wide = label.encode_utf16().collect::<Vec<_>>();
    DrawTextW(dc, &mut wide, &mut area, align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
}

fn point(lp: LPARAM) -> POINT {
    POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            SESSION.with(|slot| {
                if let Some(session) = slot.borrow().as_ref() { session.paint(dc, ps.rcPaint); }
            });
            let _ = EndPaint(hwnd, &ps);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR if lp.0 as u16 == HTCLIENT as u16 => {
            let mut cursor = POINT::default();
            let on_button = GetCursorPos(&mut cursor).is_ok() && ScreenToClient(hwnd, &mut cursor).as_bool()
                && SESSION.with(|slot| slot.borrow().as_ref().and_then(|s| s.button_at(cursor)).is_some());
            if let Ok(cursor) = LoadCursorW(None, if on_button { IDC_HAND } else { IDC_CROSS }) {
                SetCursor(cursor);
                return LRESULT(1);
            }
        }
        WM_LBUTTONDOWN => {
            let p = point(lp);
            let drag = SESSION.with(|slot| {
                let mut state = slot.borrow_mut();
                let Some(session) = state.as_mut() else { return false };
                if session.toolbar().is_some_and(|toolbar| contains(toolbar.panel, p)) { return false; }
                session.anchor = Some(p);
                session.selection = None;
                session.hovered = None;
                true
            });
            if drag {
                SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        WM_MOUSEMOVE => {
            let p = point(lp);
            let dirty = SESSION.with(|slot| {
                let mut state = slot.borrow_mut();
                let session = state.as_mut()?;
                if let Some(anchor) = session.anchor {
                    let area = selection(anchor, p, session.picture.size);
                    if session.selection == Some(area) { return None; }
                    let old = session.selection.replace(area);
                    let dirty = session.drag_repaint(area);
                    return Some(old.map_or(dirty, |previous| enclosing(dirty, session.drag_repaint(previous))));
                }
                let hover = session.button_at(p);
                if hover == session.hovered { return None; }
                session.hovered = hover;
                session.toolbar().map(|toolbar| toolbar.panel)
            });
            if let Some(dirty) = dirty {
                let _ = InvalidateRect(hwnd, Some(&dirty), false);
            }
        }
        WM_LBUTTONUP => {
            let p = point(lp);
            let action = SESSION.with(|slot| {
                let mut state = slot.borrow_mut();
                let session = state.as_mut()?;
                if let Some(anchor) = session.anchor.take() {
                    let area = selection(anchor, p, session.picture.size);
                    session.selection = (width(area) >= 2 && height(area) >= 2).then_some(area);
                    return None;
                }
                session.button_at(p).map(|index| BUTTONS[index].0)
            });
            if GetCapture() == hwnd { let _ = ReleaseCapture(); }
            if let Some(action) = action {
                finish(hwnd, action);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        WM_CAPTURECHANGED => {
            let canceled = SESSION.with(|slot| {
                let mut state = slot.borrow_mut();
                let Some(session) = state.as_mut() else { return false };
                if session.anchor.take().is_none() { return false; }
                session.selection = None;
                true
            });
            if canceled { let _ = InvalidateRect(hwnd, None, false); }
        }
        WM_KEYDOWN => match wp.0 {
            0x1b => finish(hwnd, Action::Cancel),
            0x31 | 0x61 => finish(hwnd, Action::Pin),
            0x32 | 0x62 => finish(hwnd, Action::Save),
            0x33 | 0x63 => finish(hwnd, Action::Text),
            _ => {}
        },
        WM_RBUTTONUP | WM_CLOSE | WM_DISPLAYCHANGE => finish(hwnd, Action::Cancel),
        WM_NCDESTROY => {
            SESSION.with(|slot| { slot.borrow_mut().take(); });
            return DefWindowProcW(hwnd, message, wp, lp);
        }
        _ => return DefWindowProcW(hwnd, message, wp, lp),
    }
    LRESULT(0)
}

unsafe fn finish(hwnd: HWND, action: Action) {
    if matches!(action, Action::Cancel) {
        let _ = DestroyWindow(hwnd);
        return;
    }
    let ready = SESSION.with(|slot| {
        slot.borrow().as_ref().is_some_and(|session| session.toolbar().is_some())
    });
    if !ready { return; }
    let Some(session) = SESSION.with(|slot| slot.borrow_mut().take()) else { return };
    let Some(area) = session.selection else { return };
    let picture = session.picture.crop(area);
    let _ = DestroyWindow(hwnd);
    if matches!(action, Action::Pin) {
        if let Err(error) = session.pin(area, picture) {
            (session.report)(Event::ScreenshotStatus(format!("无法贴图：{error}")));
        }
        return;
    }
    let report = session.report;
    let worker_report = report.clone();
    let storage = crate::model::config_dir();
    if IMAGE_ACTION.spawn(move || {
        let image = picture.into_rgba();
        let result = match action {
            Action::Save => save_png(&storage.join("screenshots"), &image)
                .map(Event::ScreenshotSaved)
                .map_err(|error| format!("保存截图失败：{error}")),
            Action::Text => ocr::recognize(&image).and_then(|text| {
                if crate::clipboard::copy_history(&text) {
                    Ok(Event::ScreenshotStatus("识别的文字已复制".into()))
                } else {
                    Err("识别完成，但写入剪贴板失败，请重试".into())
                }
            }),
            _ => unreachable!(),
        };
        worker_report(result.unwrap_or_else(Event::ScreenshotStatus));
    }).is_none() {
        report(Event::ScreenshotStatus("正在处理上一张截图，请稍后重试".into()));
    }
}

fn save_png(directory: &std::path::Path, image: &RgbaImage) -> std::io::Result<PathBuf> {
    use image::ImageEncoder;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static SERIAL: AtomicUsize = AtomicUsize::new(0);
    std::fs::create_dir_all(directory)?;
    let name = format!("截图-{}-{}-{}.png", chrono::Local::now().format("%Y%m%d-%H%M%S"),
        std::process::id(), SERIAL.fetch_add(1, Ordering::Relaxed));
    let path = directory.join(name);
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(image.as_raw(), image.width(), image.height(), image::ExtendedColorType::Rgba8)
        .map_err(std::io::Error::other)?;
    crate::model::atomic_write(&path, &png)?;
    Ok(path)
}

impl Session {
    unsafe fn pin(&self, area: RECT, picture: Picture) -> windows::core::Result<()> {
        let work = self.work;
        let hinst = HINSTANCE(GetModuleHandleW(None)?.0);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(pin_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PIN,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let [w, h] = picture.size;
        let fit = (width(work) as f64 * 0.9 / w as f64).min(height(work) as f64 * 0.85 / h as f64).min(1.0);
        let mut outer = rect(0, 0, (w as f64 * fit).round().max(2.0) as i32, (h as f64 * fit).round().max(2.0) as i32);
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let extended = WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
        windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut outer, style, false, extended, self.dpi)?;
        let x = (self.bounds.left + area.left).clamp(work.left, (work.right - width(outer)).max(work.left));
        let y = (self.bounds.top + area.top).clamp(work.top, (work.bottom - height(outer)).max(work.top));
        let title: Vec<u16> = format!("{} 贴图\0", self.product_name).encode_utf16().collect();
        let hwnd = CreateWindowExW(
            extended, PIN, PCWSTR(title.as_ptr()), style, x, y, width(outer), height(outer),
            self.owner, None, hinst, None,
        )?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(picture)) as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        Ok(())
    }
}

unsafe extern "system" fn pin_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let picture = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Picture;
    match message {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut client = RECT::default();
            if let Some(picture) = picture.as_ref().filter(|_| GetClientRect(hwnd, &mut client).is_ok()) {
                picture.paint(dc, client);
            }
            let _ = EndPaint(hwnd, &ps);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_LBUTTONDOWN => {
            let mut p = point(lp);
            let _ = ClientToScreen(hwnd, &mut p);
            let screen_point = (p.x as u16 as usize) | ((p.y as u16 as usize) << 16);
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(screen_point as isize));
        }
        WM_KEYDOWN if wp.0 == 0x1b => { let _ = DestroyWindow(hwnd); }
        WM_NCDESTROY if !picture.is_null() => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(picture));
            return DefWindowProcW(hwnd, message, wp, lp);
        }
        _ => return DefWindowProcW(hwnd, message, wp, lp),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_aligns_to_selection_and_stays_on_the_monitor() {
        let scale = |px| (px * 144 + 48) / 96;
        let selected = rect(200, 100, 360, 200);
        let toolbar = Toolbar::place(selected, [1920, 1080], scale);
        assert_eq!(toolbar.panel.right, selected.right);
        assert_eq!(toolbar.panel.top, selected.bottom + scale(8));

        let selected = rect(1750, 930, 170, 150);
        let toolbar = Toolbar::place(selected, [1920, 1080], scale);
        assert_eq!(toolbar.panel.right, 1920 - scale(8));
        assert_eq!(toolbar.panel.bottom, selected.top - scale(8));

        let selected = rect(0, 0, 320, 200);
        let toolbar = Toolbar::place(selected, [320, 200], scale);
        assert_eq!(toolbar.panel.left, scale(8));
        assert_eq!(toolbar.panel.top, scale(8));
        assert_eq!(toolbar.panel.right, 320 - scale(8));
        for button in toolbar.buttons {
            assert!(width(button) > 0 && height(button) > 0);
            assert!(contains(toolbar.panel, POINT { x: button.left, y: button.top }));
            assert!(contains(toolbar.panel, POINT { x: button.right - 1, y: button.bottom - 1 }));
        }
    }

    #[test]
    fn repaint_restores_the_previous_selection_and_preserves_undamaged_pixels() {
        let size = [240, 160];
        let solid = |red: u8| Picture { size, bgra: [0, 0, red, 255].repeat(240 * 160) };
        let mut session = Session {
            owner: HWND::default(),
            product_name: crate::model::DEFAULT_PRODUCT_NAME.to_owned(),
            report: Arc::new(|_| {}),
            bounds: rect(0, 0, size[0], size[1]),
            work: rect(0, 0, size[0], size[1]),
            picture: solid(200),
            shaded: solid(116),
            frame: unsafe { PaintFrame::new(size).unwrap() },
            dpi: 96,
            anchor: Some(POINT { x: 30, y: 60 }),
            selection: Some(rect(30, 60, 100, 70)),
            hovered: None,
        };
        let output = unsafe { PaintFrame::new(size).unwrap() };
        let dc = output.memory.0;
        let dirty = rect(20, 40, 190, 100);
        unsafe {
            fill(dc, session.bounds, 0x20a060);
            session.paint(dc, dirty);
            assert_eq!(GetPixel(dc, 100, 100), rgb(0xc80000));
            assert_eq!(GetPixel(dc, 180, 100), rgb(0x740000));
            session.selection = Some(rect(30, 60, 40, 45));
            session.paint(dc, dirty);
            assert_eq!(GetPixel(dc, 100, 100), rgb(0x740000));
            assert_eq!(GetPixel(dc, 45, 85), rgb(0xc80000));
            assert_eq!(GetPixel(dc, 5, 100), rgb(0x20a060));
        }
    }

    #[test]
    fn reversed_selection_clips_to_screen_and_preserves_png_colors() {
        let picture = Picture {
            size: [3, 2],
            bgra: vec![
                1, 2, 3, 0, 4, 5, 6, 0, 7, 8, 9, 0,
                10, 11, 12, 0, 13, 14, 15, 0, 16, 17, 18, 0,
            ],
        };
        let area = selection(POINT { x: 9, y: 2 }, POINT { x: 1, y: -4 }, picture.size);
        let image = picture.crop(area).into_rgba();
        assert_eq!(image.dimensions(), (2, 2));
        assert_eq!(image.as_raw(), &[6, 5, 4, 255, 9, 8, 7, 255, 15, 14, 13, 255, 18, 17, 16, 255]);
        let directory = std::env::temp_dir().join(format!("alg-png-test-{}", std::process::id()));
        let path = save_png(&directory, &image).unwrap();
        let saved = image::open(&path);
        std::fs::remove_file(path).unwrap();
        let _ = std::fs::remove_dir(directory);
        assert_eq!(saved.unwrap().to_rgba8(), image);
    }
}
