use std::ffi::c_void;
use std::fmt::{self, Write};
use std::io;
use std::mem::size_of;
use std::ptr::null_mut;
use std::slice;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};
use windows_sys::w;

use crate::flip::{CardDeck, CardFlip, CardTheme, Digits, Face, Status};
use crate::reminder::{Phase, Reminder, Session};

pub const WIDTH: i32 = 424;
pub const HEIGHT: i32 = 320;

const TEXT_SCALE: i32 = 2;

const PIN: Box2 = Box2::new(322, 24, 32, 32);
const HIDE: Box2 = Box2::new(360, 24, 32, 32);
const SETTINGS: Box2 = Box2::new(246, 24, 32, 32);
const FULLSCREEN: Box2 = Box2::new(284, 24, 32, 32);
const TOGGLE: Box2 = Box2::new(42, 249, 164, 28);
const SESSION: Box2 = Box2::new(216, 249, 165, 28);
const TRACK: Box2 = Box2::new(42, 232, 339, 5);

pub(crate) const WHITE: u32 = 0xf1f8ff;
pub(crate) const MUTED: u32 = 0xbdcede;
pub(crate) const MINT: u32 = 0xa2f1dd;

#[derive(Clone, Copy)]
pub enum Control {
    Pin,
    Hide,
    Settings,
    Fullscreen,
    Toggle,
    Session,
}

fn actions(reminder: Reminder) -> (Option<Box2>, Box2) {
    if reminder.session == Session::Rest
        || reminder.phase == Phase::Due
        || reminder.phase == Phase::Idle
    {
        (None, Box2::new(42, 249, 339, 28))
    } else {
        (Some(TOGGLE), SESSION)
    }
}

pub fn control_at(x: i32, y: i32, dpi: u32, reminder: Reminder) -> Option<Control> {
    let (toggle, session) = actions(reminder);
    let session_control = if reminder.waiting_for_focus() {
        Control::Toggle
    } else {
        Control::Session
    };
    [
        (Some(PIN), Control::Pin),
        (Some(HIDE), Control::Hide),
        (Some(SETTINGS), Control::Settings),
        (Some(FULLSCREEN), Control::Fullscreen),
        (toggle, Control::Toggle),
        (Some(session), session_control),
    ]
    .into_iter()
    .find_map(|(bounds, control)| bounds.filter(|b| b.contains(x, y, dpi)).map(|_| control))
}

pub fn scale(value: i32, dpi: u32) -> i32 {
    (value * dpi as i32 + 48) / 96
}

#[derive(Clone, Copy)]
pub(crate) struct Box2 {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

impl Box2 {
    pub(crate) const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub(crate) fn physical(self, dpi: u32) -> RECT {
        RECT {
            left: scale(self.x, dpi),
            top: scale(self.y, dpi),
            right: scale(self.x + self.width, dpi),
            bottom: scale(self.y + self.height, dpi),
        }
    }

    pub(crate) fn contains(self, x: i32, y: i32, dpi: u32) -> bool {
        let rect = self.physical(dpi);
        x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
    }

