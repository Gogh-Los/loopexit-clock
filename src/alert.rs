use std::cell::{Cell, RefCell};
use std::io;
use std::mem::size_of;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

use crate::glass::{
    Box2, Dib, Font, Layer, MINT, MUTED, Text, WARM, WHITE, coverage, draw_supersampled_text, mix,
    ok, scale, segment_distance,
};
use crate::reminder::Session;
use crate::settings::NotifyStyle;

pub const ACTION_MESSAGE: u32 = WM_APP + 3;
pub const ACTION_EXTEND: usize = 1;
pub const ACTION_REST: usize = 2;
pub const ACTION_START_FOCUS: usize = 3;
pub const ACTION_OPEN_MAIN: usize = 4;
pub const ACTION_DISMISS: usize = 5;

const WM_MOUSELEAVE: u32 = 0x02A3;
const ALERT_CLASS: *const u16 = w!("LoopExit.Clock.Alert");
const POPUP_WIDTH: i32 = 384;
const POPUP_HEIGHT: i32 = 158;
const POPUP_BADGE: Box2 = Box2::new(254, 22, 70, 22);
const POPUP_CLOSE: Box2 = Box2::new(332, 21, 24, 24);

#[derive(Clone, Copy)]
pub struct AlertSpec {
    pub style: NotifyStyle,
    pub session: Session,
    pub sat_minutes: u32,
    pub rest_minutes: u32,
    pub extend_minutes: u32,
}

#[derive(Clone, Copy)]
struct AlertButton {
    rect: RECT,
    action: usize,
}

struct PopupCloseState {
    layer: Layer,
    hover_close: bool,
    tracking_leave: bool,
}

struct AlertState {
    owner: HWND,
    click_blank_opens_main: bool,
    buttons: Vec<AlertButton>,
    surface: Option<Dib>,
    popup: RefCell<Option<PopupCloseState>>,
    pressed_action: Cell<Option<usize>>,
    acted: Cell<bool>,
    arrow: HCURSOR,
    hand: HCURSOR,
}

impl AlertState {
    fn post_action_once(&self, action: usize) -> bool {
        if self.acted.replace(true) {
            return false;
        }
        unsafe { PostMessageW(self.owner, ACTION_MESSAGE, action, 0) };
        true
    }
}

pub struct AlertClass(HINSTANCE);

impl AlertClass {
    pub fn register(instance: HINSTANCE, icon: HICON, cursor: HCURSOR) -> io::Result<Self> {
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hCursor: cursor,
            lpszClassName: ALERT_CLASS,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(instance))
        }
    }
}

impl Drop for AlertClass {
    fn drop(&mut self) {
        unsafe { UnregisterClassW(ALERT_CLASS, self.0) };
    }
}

pub struct AlertWindow(HWND);

impl AlertWindow {
    pub fn show(
        instance: HINSTANCE,
        owner: HWND,
        monitor: HMONITOR,
        spec: AlertSpec,
        arrow: HCURSOR,
        hand: HCURSOR,
    ) -> io::Result<Self> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        ok(unsafe { GetMonitorInfoW(monitor, &mut info) })?;

        match spec.style {
            NotifyStyle::Popup => show_popup(instance, owner, info.rcWork, spec, arrow, hand),
            NotifyStyle::Fullscreen => {
                show_fullscreen(instance, owner, info.rcMonitor, spec, arrow, hand)
            }
        }
    }
}

impl Drop for AlertWindow {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.0) != 0 {
                DestroyWindow(self.0);
            }
        }
    }
}

fn popup_close_dirty(dpi: u32) -> RECT {
    Box2::new(
        POPUP_CLOSE.x - 2,
        POPUP_CLOSE.y - 2,
        POPUP_CLOSE.width + 4,
        POPUP_CLOSE.height + 4,
    )
    .physical(dpi)
}

