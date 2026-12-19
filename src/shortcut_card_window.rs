//! Native layered desktop cards. The compositor receives actual premultiplied alpha,
//! including fully transparent pixels outside the rounded card.

use eframe::egui;
use std::cell::RefCell;
use std::path::PathBuf;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT, VK_CONTROL,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

pub(crate) enum Event {
    Press(u32, egui::Pos2, egui::Pos2),
    Pointer(u32, egui::Pos2),
    Hover(u32, egui::Pos2),
    Leave(u32),
    Rename(u32),
    Release(u32, egui::Pos2),
    Cancel(u32),
    Toggle(u32),
    Context(u32, egui::Pos2),
    Move(u32, i32, i32),
    Drop(u32, Vec<PathBuf>),
    Scroll(u32, i16),
    Close(u32),
}

thread_local! {
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static CONTEXT: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
    static TRACKED_MOUSE: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn set_context(ctx: &egui::Context) {
    CONTEXT.with(|slot| *slot.borrow_mut() = Some(ctx.clone()));
}

pub(crate) fn take_events() -> Vec<Event> {
    EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
}

fn emit(event: Event) {
    EVENTS.with(|events| {
        let mut events = events.borrow_mut();
        let redundant = match (&event, events.last()) {
            (Event::Pointer(id, _), Some(Event::Pointer(previous, _)))
            | (Event::Hover(id, _), Some(Event::Hover(previous, _))) => id == previous,
            _ => false,
        };
        if redundant {
            events.pop();
        }
        events.push(event);
    });
    CONTEXT.with(|slot| {
        if let Some(ctx) = slot.borrow().as_ref() {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    });
}

fn point(lp: LPARAM) -> POINT {
    POINT {
        x: lp.0 as i16 as i32,
        y: (lp.0 >> 16) as i16 as i32,
    }
}

unsafe fn scale(hwnd: HWND) -> f32 {
    GetDpiForWindow(hwnd).max(96) as f32 / 96.0
}

unsafe fn client_position(hwnd: HWND, mut p: POINT, screen: bool) -> egui::Pos2 {
    if screen {
        let _ = ScreenToClient(hwnd, &mut p);
    }
    let scale = scale(hwnd);
    egui::pos2(p.x as f32 / scale, p.y as f32 / scale)
}

unsafe fn cursor_screen(hwnd: HWND, mut client: POINT) -> egui::Pos2 {
    let _ = ClientToScreen(hwnd, &mut client);
    egui::pos2(client.x as f32, client.y as f32)
}

pub(crate) const EDGE: f32 = 8.0;
pub(crate) const HEADER: f32 = 43.0;
pub(crate) const COLLAPSED_HEIGHT: f32 = 45.0;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Edges {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}
impl Edges {
    pub fn any(self) -> bool {
        self.left || self.top || self.right || self.bottom
    }
}

pub(crate) fn resize_edges(pos: egui::Pos2, width: f32, height: f32, collapsed: bool) -> Edges {
    Edges {
        left: pos.x >= 0.0 && pos.x < EDGE,
        right: pos.x <= width && pos.x > width - EDGE,
        top: !collapsed && pos.y >= 0.0 && pos.y < EDGE,
        bottom: !collapsed && pos.y <= height && pos.y > height - EDGE,
    }
}

pub(crate) fn toggle_rect(width: f32) -> egui::Rect {
    egui::Rect::from_min_size(egui::pos2(width - 52.0, 8.0), egui::vec2(40.0, 29.0))
}

unsafe fn window_size(hwnd: HWND) -> (f32, f32) {
    let mut rect = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rect);
    let ppp = scale(hwnd);
    (
        (rect.right - rect.left) as f32 / ppp,
        (rect.bottom - rect.top) as f32 / ppp,
    )
}
const WM_MOUSELEAVE: u32 = 0x02A3; // WinUser message, exported by the optional Controls bindings.

#[deny(unreachable_patterns)]
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = &*(lp.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let id = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32;
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCHITTEST => {
            let pos = client_position(hwnd, point(lp), true);
            let (width, height) = window_size(hwnd);
            let edges = resize_edges(pos, width, height, height <= COLLAPSED_HEIGHT + 1.0);
            // Keep native caption movement on the title. Mouse input on the arrow
            // and resize edges stays in the client area.
            if pos.y < HEADER && !edges.any() && !toggle_rect(width).contains(pos) {
                return LRESULT(HTCAPTION as isize);
            }
            return LRESULT(HTCLIENT as isize);
        }
        WM_NCLBUTTONDOWN if wp.0 as u32 == HTCAPTION && GetKeyState(VK_CONTROL.0 as i32) < 0 => {
            emit(Event::Rename(id));
            return LRESULT(0);
        }
        WM_NCLBUTTONDBLCLK => {
            emit(Event::Toggle(id));
            return LRESULT(0);
        }
        WM_NCPAINT => return LRESULT(0),
        WM_NCACTIVATE => return LRESULT(1),
        WM_SETCURSOR if lp.0 as u16 == HTCLIENT as u16 => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let pos = client_position(hwnd, pt, true);
            let (width, height) = window_size(hwnd);
            let edge = resize_edges(pos, width, height, height <= COLLAPSED_HEIGHT + 1.0);
            let cursor = if (edge.left && edge.top) || (edge.right && edge.bottom) {
                IDC_SIZENWSE
            } else if (edge.right && edge.top) || (edge.left && edge.bottom) {
                IDC_SIZENESW
            } else if edge.left || edge.right {
                IDC_SIZEWE
            } else if edge.top || edge.bottom {
                IDC_SIZENS
            } else if toggle_rect(width).contains(pos) {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            if let Ok(cursor) = LoadCursorW(None, cursor) {
                SetCursor(cursor);
            }
            return LRESULT(1);
        }
        WM_LBUTTONDOWN => {
            let p = point(lp);
            // User-generated mouse down supplies foreground permission. Capturing
            // this pointer lets an icon be dragged across the other card windows.
            let _ = SetForegroundWindow(hwnd);
            let _ = SetCapture(hwnd);
            emit(Event::Press(
                id,
                client_position(hwnd, p, false),
                cursor_screen(hwnd, p),
            ));
            return LRESULT(0);
        }
        WM_MOUSEMOVE if GetCapture() == hwnd => {
            emit(Event::Pointer(id, cursor_screen(hwnd, point(lp))));
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            TRACKED_MOUSE.with(|tracked| {
                if tracked.get() != hwnd.0 as isize {
                    let mut event = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    if TrackMouseEvent(&mut event).is_ok() {
                        tracked.set(hwnd.0 as isize);
                    }
                }
            });
            emit(Event::Hover(id, client_position(hwnd, point(lp), false)));
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            TRACKED_MOUSE.with(|tracked| {
                if tracked.get() == hwnd.0 as isize {
                    tracked.set(0);
                }
            });
            emit(Event::Leave(id));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            emit(Event::Release(id, cursor_screen(hwnd, point(lp))));
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            return LRESULT(0);
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            emit(Event::Cancel(id));
        }
        WM_RBUTTONUP => emit(Event::Context(id, client_position(hwnd, point(lp), false))),
        WM_NCRBUTTONUP => {
            emit(Event::Context(id, client_position(hwnd, point(lp), true)));
            return LRESULT(0);
        }
        WM_EXITSIZEMOVE => {
            let mut rect = RECT::default();
            if GetWindowRect(hwnd, &mut rect).is_ok() {
                emit(Event::Move(id, rect.left, rect.top));
            }
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        WM_DPICHANGED => {
            let rect = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE,
            );
            emit(Event::Move(id, rect.left, rect.top));
            return LRESULT(0);
        }
        WM_DROPFILES => {
            use std::os::windows::ffi::OsStringExt;
            let drop = HDROP(wp.0 as *mut _);
            let count = DragQueryFileW(drop, u32::MAX, None);
            let mut paths = Vec::new();
            for index in 0..count.min(64) {
                let len = DragQueryFileW(drop, index, None);
                let mut buffer = vec![0u16; len as usize + 1];
                let len = DragQueryFileW(drop, index, Some(&mut buffer));
                paths.push(PathBuf::from(std::ffi::OsString::from_wide(
                    &buffer[..len as usize],
                )));
            }
            DragFinish(drop);
            emit(Event::Drop(id, paths));
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => emit(Event::Scroll(id, (wp.0 >> 16) as i16)),
        WM_CLOSE => {
            emit(Event::Close(id));
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub(crate) struct Window {
    hwnd: HWND,
    visible: bool,
    pub page: usize,
    pub dirty: bool,
    pub last_scale: f32,
}

impl Window {
    pub fn new(id: u32, title: &str, x: i32, y: i32) -> windows::core::Result<Self> {
        static CLASS: std::sync::Once = std::sync::Once::new();
        let instance = unsafe { GetModuleHandleW(None)? };
        let class = w!("DaozaiDesktopShortcutCard");
        CLASS.call_once(|| unsafe {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS,
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
        });
        let title: Vec<u16> = format!("{title} · 快捷卡片")
            .encode_utf16()
            .chain([0])
            .collect();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                x,
                y,
                1,
                1,
                None,
                None,
                instance,
                Some(id as usize as *const _),
            )?
        };
        unsafe {
            DragAcceptFiles(hwnd, true);
        }
        Ok(Self {
            hwnd,
            visible: false,
            page: 0,
            dirty: true,
            last_scale: 0.0,
        })
    }

    pub fn scale(&self) -> f32 {
        unsafe { scale(self.hwnd) }
    }

    pub fn screen_rect(&self) -> Option<egui::Rect> {
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(self.hwnd, &mut rect).ok()?;
        }
        Some(egui::Rect::from_min_max(
            egui::pos2(rect.left as f32, rect.top as f32),
            egui::pos2(rect.right as f32, rect.bottom as f32),
        ))
    }

    pub fn local_position(&self, screen: egui::Pos2) -> Option<egui::Pos2> {
        let rect = self.screen_rect()?;
        Some(((screen - rect.min) / self.scale()).to_pos2())
    }

    pub fn contains(&self, screen: egui::Pos2) -> bool {
        self.visible && self.screen_rect().is_some_and(|rect| rect.contains(screen))
    }
    pub fn hide(&mut self) {
        if self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.visible = false;
        }
    }

    pub fn place(&self, x: i32, y: i32) {
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                HWND_BOTTOM,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn present(
        &mut self,
        size: [usize; 2],
        rgba: &[u8],
        show: bool,
    ) -> windows::core::Result<()> {
        let [width, height] = size;
        if rgba.len() != width * height * 4 || width == 0 || height == 0 {
            return Err(windows::core::Error::from_win32());
        }
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(windows::core::Error::from_win32());
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bitmap) => bitmap,
                Err(error) => {
                    let _ = DeleteDC(dc);
                    return Err(error);
                }
            };
            let old = SelectObject(dc, bitmap);
            let target = std::slice::from_raw_parts_mut(bits.cast::<u8>(), rgba.len());
            for (dst, src) in target.chunks_exact_mut(4).zip(rgba.chunks_exact(4)) {
                dst.copy_from_slice(&[src[2], src[1], src[0], src[3]]);
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let size = SIZE {
                cx: width as i32,
                cy: height as i32,
            };
            let result = UpdateLayeredWindow(
                self.hwnd,
                None,
                None,
                Some(&size),
                dc,
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap);
            let _ = DeleteDC(dc);
            result?;
            if show && !self.visible {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                self.visible = true;
            }
        }
        self.dirty = false;
        self.last_scale = self.scale();
        Ok(())
    }

    pub fn reveal(&mut self) {
        if !self.visible && !self.dirty {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_BOTTOM,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            self.visible = true;
        }
    }

    pub fn rename(&self, current: &str) -> Option<String> {
        let instance = unsafe { GetModuleHandleW(None).ok()? };
        let template = rename_template();
        let mut data = RenameData {
            current: current.to_owned(),
            result: None,
        };
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            let result = DialogBoxIndirectParamW(
                instance,
                template.as_ptr().cast::<DLGTEMPLATE>(),
                self.hwnd,
                Some(rename_dialog_proc),
                LPARAM((&mut data as *mut RenameData) as isize),
            );
            let _ = SetWindowPos(
                self.hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if result == 1 {
                data.result
            } else {
                None
            }
        }
    }

    pub fn set_title(&self, title: &str) {
        let wide: Vec<u16> = format!("{title} · 快捷卡片")
            .encode_utf16()
            .chain([0])
            .collect();
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }
    pub fn menu(
        &self,
        allow_add: bool,
        allow_delete: bool,
        has_shortcut: bool,
        collapsed: bool,
    ) -> u32 {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return 0;
            };
            let add = if allow_add {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let delete = if allow_delete {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let _ = AppendMenuW(menu, add, 1, w!("新增卡片"));
            let _ = AppendMenuW(menu, MF_STRING, 5, w!("重命名卡片"));
            let _ = AppendMenuW(menu, delete, 2, w!("删除卡片"));
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                4,
                if collapsed {
                    w!("展开卡片")
                } else {
                    w!("折叠卡片")
                },
            );
            if has_shortcut {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("移除快捷方式"));
            }
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            )
            .0 as u32;
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            let _ = SetWindowPos(
                self.hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            command
        }
    }
}