    fn distance(self, x: f32, y: f32, radius: f32) -> f32 {
        let half_width = self.width as f32 * 0.5;
        let half_height = self.height as f32 * 0.5;
        let dx = (x - self.x as f32 - half_width).abs() - half_width + radius;
        let dy = (y - self.y as f32 - half_height).abs() - half_height + radius;
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
    }
}

fn mix(base: u32, tint: u32, amount: f32) -> u32 {
    let weight = (amount.clamp(0.0, 1.0) * 256.0) as u32;
    let red_blue = ((base & 0xff00ff) * (256 - weight) + (tint & 0xff00ff) * weight) >> 8;
    let green = ((base & 0xff00) * (256 - weight) + (tint & 0xff00) * weight) >> 8;
    (red_blue & 0xff00ff) | (green & 0xff00)
}

fn coverage(distance: f32, antialias: f32) -> f32 {
    (0.5 - distance / antialias).clamp(0.0, 1.0)
}

fn glow(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let strength = 1.0 - ((x - cx) / rx).powi(2) - ((y - cy) / ry).powi(2);
    strength.max(0.0).powi(2)
}

fn surface_pixel(x: f32, y: f32, aa: f32, height: i32, clock: bool) -> u32 {
    let outer = Box2::new(8, 7, 408, height - 21).distance(x, y, 32.0);
    let glass = coverage(outer, aa);
    let shadow = (1.0 - Box2::new(9, 12, 406, height - 21).distance(x, y, 32.0) / 9.0)
        .clamp(0.0, 1.0)
        .powi(2);
    let opacity = 231.0 + 14.0 * (y / 210.0).clamp(0.0, 1.0);
    let alpha = (glass * opacity + (1.0 - glass) * shadow * 51.0) as u32;
    if glass == 0.0 {
        return alpha << 24 | 0x080d19;
    }

    let panel_y = y;
    let y = y * HEIGHT as f32 / height as f32;
    let mut color = mix(0x101a2b, 0x405a7c, (1.0 - y / 310.0) * 0.64);
    color = mix(color, 0x316b78, glow(x, y, 335.0, 9.0, 244.0, 172.0) * 0.62);
    color = mix(
        color,
        0x545583,
        glow(x, y, 14.0, 130.0, 210.0, 181.0) * 0.49,
    );
    color = mix(
        color,
        0x215e59,
        glow(x, y, 118.0, 307.0, 220.0, 127.0) * 0.62,
    );
    let top_sheen = (1.0 - ((y - 27.0 + x * 0.035) / 36.0).abs()).max(0.0);
    color = mix(color, 0xa6cadf, top_sheen.powi(2) * 0.13);

    let rim = (1.0 - (outer + 0.6).abs() / (1.1 * aa)).max(0.0);
    let highlight = 0.21 + 0.52 * (1.0 - y / 315.0) * (1.0 - 0.47 * x / 424.0);
    color = mix(color, 0xe2f6ff, rim * highlight);

    if !clock {
        return alpha << 24 | mix(color, 0x101a2b, 0.50);
    }
    let y = panel_y;
    let inset = Box2::new(25, 190, 374, 99).distance(x, y, 21.0);
    color = mix(color, 0x0d1926, coverage(inset, aa) * 0.45);
    color = mix(color, 0xc3e8f1, (1.0 - inset.abs() / aa).max(0.0) * 0.25);

    for (bounds, radius, tint, strength) in [
        (PIN, 12.0, 0x93d4d1, 0.16),
        (HIDE, 12.0, 0xb3d3ec, 0.10),
        (SETTINGS, 12.0, 0xb3d3ec, 0.10),
        (FULLSCREEN, 12.0, 0xb3d3ec, 0.10),
        (TRACK, 2.0, 0xa0bfcc, 0.26),
    ] {
        let distance = bounds.distance(x, y, radius);
        color = mix(color, tint, coverage(distance, aa) * strength);
        color = mix(color, 0xe4ffff, (1.0 - distance.abs() / aa).max(0.0) * 0.16);
    }

    let logo = (x - 42.0).hypot(y - 40.0);
    color = mix(color, MINT, coverage((logo - 7.2).abs() - 0.75, aa));
    color = mix(color, MINT, coverage((x - 44.6).hypot(y - 37.7) - 2.4, aa));
    color = icon_pixels(color, x, y, aa);
    alpha << 24 | color
}

fn icon_pixels(mut color: u32, x: f32, y: f32, aa: f32) -> u32 {
    for ((x1, y1), (x2, y2)) in [
        ((334.0, 35.0), (342.0, 35.0)),
        ((336.0, 35.0), (336.0, 40.0)),
        ((340.0, 35.0), (340.0, 40.0)),
        ((336.0, 40.0), (333.5, 43.0)),
        ((340.0, 40.0), (342.5, 43.0)),
        ((333.5, 43.0), (342.5, 43.0)),
        ((338.0, 43.0), (338.0, 47.0)),
        ((371.0, 40.0), (381.0, 40.0)),
        ((294.0, 38.0), (294.0, 34.0)),
        ((294.0, 34.0), (298.0, 34.0)),
        ((302.0, 34.0), (306.0, 34.0)),
        ((306.0, 34.0), (306.0, 38.0)),
        ((294.0, 42.0), (294.0, 46.0)),
        ((294.0, 46.0), (298.0, 46.0)),
        ((302.0, 46.0), (306.0, 46.0)),
        ((306.0, 46.0), (306.0, 42.0)),
    ] {
        let dx: f32 = x2 - x1;
        let dy: f32 = y2 - y1;
        let position = (((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        let distance = (x - x1 - position * dx).hypot(y - y1 - position * dy);
        color = mix(color, MUTED, coverage(distance - 0.65, aa));
    }
    if (x - 262.0).abs() < 9.0 && (y - 40.0).abs() < 9.0 {
        let dx = x - 262.0;
        let dy = y - 40.0;
        let r = dx.hypot(dy);
        let tooth = (dy.atan2(dx) * 8.0).cos().max(0.0);
        let gear = coverage(r - (5.5 + 2.1 * tooth), aa) * coverage(3.0 - r, aa);
        color = mix(color, MUTED, gear);
    }
    color
}

pub(crate) struct Layer {
    pub(crate) dpi: u32,
    width: i32,
    height: i32,
    pub(crate) dib: Dib,
    backdrop: Vec<u32>,
    text_mask: Option<Dib>,
}

impl Layer {
    pub(crate) fn new(dpi: u32, logical_height: i32, clock: bool) -> io::Result<Self> {
        let width = scale(WIDTH, dpi);
        let height = scale(logical_height, dpi);
        let dib = Dib::new(width, height)?;
        let aa = 96.0 / dpi as f32;
        let mut backdrop = Vec::with_capacity((width * height) as usize);
        for row in 0..height {
            for column in 0..width {
                backdrop.push(surface_pixel(
                    (column as f32 + 0.5) * aa,
                    (row as f32 + 0.5) * aa,
                    aa,
                    logical_height,
                    clock,
                ));
            }
        }
        Ok(Self {
            dpi,
            width,
            height,
            dib,
            backdrop,
            text_mask: None,
        })
    }

    pub(crate) fn reset(&mut self) {
        self.dib.pixels().copy_from_slice(&self.backdrop);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ChromeKey {
    month: u16,
    day: u16,
    weekday: u16,
    pinned: bool,
    progress_width: i32,
    status_label: &'static str,
    status_tint: u32,
    status_seconds: u64,
    toggle_label: Option<&'static str>,
    action_label: &'static str,
}

pub struct Glass {
    pub dpi: u32,
    layer: Layer,
    clock: Digits,
    label: Font,
    small: Font,
    deck: Option<CardDeck>,
    chrome: Vec<u32>,
    chrome_key: Option<ChromeKey>,
    last_cards: Option<(bool, [CardFlip; 3])>,
}

impl Glass {
    pub fn new(dpi: u32) -> io::Result<Self> {
        let layer = Layer::new(dpi, HEIGHT, true)?;
        let clock = Digits::new(layer.dib.dc, dpi, 77)?;
        Ok(Self {
            dpi,
            layer,
            clock,
            label: Font::for_layer(dpi, 16, FW_SEMIBOLD)?,
            small: Font::for_layer(dpi, 13, FW_NORMAL)?,
            deck: None,
            chrome: Vec::new(),
            chrome_key: None,
            last_cards: None,
        })
    }

    pub fn reset_cache(&mut self) {
        self.chrome_key = None;
        self.last_cards = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        hwnd: HWND,
        face: Face,
        flips: [CardFlip; 3],
        reminder: Reminder,
        now_ms: u64,
        pinned: bool,
        force: bool,
    ) -> io::Result<()> {
        let (value, total) = reminder.progress(now_ms);
        let status = Status::new(reminder, now_ms);
        let width = (value * TRACK.width as u64 / total) as i32;
        let (toggle, session) = actions(reminder);
        let toggle_label = toggle.map(|_| {
            if matches!(reminder.phase, Phase::Paused { .. }) {
                "继续"
            } else {
                "暂停"
            }
        });
        let action = if reminder.waiting_for_focus() {
            "开始专注"
        } else if reminder.session == Session::Rest {
            "提前结束休息"
        } else {
            "我已起身"
        };

        let chrome_key = ChromeKey {
            month: face.local.wMonth,
            day: face.local.wDay,
            weekday: face.local.wDayOfWeek,
            pinned,
            progress_width: width,
            status_label: status.label,
            status_tint: status.tint,
            status_seconds: status.seconds,
            toggle_label,
            action_label: action,
        };
        let cards_key = (face.seconds, flips);
        if !force && self.chrome_key == Some(chrome_key) && self.last_cards == Some(cards_key) {
            return Ok(());
        }

        if self.chrome_key != Some(chrome_key) {
            self.layer.reset();
            if width > 0 {
                self.layer.paint_box(Box2 { width, ..TRACK }, status.tint);
            }
            if pinned {
                self.layer.paint_box(Box2::new(346, 28, 5, 5), MINT);
            }
            if let Some(toggle) = toggle {
                self.layer.paint_box(toggle, 0x476175);
            }
            self.layer.paint_box(session, 0x9bead7);

            let day =
                ["日", "一", "二", "三", "四", "五", "六"][usize::from(face.local.wDayOfWeek)];
            let date = Text::format(format_args!(
                "{}月{}日 · 星期{}",
                face.local.wMonth, face.local.wDay, day
            ));
            let countdown = Text::format(format_args!(
                "{:02}:{:02}",
                status.seconds / 60,
                status.seconds % 60
            ));

            self.layer
                .text(&self.label, 61, 29, &Text::from("LoopExit"), WHITE)?;
            self.layer.text(&self.small, 33, 58, &date, MUTED)?;
            self.layer
                .text(&self.label, 42, 202, &Text::from(status.label), WHITE)?;
            self.layer.aligned_text(
                Box2::new(319, 202, 62, 22),
                &countdown,
                status.tint,
                DT_RIGHT,
                &self.label,
            )?;
            if let (Some(bounds), Some(label)) = (toggle, toggle_label) {
                self.layer.aligned_text(
                    bounds,
                    &Text::from(label),
                    WHITE,
                    DT_CENTER,
                    &self.small,
                )?;
            }
            self.layer.aligned_text(
                session,
                &Text::from(action),
                0x122e2a,
                DT_CENTER,
                &self.small,
            )?;

            let pixels = self.layer.dib.pixels_ref();
            self.chrome.resize(pixels.len(), 0);
            self.chrome.copy_from_slice(pixels);
            self.chrome_key = Some(chrome_key);
        } else {
            self.layer.dib.pixels().copy_from_slice(&self.chrome);
        }

        if self
            .deck
            .as_ref()
            .is_none_or(|deck| deck.seconds != face.seconds)
        {
            self.deck = Some(CardDeck::new(
                Box2::new(32, 80, 360, 98).physical(self.dpi),
                scale(10, self.dpi),
                face.seconds,
                CardTheme::glass(self.dpi),
            ));
        }
        if let Some(deck) = self.deck.as_mut() {
            deck.draw_into(
                self.layer.dib.pixels(),
                self.layer.width as usize,
                &self.clock,
                flips,
            )?;
        }
        self.last_cards = Some(cards_key);

        self.layer.present(hwnd)
    }
}

impl Layer {
    pub(crate) fn present(&mut self, hwnd: HWND) -> io::Result<()> {
        ok(unsafe { GdiFlush() })?;
        for (pixel, base) in self.dib.pixels().iter_mut().zip(&self.backdrop) {
            let alpha = base >> 24;
            let red_blue = (((*pixel & 0xff00ff) * (alpha + 1)) >> 8) & 0xff00ff;
            let green = (((*pixel & 0xff00) * (alpha + 1)) >> 8) & 0xff00;
            *pixel = (alpha << 24) | red_blue | green;
        }

        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let origin = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        ok(unsafe {
            UpdateLayeredWindow(
                hwnd,
                null_mut(),
                std::ptr::null(),
                &size,
                self.dib.dc,
                &origin,
                0,
                &blend,
                ULW_ALPHA,
            )
        })
    }

    pub(crate) fn aligned_text(
        &mut self,
        bounds: Box2,
        text: &Text,
        rgb: u32,
        align: u32,
        font: &Font,
    ) -> io::Result<()> {
        self.draw_text(
            bounds.physical(self.dpi),
            text,
            rgb,
            align | DT_VCENTER,
            font,
        )
    }

    pub(crate) fn paint_box(&mut self, bounds: Box2, tint: u32) {
        let rect = bounds.physical(self.dpi);
        let aa = 96.0 / self.dpi as f32;
        let pixels = self.dib.pixels();
        for y in rect.top..rect.bottom {
            for x in rect.left..rect.right {
                let index = (y * self.width + x) as usize;
                let distance = bounds.distance(
                    (x as f32 + 0.5) * aa,
                    (y as f32 + 0.5) * aa,
                    bounds.width.min(bounds.height) as f32 / 2.0,
                );
                pixels[index] = mix(pixels[index], tint, coverage(distance, aa));
            }
        }
    }

    pub(crate) fn text(
        &mut self,
        font: &Font,
        x: i32,
        y: i32,
        text: &Text,
        rgb: u32,
    ) -> io::Result<()> {
        let dc = self.dib.dc;
        let selected = Selected::new(dc, font.0)?;
        let mut size = SIZE::default();
        unsafe {
            ok(GetTextExtentPoint32W(
                dc,
                text.units.as_ptr(),
                text.len as i32,
                &mut size,
            ))?;
        }
        drop(selected);
        let left = scale(x, self.dpi);
        let top = scale(y, self.dpi);
        let bounds = RECT {
            left,
            top,
            right: (left + (size.cx + 1) / TEXT_SCALE + 2).min(self.width),
            bottom: (top + (size.cy + 1) / TEXT_SCALE).min(self.height),
        };
        self.draw_text(bounds, text, rgb, DT_LEFT, font)
    }

    fn draw_text(
        &mut self,
        bounds: RECT,
        text: &Text,
        rgb: u32,
        format: DRAW_TEXT_FORMAT,
        font: &Font,
    ) -> io::Result<()> {
        let width = (bounds.right - bounds.left) * TEXT_SCALE;
        let height = (bounds.bottom - bounds.top) * TEXT_SCALE;
        let stride = self.width * TEXT_SCALE;
        // Rasterize at twice the display resolution and use grayscale coverage on the glass.
        if self
            .text_mask
            .as_ref()
            .is_none_or(|mask| mask.len < (stride * height) as usize)
        {
            self.text_mask = Some(Dib::new(stride, height)?);
        }
        let mask = self.text_mask.as_mut().unwrap();
        let dc = mask.dc;
        let _selected = Selected::new(dc, font.0)?;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        unsafe {
            ok(PatBlt(dc, 0, 0, width, height, BLACKNESS))?;
            SetTextColor(dc, 0xffffff);
            ok(DrawTextW(
                dc,
                text.units.as_ptr(),
                text.len as i32,
                &mut rect,
                format | DT_SINGLELINE | DT_NOPREFIX,
            ))?;
            ok(GdiFlush())?;
        }

        let stride = stride as usize;
        let pixels = self.dib.pixels();
        let samples = mask.pixels();
        for y in 0..(bounds.bottom - bounds.top) as usize {
            let sample = y * TEXT_SCALE as usize * stride;
            let start = ((bounds.top as usize + y) * self.width as usize) + bounds.left as usize;
            let row = &mut pixels[start..start + (bounds.right - bounds.left) as usize];
            for (x, pixel) in row.iter_mut().enumerate() {
                let i = sample + x * TEXT_SCALE as usize;
                let sum = (samples[i] & 0xff)
                    + (samples[i + 1] & 0xff)
                    + (samples[i + stride] & 0xff)
                    + (samples[i + stride + 1] & 0xff);
                if sum != 0 {
                    *pixel = mix(*pixel, rgb, sum as f32 / (4.0 * 255.0));
                }
            }
        }
        Ok(())
    }
}

pub(crate) struct Text {
    units: [u16; 48],
    len: usize,
}

impl Text {
    pub(crate) fn format(args: fmt::Arguments<'_>) -> Self {
        let mut text = Self {
            units: [0; 48],
            len: 0,
        };
        text.write_fmt(args)
            .expect("widget labels fit in 48 UTF-16 units");
        text
    }

    pub(crate) fn from(value: &str) -> Self {
        Self::format(format_args!("{value}"))
    }
}

impl Write for Text {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        for unit in value.encode_utf16() {
            *self.units.get_mut(self.len).ok_or(fmt::Error)? = unit;
            self.len += 1;
        }
        Ok(())
    }
}

pub(crate) struct Dib {
    pub(crate) dc: HDC,
    bitmap: HBITMAP,
    pixels: *mut u32,
    len: usize,
}

impl Dib {
    pub(crate) fn new(width: i32, height: i32) -> io::Result<Self> {
        let dc = unsafe { CreateCompatibleDC(null_mut()) };
        if dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut dib = Self {
            dc,
            bitmap: null_mut(),
            pixels: null_mut(),
            len: (width * height) as usize,
        };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels: *mut c_void = null_mut();
        dib.bitmap =
            unsafe { CreateDIBSection(dib.dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0) };
        if dib.bitmap.is_null() || pixels.is_null() {
            return Err(io::Error::last_os_error());
        }
        let previous = unsafe { SelectObject(dib.dc, dib.bitmap) };
        if previous.is_null() || previous as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        dib.pixels = pixels.cast();
        ok(unsafe { SetBkMode(dib.dc, TRANSPARENT as i32) })?;
        Ok(dib)
    }

    pub(crate) fn pixels(&mut self) -> &mut [u32] {
        // The bitmap owns this buffer. The caller flushes any batched GDI writes before reading it.
        unsafe { slice::from_raw_parts_mut(self.pixels, self.len) }
    }

    pub(crate) fn pixels_ref(&self) -> &[u32] {
        // The bitmap owns this buffer. The caller flushes any batched GDI writes before reading it.
        unsafe { slice::from_raw_parts(self.pixels, self.len) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            // Deleting the DC first deselects the DIB, including on partial construction failures.
            DeleteDC(self.dc);
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}

pub(crate) struct Font(pub(crate) HFONT);

impl Font {
    pub(crate) fn for_layer(dpi: u32, size: i32, weight: u32) -> io::Result<Self> {
        Self::new(dpi * TEXT_SCALE as u32, size, weight)
    }

    pub(crate) fn new(dpi: u32, size: i32, weight: u32) -> io::Result<Self> {
        let font = unsafe {
            CreateFontW(
                -scale(size, dpi),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                DEFAULT_PITCH as u32,
                w!("Microsoft YaHei"),
            )
        };
        if font.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(font))
        }
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.0) };
    }
}

pub(crate) struct Selected(HDC, HGDIOBJ);

impl Selected {
    pub(crate) fn new(dc: HDC, object: HGDIOBJ) -> io::Result<Self> {
        let previous = unsafe { SelectObject(dc, object) };
        if previous.is_null() || previous as isize == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(dc, previous))
        }
    }
}

impl Drop for Selected {
    fn drop(&mut self) {
        unsafe { SelectObject(self.0, self.1) };
    }
}

pub(crate) fn ok(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