fn paint_popup_close(layer: &mut Layer, hovered: bool) {
    layer.restore_rect(popup_close_dirty(layer.dpi));
    let (fill, fill_alpha, border_alpha, cross_color) = if hovered {
        (0xd4e9fa, 0.22, 0.32, WHITE)
    } else {
        (0xb3d3ec, 0.10, 0.16, MUTED)
    };
    layer.paint_rounded(POPUP_CLOSE, 12.0, fill, fill_alpha, 0xe4ffff, border_alpha);

    let rect = POPUP_CLOSE.physical(layer.dpi);
    let aa = 96.0 / layer.dpi as f32;
    let pixels = layer.dib.pixels();
    let cx = POPUP_CLOSE.x as f32 + POPUP_CLOSE.width as f32 * 0.5;
    let cy = POPUP_CLOSE.y as f32 + POPUP_CLOSE.height as f32 * 0.5;
    let half = 3.8f32;
    for y in rect.top.max(0)..rect.bottom.min(layer.height) {
        let ly = (y as f32 + 0.5) * aa;
        for x in rect.left.max(0)..rect.right.min(layer.width) {
            let lx = (x as f32 + 0.5) * aa;
            let d1 = segment_distance(lx, ly, (cx - half, cy - half), (cx + half, cy + half));
            let d2 = segment_distance(lx, ly, (cx + half, cy - half), (cx - half, cy + half));
            let index = (y * layer.width + x) as usize;
            pixels[index] = mix(pixels[index], cross_color, coverage(d1.min(d2) - 0.70, aa));
        }
    }
}

fn update_popup_close(hwnd: HWND, popup: &mut PopupCloseState, hovered: bool) {
    popup.hover_close = hovered;
    paint_popup_close(&mut popup.layer, hovered);
    let dirty = popup_close_dirty(popup.layer.dpi);
    popup.layer.premultiply_rect(dirty);
    let _ = popup.layer.present_layered(hwnd, Some(dirty));
}

fn show_popup(
    instance: HINSTANCE,
    owner: HWND,
    work: RECT,
    spec: AlertSpec,
    arrow: HCURSOR,
    hand: HCURSOR,
) -> io::Result<AlertWindow> {
    let state = Box::new(AlertState {
        owner,
        click_blank_opens_main: true,
        buttons: Vec::new(),
        surface: None,
        popup: RefCell::new(None),
        pressed_action: Cell::new(None),
        acted: Cell::new(false),
        arrow,
        hand,
    });
    let hwnd = create_alert_window(
        instance,
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        (work.right - 1).max(work.left),
        (work.bottom - 1).max(work.top),
        1,
        1,
        state,
    )?;
    let guard = AlertWindow(hwnd);
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);

    let width = scale(POPUP_WIDTH, dpi);
    let height = scale(POPUP_HEIGHT, dpi);
    let margin = scale(16, dpi);
    let x = (work.right - width - margin).max(work.left);
    let y = (work.bottom - height - margin).max(work.top);
    ok(unsafe { SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE) })?;

    let mut layer = Layer::with_size(dpi, POPUP_WIDTH, POPUP_HEIGHT, 24.0, false)?;
    layer.reset();
    layer.paint_logo(34.0, 34.0);

    let title_font = Font::for_layer(dpi, 16, FW_SEMIBOLD)?;
    let small_font = Font::for_layer(dpi, 13, FW_NORMAL)?;
    let badge_font = Font::for_layer(dpi, 12, FW_SEMIBOLD)?;

    let (header, badge_label, badge_tint, subtitle) = match spec.session {
        Session::Focus => (
            Text::format(format_args!("已经久坐 {} 分钟", spec.sat_minutes)),
            "久坐提醒",
            WARM,
            "专注时间到了，起来活动一下吧。",
        ),
        Session::Rest => (
            Text::from("休息已结束"),
            "休息完成",
            MINT,
            "休息时间到了，准备开始下一轮专注。",
        ),
    };

    layer.paint_rounded(POPUP_BADGE, 11.0, badge_tint, 0.16, badge_tint, 0.35);
    paint_popup_close(&mut layer, false);

    let mut buttons = Vec::with_capacity(3);
    buttons.push(AlertButton {
        rect: POPUP_CLOSE.physical(dpi),
        action: ACTION_DISMISS,
    });
    match spec.session {
        Session::Focus => {
            let extend_box = Box2::new(28, 94, 159, 32);
            let rest_box = Box2::new(197, 94, 159, 32);
            layer.paint_box(extend_box, 0x476175);
            layer.paint_box(rest_box, 0x9bead7);
            layer.aligned_text(
                extend_box,
                &Text::format(format_args!("再专注{}分钟", spec.extend_minutes)),
                WHITE,
                DT_CENTER,
                &small_font,
            )?;
            layer.aligned_text(
                rest_box,
                &Text::from("我已起身"),
                0x122e2a,
                DT_CENTER,
                &small_font,
            )?;
            buttons.push(AlertButton {
                rect: extend_box.physical(dpi),
                action: ACTION_EXTEND,
            });
            buttons.push(AlertButton {
                rect: rest_box.physical(dpi),
                action: ACTION_REST,
            });
        }
        Session::Rest => {
            let start_box = Box2::new(28, 94, 328, 32);
            layer.paint_box(start_box, 0x9bead7);
            layer.aligned_text(
                start_box,
                &Text::from("开始专注"),
                0x122e2a,
                DT_CENTER,
                &small_font,
            )?;
            buttons.push(AlertButton {
                rect: start_box.physical(dpi),
                action: ACTION_START_FOCUS,
            });
        }
    }

    layer.text(&title_font, 52, 23, &header, WHITE)?;
    layer.aligned_text(
        POPUP_BADGE,
        &Text::from(badge_label),
        badge_tint,
        DT_CENTER,
        &badge_font,
    )?;
    layer.text(&small_font, 28, 56, &Text::from(subtitle), MUTED)?;
    layer.present(hwnd)?;

    if let Some(state) =
        unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AlertState).as_mut() }
    {
        state.buttons = buttons;
        *state.popup.borrow_mut() = Some(PopupCloseState {
            layer,
            hover_close: false,
            tracking_leave: false,
        });
    }
    unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    Ok(guard)
}