const RENAME_EDIT: u16 = 101;
const EM_SETSEL: u32 = 0x00B1;
const EM_SETLIMITTEXT: u32 = 0x00C5;

struct RenameData {
    current: String,
    result: Option<String>,
}

// A standard Win32 dialog template keeps the editor keyboard-accessible and independent
// of the layered card renderer. Controls have normal system fonts, IME and editing.
fn rename_template() -> Vec<u32> {
    fn dword(words: &mut Vec<u16>, value: u32) {
        words.extend([value as u16, (value >> 16) as u16]);
    }
    fn text(words: &mut Vec<u16>, value: &str) {
        words.extend(value.encode_utf16().chain([0]));
    }
    fn control(
        words: &mut Vec<u16>,
        style: u32,
        ex: u32,
        rect: [u16; 4],
        id: u16,
        class: u16,
        title: &str,
    ) {
        if words.len() % 2 != 0 {
            words.push(0);
        }
        dword(words, style);
        dword(words, ex);
        words.extend(rect);
        words.extend([id, 0xffff, class]);
        text(words, title);
        words.push(0);
    }
    let mut words = Vec::new();
    dword(
        &mut words,
        WS_POPUP.0 | WS_CAPTION.0 | WS_SYSMENU.0 | (DS_MODALFRAME | DS_SETFONT | DS_CENTER) as u32,
    );
    dword(&mut words, 0);
    words.extend([4, 0, 0, 228, 79]); // item count and dialog units
    words.extend([0, 0]); // default menu and dialog class
    text(&mut words, "重命名卡片");
    words.push(9);
    text(&mut words, "Segoe UI");
    let child = WS_CHILD.0 | WS_VISIBLE.0;
    let tab = child | WS_TABSTOP.0;
    control(
        &mut words,
        child,
        0,
        [12, 9, 204, 11],
        103,
        0x0082,
        "卡片名称",
    );
    control(
        &mut words,
        tab | ES_AUTOHSCROLL as u32,
        WS_EX_CLIENTEDGE.0,
        [12, 24, 204, 15],
        RENAME_EDIT,
        0x0081,
        "",
    );
    control(
        &mut words,
        tab | BS_DEFPUSHBUTTON as u32,
        0,
        [108, 53, 51, 16],
        IDOK.0 as u16,
        0x0080,
        "确定",
    );
    control(
        &mut words,
        tab | BS_PUSHBUTTON as u32,
        0,
        [165, 53, 51, 16],
        IDCANCEL.0 as u16,
        0x0080,
        "取消",
    );
    // The Win32 template and each control require DWORD alignment.
    if words.len() % 2 != 0 {
        words.push(0);
    }
    words
        .chunks_exact(2)
        .map(|pair| pair[0] as u32 | ((pair[1] as u32) << 16))
        .collect()
}