fn show_fullscreen(
    instance: HINSTANCE,
    owner: HWND,
    monitor: RECT,
    spec: AlertSpec,
    arrow: HCURSOR,
    hand: HCURSOR,
) -> io::Result<AlertWindow> {
    let width = (monitor.right - monitor.left).max(1);
    let height = (monitor.bottom - monitor.top).max(1);
    let bw = (width / 4).max(1);
    let bh = (height / 4).max(1);
    let mut small = Dib::new(bw, bh)?;
    let screen_dc = unsafe { GetDC(null_mut()) };
    let captured = if !screen_dc.is_null() {
        unsafe { SetStretchBltMode(small.dc, HALFTONE) };
        let res = unsafe {
            StretchBlt(
                small.dc,
                0,
                0,
                bw,
                bh,
                screen_dc,
                monitor.left,
                monitor.top,
                width,
                height,
                SRCCOPY | CAPTUREBLT,
            )
        };
        unsafe { ReleaseDC(null_mut(), screen_dc) };
        ok(unsafe { GdiFlush() })?;
        res != 0
    } else {
        false
    };
    if !captured {
        small.pixels().fill(0x22262c);
    }
    blur_rgb(small.pixels(), bw as usize, bh as usize, 4);
    tone_fullscreen_backdrop(small.pixels(), bw as usize, bh as usize);

    let state = Box::new(AlertState {
        owner,
        click_blank_opens_main: false,
        buttons: Vec::new(),
        surface: None,
        popup: RefCell::new(None),
        pressed_action: Cell::new(None),
        acted: Cell::new(false),
        arrow,
        hand,
    });
    let hwnd = create_alert_window(
        instance,
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        monitor.left,
        monitor.top,
        width,
        height,
        state,
    )?;
    let guard = AlertWindow(hwnd);
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);

    let mut surface = Dib::new(width, height)?;
    unsafe { SetStretchBltMode(surface.dc, HALFTONE) };
    ok(unsafe {
        StretchBlt(
            surface.dc, 0, 0, width, height, small.dc, 0, 0, bw, bh, SRCCOPY,
        )
    })?;
    ok(unsafe { GdiFlush() })?;

    let cx = width / 2;
    let cy = height / 2;
    let badge_w = scale(136, dpi);
    let badge_h = scale(30, dpi);
    let badge_rect = RECT {
        left: cx - badge_w / 2,
        top: cy - scale(107, dpi),
        right: cx + badge_w / 2,
        bottom: cy - scale(107, dpi) + badge_h,
    };
    let h_margin = scale(48, dpi).min(cx);
    let span = scale(960, dpi).min(width - h_margin * 2).max(0);
    let title_rect = RECT {
        left: cx - span / 2,
        top: cy - scale(74, dpi),
        right: cx + span / 2,
        bottom: cy - scale(6, dpi),
    };
    let sub_rect = RECT {
        left: cx - span / 2,
        top: cy,
        right: cx + span / 2,
        bottom: cy + scale(34, dpi),
    };

    let (badge_fill, badge_border, badge_fg, badge_text, headline, subtitle) = match spec.session {
        Session::Focus => (
            0xc85a68,
            0xe88a96,
            0xffb4be,
            "久坐提醒",
            format!("已经久坐 {} 分钟", spec.sat_minutes),
            "起来接杯水、伸个懒腰，或者向窗外远眺 20 秒吧。",
        ),
        Session::Rest => (
            0x52c4a8,
            0xa2f1dd,
            MINT,
            "休息结束",
            format!("已休息 {} 分钟", spec.rest_minutes),
            "精力已恢复，点击下方按钮开始下一轮专注。",
        ),
    };

    paint_physical_rounded(
        surface.pixels(),
        width,
        height,
        badge_rect,
        badge_h as f32 * 0.5,
        badge_fill,
        if spec.session == Session::Focus {
            0.28
        } else {
            0.24
        },
        badge_border,
        0.36,
    );

    let btn_h = scale(46, dpi);
    let btn_top = cy + scale(57, dpi);
    let btn_radius = scale(12, dpi) as f32;
    let mut buttons = Vec::with_capacity(2);
    let mut button_labels = Vec::with_capacity(2);

    match spec.session {
        Session::Focus => {
            let btn_w = scale(176, dpi);
            let gap = scale(16, dpi);
            let left_rect = RECT {
                left: cx - btn_w - gap / 2,
                top: btn_top,
                right: cx - gap / 2,
                bottom: btn_top + btn_h,
            };
            let right_rect = RECT {
                left: cx + gap / 2,
                top: btn_top,
                right: cx + gap / 2 + btn_w,
                bottom: btn_top + btn_h,
            };
            paint_physical_rounded(
                surface.pixels(),
                width,
                height,
                left_rect,
                btn_radius,
                0x28313d,
                0.85,
                WHITE,
                0.18,
            );
            paint_physical_rounded(
                surface.pixels(),
                width,
                height,
                right_rect,
                btn_radius,
                0x9bead7,
                1.0,
                0x9bead7,
                0.0,
            );
            buttons.push(AlertButton {
                rect: left_rect,
                action: ACTION_EXTEND,
            });
            buttons.push(AlertButton {
                rect: right_rect,
                action: ACTION_REST,
            });
            button_labels.push((
                left_rect,
                format!("再专注 {} 分钟", spec.extend_minutes),
                WHITE,
            ));
            button_labels.push((right_rect, String::from("我已起身"), 0x122e2a));
        }
        Session::Rest => {
            let btn_w = scale(200, dpi);
            let center_rect = RECT {
                left: cx - btn_w / 2,
                top: btn_top,
                right: cx + btn_w / 2,
                bottom: btn_top + btn_h,
            };
            paint_physical_rounded(
                surface.pixels(),
                width,
                height,
                center_rect,
                btn_radius,
                0x9bead7,
                1.0,
                0x9bead7,
                0.0,
            );
            buttons.push(AlertButton {
                rect: center_rect,
                action: ACTION_START_FOCUS,
            });
            button_labels.push((center_rect, String::from("开始专注"), 0x122e2a));
        }
    }

    let badge_font = Font::for_layer(dpi, 13, FW_SEMIBOLD)?;
    let title_font = Font::for_layer(dpi, 44, FW_BOLD)?;
    let sub_font = Font::for_layer(dpi, 16, FW_NORMAL)?;
    let btn_font = Font::for_layer(dpi, 15, FW_SEMIBOLD)?;

    let pixels = surface.pixels();
    draw_alert_text(
        pixels,
        width,
        height,
        &badge_font,
        badge_rect,
        badge_text,
        badge_fg,
    )?;
    draw_alert_text(
        pixels,
        width,
        height,
        &title_font,
        title_rect,
        &headline,
        WHITE,
    )?;
    draw_alert_text(
        pixels, width, height, &sub_font, sub_rect, subtitle, 0xc4ceda,
    )?;
    for (rect, label, color) in button_labels {
        draw_alert_text(pixels, width, height, &btn_font, rect, &label, color)?;
    }

    if let Some(state) =
        unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AlertState).as_mut() }
    {
        state.buttons = buttons;
        state.surface = Some(surface);
    }
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
    Ok(guard)
}