unsafe extern "system" fn rename_dialog_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> isize {
    match msg {
        WM_INITDIALOG => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, lp.0);
            let data = &*(lp.0 as *const RenameData);
            let title: Vec<u16> = data.current.encode_utf16().chain([0]).collect();
            let _ = SetDlgItemTextW(hwnd, RENAME_EDIT as i32, PCWSTR(title.as_ptr()));
            SendDlgItemMessageW(
                hwnd,
                RENAME_EDIT as i32,
                EM_SETLIMITTEXT,
                WPARAM(128),
                LPARAM(0),
            );
            SendDlgItemMessageW(hwnd, RENAME_EDIT as i32, EM_SETSEL, WPARAM(0), LPARAM(-1));
            if let Ok(edit) = GetDlgItem(hwnd, RENAME_EDIT as i32) {
                let _ = SetFocus(edit);
                return 0;
            }
            1
        }
        WM_COMMAND if wp.0 as u16 == IDOK.0 as u16 => {
            let mut buffer = [0u16; 129];
            let len = GetDlgItemTextW(hwnd, RENAME_EDIT as i32, &mut buffer) as usize;
            let title = String::from_utf16_lossy(&buffer[..len]);
            if let Some(title) = crate::shortcut_cards::normalize_title(&title) {
                let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut RenameData;
                if let Some(data) = data.as_mut() {
                    data.result = Some(title);
                    let _ = EndDialog(hwnd, 1);
                }
            } else if let Ok(edit) = GetDlgItem(hwnd, RENAME_EDIT as i32) {
                let _ = SetFocus(edit);
            }
            1
        }
        WM_COMMAND if wp.0 as u16 == IDCANCEL.0 as u16 => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        WM_CLOSE => {
            let _ = EndDialog(hwnd, 0);
            1
        }
        _ => 0,
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            DragAcceptFiles(self.hwnd, false);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hover_leave_preserves_context_and_release_dispatch() {
        let window = Window::new(97, "测试", 10, 10).unwrap();
        let _ = take_events();
        unsafe {
            window_proc(window.hwnd, WM_MOUSEMOVE, WPARAM(0), LPARAM(0));
            window_proc(window.hwnd, WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
            window_proc(window.hwnd, WM_RBUTTONUP, WPARAM(0), LPARAM(0));
            window_proc(window.hwnd, WM_LBUTTONUP, WPARAM(0), LPARAM(0));
        }
        let events = take_events();
        assert!(events
            .iter()
            .any(|event| matches!(event, Event::Hover(97, _))));
        assert!(events.iter().any(|event| matches!(event, Event::Leave(97))));
        assert!(events
            .iter()
            .any(|event| matches!(event, Event::Context(97, _))));
        assert!(events
            .iter()
            .any(|event| matches!(event, Event::Release(97, _))));
    }

    #[test]
    fn rename_template_creates_usable_windows_controls() {
        let template = rename_template();
        let mut data = RenameData {
            current: "开发工具".into(),
            result: None,
        };
        unsafe {
            let instance = GetModuleHandleW(None).unwrap();
            let dialog = CreateDialogIndirectParamW(
                instance,
                template.as_ptr().cast::<DLGTEMPLATE>(),
                None,
                Some(rename_dialog_proc),
                LPARAM((&mut data as *mut RenameData) as isize),
            )
            .unwrap();
            assert!(!IsWindowVisible(dialog).as_bool());
            let mut value = [0u16; 64];
            let len = GetDlgItemTextW(dialog, RENAME_EDIT as i32, &mut value) as usize;
            assert_eq!(String::from_utf16_lossy(&value[..len]), "开发工具");
            assert!(GetDlgItem(dialog, IDOK.0).is_ok());
            assert!(GetDlgItem(dialog, IDCANCEL.0).is_ok());
            let _ = DestroyWindow(dialog);
        }
    }

    #[test]
    fn layered_window_accepts_transparent_pixels() {
        let mut window = Window::new(99, "测试", 10, 10).unwrap();
        let pixels = [0, 0, 0, 0, 12, 12, 12, 12, 0, 0, 0, 0, 255, 255, 255, 255];
        window.present([2, 2], &pixels, false).unwrap();
        assert_ne!(
            unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) } & WS_EX_LAYERED.0 as isize,
            0
        );
        assert!(!unsafe { IsWindowVisible(window.hwnd) }.as_bool());
    }
}