fn create_alert_window(
    instance: HINSTANCE,
    ex_style: WINDOW_EX_STYLE,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    state: Box<AlertState>,
) -> io::Result<HWND> {
    let raw = Box::into_raw(state);
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            ALERT_CLASS,
            w!("LoopExit 提醒"),
            WS_POPUP,
            x,
            y,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            raw.cast(),
        )
    };
    if hwnd.is_null() {
        unsafe { drop(Box::from_raw(raw)) };
        Err(io::Error::last_os_error())
    } else {
        Ok(hwnd)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_alert_text(
    pixels: &mut [u32],
    width: i32,
    height: i32,
    font: &Font,
    rect: RECT,
    text: &str,
    rgb: u32,
) -> io::Result<()> {
    let units: Vec<u16> = text.encode_utf16().collect();
    draw_supersampled_text(
        pixels,
        width,
        height,
        rect,
        &units,
        rgb,
        DT_CENTER | DT_VCENTER,
        font,
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_physical_rounded(
    pixels: &mut [u32],
    stride: i32,
    height: i32,
    rect: RECT,
    radius: f32,
    fill: u32,
    fill_alpha: f32,
    border: u32,
    border_alpha: f32,
) {
    let width_f = (rect.right - rect.left) as f32;
    let height_f = (rect.bottom - rect.top) as f32;
    let half_w = width_f * 0.5;
    let half_h = height_f * 0.5;
    let r = radius.min(half_w).min(half_h);
    let cx = rect.left as f32 + half_w;
    let cy = rect.top as f32 + half_h;

    for y in (rect.top - 2).max(0)..(rect.bottom + 2).min(height) {
        let dy = (y as f32 + 0.5 - cy).abs() - half_h + r;
        for x in (rect.left - 2).max(0)..(rect.right + 2).min(stride) {
            let dx = (x as f32 + 0.5 - cx).abs() - half_w + r;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            let index = (y * stride + x) as usize;
            let mut color = mix(pixels[index], fill, coverage(dist, 1.0) * fill_alpha);
            if border_alpha > 0.0 {
                color = mix(color, border, (1.0 - dist.abs()).max(0.0) * border_alpha);
            }
            pixels[index] = color;
        }
    }
}

fn tone_fullscreen_backdrop(pixels: &mut [u32], width: usize, height: usize) {
    if width == 0 || height == 0 {
        return;
    }
    let wf = width as f32;
    let hf = height as f32;
    for y in 0..height {
        let ny = (y as f32 + 0.5) / hf - 0.5;
        let row = y * width;
        for x in 0..width {
            let nx = (x as f32 + 0.5) / wf - 0.5;
            let pixel = pixels[row + x];
            let r = (pixel >> 16) & 0xff;
            let g = (pixel >> 8) & 0xff;
            let b = pixel & 0xff;
            let luma = (r * 77 + g * 150 + b * 29) >> 8;
            let gray = (luma << 16) | (luma << 8) | luma;
            let muted = mix(pixel, gray, 0.35);
            let veiled = mix(muted, 0x1e2024, 0.50);
            let strength = (1.0 - (nx / 0.38).powi(2) - (ny / 0.32).powi(2))
                .max(0.0)
                .powi(2)
                * 0.14;
            pixels[row + x] = mix(veiled, 0x14161a, strength);
        }
    }
}

fn blur_rgb(pixels: &mut [u32], width: usize, height: usize, radius: usize) {
    if width == 0 || height == 0 || radius == 0 {
        return;
    }
    let mut temp = vec![0u32; width * height];
    let window = (radius * 2 + 1) as u32;

    for _ in 0..3 {
        for y in 0..height {
            let row = y * width;
            let first = pixels[row];
            let mut sr = ((first >> 16) & 0xff) * (radius as u32 + 1);
            let mut sg = ((first >> 8) & 0xff) * (radius as u32 + 1);
            let mut sb = (first & 0xff) * (radius as u32 + 1);
            for x in 1..=radius {
                let p = pixels[row + x.min(width - 1)];
                sr += (p >> 16) & 0xff;
                sg += (p >> 8) & 0xff;
                sb += p & 0xff;
            }
            for x in 0..width {
                temp[row + x] = ((sr / window) << 16) | ((sg / window) << 8) | (sb / window);
                let out_x = x.saturating_sub(radius);
                let in_x = (x + radius + 1).min(width - 1);
                let pout = pixels[row + out_x];
                let pin = pixels[row + in_x];
                sr = sr + ((pin >> 16) & 0xff) - ((pout >> 16) & 0xff);
                sg = sg + ((pin >> 8) & 0xff) - ((pout >> 8) & 0xff);
                sb = sb + (pin & 0xff) - (pout & 0xff);
            }
        }

        for x in 0..width {
            let first = temp[x];
            let mut sr = ((first >> 16) & 0xff) * (radius as u32 + 1);
            let mut sg = ((first >> 8) & 0xff) * (radius as u32 + 1);
            let mut sb = (first & 0xff) * (radius as u32 + 1);
            for y in 1..=radius {
                let p = temp[y.min(height - 1) * width + x];
                sr += (p >> 16) & 0xff;
                sg += (p >> 8) & 0xff;
                sb += p & 0xff;
            }
            for y in 0..height {
                pixels[y * width + x] =
                    ((sr / window) << 16) | ((sg / window) << 8) | (sb / window);
                let out_y = y.saturating_sub(radius);
                let in_y = (y + radius + 1).min(height - 1);
                let pout = temp[out_y * width + x];
                let pin = temp[in_y * width + x];
                sr = sr + ((pin >> 16) & 0xff) - ((pout >> 16) & 0xff);
                sg = sg + ((pin >> 8) & 0xff) - ((pout >> 8) & 0xff);
                sb = sb + (pin & 0xff) - (pout & 0xff);
            }
        }
    }
}

fn button_at(buttons: &[AlertButton], point: POINT) -> Option<usize> {
    buttons.iter().find_map(|button| {
        let r = button.rect;
        (point.x >= r.left && point.x < r.right && point.y >= r.top && point.y < r.bottom)
            .then_some(button.action)
    })
}

fn point_from(value: LPARAM) -> POINT {
    POINT {
        x: value as i16 as i32,
        y: (value >> 16) as i16 as i32,
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize) };
    }

    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut AlertState).as_ref() };
    if let Some(state) = state {
        match message {
            WM_NCHITTEST => return HTCLIENT as LRESULT,
            WM_ERASEBKGND if state.surface.is_some() => return 1,
            WM_PAINT if state.surface.is_some() => {
                let mut paint = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(hwnd, &mut paint) };
                if !dc.is_null()
                    && let Some(surface) = state.surface.as_ref()
                {
                    let r = paint.rcPaint;
                    let w = (r.right - r.left).max(0);
                    let h = (r.bottom - r.top).max(0);
                    if w > 0 && h > 0 {
                        unsafe {
                            BitBlt(dc, r.left, r.top, w, h, surface.dc, r.left, r.top, SRCCOPY)
                        };
                    }
                }
                unsafe { EndPaint(hwnd, &paint) };
                return 0;
            }
            WM_SETCURSOR if lparam as u16 == HTCLIENT as u16 => {
                let cursor = if state.click_blank_opens_main {
                    state.hand
                } else {
                    let mut pt = POINT::default();
                    unsafe {
                        GetCursorPos(&mut pt);
                        ScreenToClient(hwnd, &mut pt);
                    }
                    if button_at(&state.buttons, pt).is_some() {
                        state.hand
                    } else {
                        state.arrow
                    }
                };
                unsafe { SetCursor(cursor) };
                return 1;
            }
            WM_MOUSEMOVE => {
                let pt = point_from(lparam);
                if let Ok(mut guard) = state.popup.try_borrow_mut()
                    && let Some(popup) = guard.as_mut()
                {
                    if !popup.tracking_leave {
                        let mut track = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        popup.tracking_leave = unsafe { TrackMouseEvent(&mut track) != 0 };
                    }
                    let next_hover = button_at(&state.buttons, pt) == Some(ACTION_DISMISS);
                    if next_hover != popup.hover_close {
                        update_popup_close(hwnd, popup, next_hover);
                    }
                }
                return 0;
            }
            WM_MOUSELEAVE => {
                if let Ok(mut guard) = state.popup.try_borrow_mut()
                    && let Some(popup) = guard.as_mut()
                {
                    popup.tracking_leave = false;
                    if popup.hover_close {
                        update_popup_close(hwnd, popup, false);
                    }
                }
                return 0;
            }
            WM_CAPTURECHANGED => {
                state.pressed_action.set(None);
                return 0;
            }
            WM_LBUTTONDOWN => {
                let pt = point_from(lparam);
                let action = button_at(&state.buttons, pt)
                    .or_else(|| state.click_blank_opens_main.then_some(ACTION_OPEN_MAIN));
                state.pressed_action.set(action);
                if action.is_some() {
                    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd) };
                }
                return 0;
            }
            WM_LBUTTONUP => {
                let pressed = state.pressed_action.take();
                if pressed.is_some() {
                    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture() };
                }
                let pt = point_from(lparam);
                let released = button_at(&state.buttons, pt)
                    .or_else(|| state.click_blank_opens_main.then_some(ACTION_OPEN_MAIN));
                if let Some(action) = released
                    && pressed == Some(action)
                {
                    state.post_action_once(action);
                }
                return 0;
            }
            WM_KEYDOWN if wparam as u16 == VK_ESCAPE => {
                state.post_action_once(ACTION_DISMISS);
                return 0;
            }
            _ => {}
        }
    }

    if message == WM_NCDESTROY {
        let ptr = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut AlertState;
        if !ptr.is_null() {
            unsafe { drop(Box::from_raw(ptr)) };
        }
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_rgb_preserves_uniform_color_and_softens_edges() {
        let mut uniform = vec![0x345678; 16 * 16];
        blur_rgb(&mut uniform, 16, 16, 3);
        assert!(uniform.iter().all(|&p| p == 0x345678));

        let mut step = vec![0x000000; 24 * 24];
        for y in 0..24 {
            for x in 12..24 {
                step[y * 24 + x] = 0xffffff;
            }
        }
        blur_rgb(&mut step, 24, 24, 3);
        let boundary = step[12 * 24 + 12] & 0xff;
        assert!(boundary > 10 && boundary < 245, "boundary={boundary}");
    }

    #[test]
    fn button_hit_testing_matches_expected_actions() {
        let buttons = [
            AlertButton {
                rect: RECT {
                    left: 28,
                    top: 94,
                    right: 187,
                    bottom: 126,
                },
                action: ACTION_EXTEND,
            },
            AlertButton {
                rect: RECT {
                    left: 197,
                    top: 94,
                    right: 356,
                    bottom: 126,
                },
                action: ACTION_REST,
            },
        ];
        assert_eq!(
            button_at(&buttons, POINT { x: 100, y: 110 }),
            Some(ACTION_EXTEND)
        );
        assert_eq!(
            button_at(&buttons, POINT { x: 250, y: 110 }),
            Some(ACTION_REST)
        );
        assert_eq!(button_at(&buttons, POINT { x: 190, y: 110 }), None);
        assert_eq!(button_at(&buttons, POINT { x: 100, y: 50 }), None);
    }

    #[test]
    fn tone_fullscreen_backdrop_keeps_translucent_dark_gray_range() {
        let mut bright = vec![0xffffff; 16 * 16];
        tone_fullscreen_backdrop(&mut bright, 16, 16);
        let corner_luma = bright[0] & 0xff;
        assert!(
            corner_luma > 120 && corner_luma < 165,
            "corner={corner_luma}"
        );
        let center_luma = bright[8 * 16 + 8] & 0xff;
        assert!(
            center_luma > 105 && center_luma < corner_luma,
            "center={center_luma}, corner={corner_luma}"
        );

        let mut dark = vec![0x101010; 16 * 16];
        tone_fullscreen_backdrop(&mut dark, 16, 16);
        let dark_luma = dark[0] & 0xff;
        assert!((20..=32).contains(&dark_luma), "dark={dark_luma}");
    }

    #[test]
    fn popup_close_button_hits_dismiss_without_overlapping_badge() {
        let dpi = 96;
        let close_rect = POPUP_CLOSE.physical(dpi);
        let badge_rect = POPUP_BADGE.physical(dpi);
        assert!(badge_rect.right <= close_rect.left);

        let buttons = [
            AlertButton {
                rect: close_rect,
                action: ACTION_DISMISS,
            },
            AlertButton {
                rect: Box2::new(28, 94, 159, 32).physical(dpi),
                action: ACTION_EXTEND,
            },
            AlertButton {
                rect: Box2::new(197, 94, 159, 32).physical(dpi),
                action: ACTION_REST,
            },
        ];
        assert_eq!(
            button_at(&buttons, POINT { x: 344, y: 33 }),
            Some(ACTION_DISMISS)
        );
        assert_eq!(button_at(&buttons, POINT { x: 290, y: 33 }), None);
    }

    #[test]
    fn popup_close_hover_brightens_button_pixels() {
        let mut normal = Layer::with_size(96, POPUP_WIDTH, POPUP_HEIGHT, 24.0, false).unwrap();
        normal.reset();
        paint_popup_close(&mut normal, false);

        let mut hovered = Layer::with_size(96, POPUP_WIDTH, POPUP_HEIGHT, 24.0, false).unwrap();
        hovered.reset();
        paint_popup_close(&mut hovered, true);

        let bg_idx = (25usize * POPUP_WIDTH as usize) + 338usize;
        let cross_idx = (33usize * POPUP_WIDTH as usize) + 344usize;
        assert!(
            (hovered.dib.pixels_ref()[bg_idx] & 0xff) > (normal.dib.pixels_ref()[bg_idx] & 0xff)
        );
        assert!(
            (hovered.dib.pixels_ref()[cross_idx] & 0xff)
                > (normal.dib.pixels_ref()[cross_idx] & 0xff)
        );
    }

    #[test]
    fn post_action_once_ignores_duplicate_rapid_clicks() {
        let state = AlertState {
            owner: null_mut(),
            click_blank_opens_main: true,
            buttons: Vec::new(),
            surface: None,
            popup: RefCell::new(None),
            pressed_action: Cell::new(None),
            acted: Cell::new(false),
            arrow: null_mut(),
            hand: null_mut(),
        };
        assert!(state.post_action_once(ACTION_START_FOCUS));
        assert!(!state.post_action_once(ACTION_START_FOCUS));
        assert!(!state.post_action_once(ACTION_DISMISS));
    }
}
