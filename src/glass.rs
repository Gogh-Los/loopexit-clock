use std::ffi::c_void;
use std::fmt::{self, Write};
use std::io;
use std::mem::size_of;
use std::ptr::null_mut;
use std::slice;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ULW_ALPHA, UPDATELAYEREDWINDOWINFO, UpdateLayeredWindow, UpdateLayeredWindowIndirect,
};
use windows_sys::w;

use crate::flip::{CardDeck, CardFlip, CardTheme, Digits, Face, Status};
use crate::reminder::{Phase, Reminder, Session};
use crate::stats::TodaySummary;

pub const WIDTH: i32 = 424;
pub const HEIGHT: i32 = 348;

const TEXT_SCALE: i32 = 2;

const STATS: Box2 = Box2::new(208, 24, 32, 32);
const PIN: Box2 = Box2::new(322, 24, 32, 32);
const HIDE: Box2 = Box2::new(360, 24, 32, 32);
const SETTINGS: Box2 = Box2::new(246, 24, 32, 32);
const FULLSCREEN: Box2 = Box2::new(284, 24, 32, 32);
const TOGGLE: Box2 = Box2::new(42, 249, 164, 28);
const SESSION: Box2 = Box2::new(216, 249, 165, 28);
const TRACK: Box2 = Box2::new(42, 232, 339, 5);
const TODAY_BAR: Box2 = Box2::new(25, 297, 374, 26);

pub(crate) const WHITE: u32 = 0xf1f8ff;
pub(crate) const MUTED: u32 = 0xbdcede;
pub(crate) const MINT: u32 = 0xa2f1dd;
pub(crate) const WARM: u32 = 0xffd4ae;
const EXIT_ACCENT: u32 = 0xff6b7a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Stats,
    Pin,
    Hide,
    Settings,
    Fullscreen,
    Toggle,
    Extend,
    Session,
}

fn actions(reminder: Reminder) -> (Option<Box2>, Box2) {
    if reminder.session == Session::Rest || reminder.phase == Phase::Idle {
        (None, Box2::new(42, 249, 339, 28))
    } else {
        (Some(TOGGLE), SESSION)
    }
}

pub fn control_at(x: i32, y: i32, dpi: u32, reminder: Reminder) -> Option<Control> {
    let (toggle, session) = actions(reminder);
    let left_control = if reminder.focus_due() {
        Control::Extend
    } else {
        Control::Toggle
    };
    let session_control = if reminder.waiting_for_focus() {
        Control::Toggle
    } else {
        Control::Session
    };
    [
        (Some(STATS), Control::Stats),
        (Some(PIN), Control::Pin),
        (Some(HIDE), Control::Hide),
        (Some(SETTINGS), Control::Settings),
        (Some(FULLSCREEN), Control::Fullscreen),
        (toggle, left_control),
        (Some(session), session_control),
        (Some(TODAY_BAR), Control::Stats),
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

    pub(crate) fn distance(self, x: f32, y: f32, radius: f32) -> f32 {
        let half_width = self.width as f32 * 0.5;
        let half_height = self.height as f32 * 0.5;
        let dx = (x - self.x as f32 - half_width).abs() - half_width + radius;
        let dy = (y - self.y as f32 - half_height).abs() - half_height + radius;
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
    }
}

pub(crate) fn mix(base: u32, tint: u32, amount: f32) -> u32 {
    let weight = (amount.clamp(0.0, 1.0) * 256.0) as u32;
    let red_blue = ((base & 0xff00ff) * (256 - weight) + (tint & 0xff00ff) * weight) >> 8;
    let green = ((base & 0xff00) * (256 - weight) + (tint & 0xff00) * weight) >> 8;
    (red_blue & 0xff00ff) | (green & 0xff00)
}

pub(crate) fn coverage(distance: f32, antialias: f32) -> f32 {
    (0.5 - distance / antialias).clamp(0.0, 1.0)
}

fn glow(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let strength = 1.0 - ((x - cx) / rx).powi(2) - ((y - cy) / ry).powi(2);
    strength.max(0.0).powi(2)
}

fn surface_pixel(
    x: f32,
    y: f32,
    aa: f32,
    width: i32,
    height: i32,
    radius: f32,
    clock: bool,
) -> u32 {
    let outer = Box2::new(8, 7, width - 16, height - 21).distance(x, y, radius);
    let glass = coverage(outer, aa);
    let shadow = (1.0 - Box2::new(9, 12, width - 18, height - 21).distance(x, y, radius) / 9.0)
        .clamp(0.0, 1.0)
        .powi(2);
    let opacity = 231.0 + 14.0 * (y / 210.0).clamp(0.0, 1.0);
    let alpha = (glass * opacity + (1.0 - glass) * shadow * 51.0) as u32;
    if glass == 0.0 {
        return alpha << 24 | 0x080d19;
    }

    let panel_y = y;
    let sx = x * WIDTH as f32 / width as f32;
    let sy = y * HEIGHT as f32 / height as f32;
    let mut color = mix(0x101a2b, 0x405a7c, (1.0 - sy / 310.0) * 0.64);
    color = mix(
        color,
        0x316b78,
        glow(sx, sy, 335.0, 9.0, 244.0, 172.0) * 0.62,
    );
    color = mix(
        color,
        0x545583,
        glow(sx, sy, 14.0, 130.0, 210.0, 181.0) * 0.49,
    );
    color = mix(
        color,
        0x215e59,
        glow(sx, sy, 118.0, 307.0, 220.0, 127.0) * 0.62,
    );
    let top_sheen = (1.0 - ((sy - 27.0 + sx * 0.035) / 36.0).abs()).max(0.0);
    color = mix(color, 0xa6cadf, top_sheen.powi(2) * 0.13);

    let rim = (1.0 - (outer + 0.6).abs() / (1.1 * aa)).max(0.0);
    let highlight = 0.21 + 0.52 * (1.0 - sy / 315.0) * (1.0 - 0.47 * sx / 424.0);
    color = mix(color, 0xe2f6ff, rim * highlight);

    if !clock {
        return alpha << 24 | mix(color, 0x101a2b, 0.50);
    }
    let y = panel_y;
    let inset = Box2::new(25, 190, 374, 99).distance(x, y, 21.0);
    color = mix(color, 0x0d1926, coverage(inset, aa) * 0.45);
    color = mix(color, 0xc3e8f1, (1.0 - inset.abs() / aa).max(0.0) * 0.25);

    let bar = TODAY_BAR.distance(x, y, 12.0);
    color = mix(color, 0x0d1926, coverage(bar, aa) * 0.36);
    color = mix(color, 0xc3e8f1, (1.0 - bar.abs() / aa).max(0.0) * 0.16);

    for (bounds, radius, tint, strength) in [
        (STATS, 12.0, 0xb3d3ec, 0.10),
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

pub(crate) fn segment_distance(x: f32, y: f32, (x1, y1): (f32, f32), (x2, y2): (f32, f32)) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let position = (((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (x - x1 - position * dx).hypot(y - y1 - position * dy)
}

fn icon_pixels(mut color: u32, x: f32, y: f32, aa: f32) -> u32 {
    for (start, end) in [
        ((334.0, 35.0), (342.0, 35.0)),
        ((336.0, 35.0), (336.0, 40.0)),
        ((340.0, 35.0), (340.0, 40.0)),
        ((336.0, 40.0), (333.5, 43.0)),
        ((340.0, 40.0), (342.5, 43.0)),
        ((333.5, 43.0), (342.5, 43.0)),
        ((338.0, 43.0), (338.0, 47.0)),
        ((294.0, 38.0), (294.0, 34.0)),
        ((294.0, 34.0), (298.0, 34.0)),
        ((302.0, 34.0), (306.0, 34.0)),
        ((306.0, 34.0), (306.0, 38.0)),
        ((294.0, 42.0), (294.0, 46.0)),
        ((294.0, 46.0), (298.0, 46.0)),
        ((302.0, 46.0), (306.0, 46.0)),
        ((306.0, 46.0), (306.0, 42.0)),
    ] {
        let distance = segment_distance(x, y, start, end);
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
    for (start, end) in [
        ((219.0, 41.0), (219.0, 45.5)),
        ((224.0, 34.5), (224.0, 45.5)),
        ((229.0, 37.5), (229.0, 45.5)),
    ] {
        let distance = segment_distance(x, y, start, end);
        color = mix(color, MUTED, coverage(distance - 1.05, aa));
    }
    color
}

pub(crate) struct Layer {
    pub(crate) dpi: u32,
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) dib: Dib,
    pub(crate) backdrop: Vec<u32>,
    text_mask: Option<Dib>,
}

impl Layer {
    pub(crate) fn new(dpi: u32, logical_height: i32, clock: bool) -> io::Result<Self> {
        Self::with_size(dpi, WIDTH, logical_height, 32.0, clock)
    }

    pub(crate) fn with_size(
        dpi: u32,
        logical_width: i32,
        logical_height: i32,
        radius: f32,
        clock: bool,
    ) -> io::Result<Self> {
        let width = scale(logical_width, dpi);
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
                    logical_width,
                    logical_height,
                    radius,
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

    pub(crate) fn paint_logo(&mut self, cx: f32, cy: f32) {
        let bounds = Box2::new(cx as i32 - 11, cy as i32 - 11, 22, 22).physical(self.dpi);
        let aa = 96.0 / self.dpi as f32;
        let pixels = self.dib.pixels();
        for y in bounds.top.max(0)..bounds.bottom.min(self.height) {
            let ly = (y as f32 + 0.5) * aa;
            for x in bounds.left.max(0)..bounds.right.min(self.width) {
                let lx = (x as f32 + 0.5) * aa;
                let index = (y * self.width + x) as usize;
                let ring = (lx - cx).hypot(ly - cy);
                let mut color = mix(pixels[index], MINT, coverage((ring - 7.2).abs() - 0.75, aa));
                color = mix(
                    color,
                    MINT,
                    coverage((lx - (cx + 2.6)).hypot(ly - (cy - 2.3)) - 2.4, aa),
                );
                pixels[index] = color;
            }
        }
    }

    pub(crate) fn paint_rounded(
        &mut self,
        bounds: Box2,
        radius: f32,
        tint: u32,
        strength: f32,
        border_tint: u32,
        border_strength: f32,
    ) {
        let rect = Box2::new(
            bounds.x - 2,
            bounds.y - 2,
            bounds.width + 4,
            bounds.height + 4,
        )
        .physical(self.dpi);
        let aa = 96.0 / self.dpi as f32;
        let pixels = self.dib.pixels();
        for y in rect.top.max(0)..rect.bottom.min(self.height) {
            let ly = (y as f32 + 0.5) * aa;
            for x in rect.left.max(0)..rect.right.min(self.width) {
                let lx = (x as f32 + 0.5) * aa;
                let index = (y * self.width + x) as usize;
                let dist = bounds.distance(lx, ly, radius);
                let mut color = mix(pixels[index], tint, coverage(dist, aa) * strength);
                if border_strength > 0.0 {
                    color = mix(
                        color,
                        border_tint,
                        (1.0 - dist.abs() / aa).max(0.0) * border_strength,
                    );
                }
                pixels[index] = color;
            }
        }
    }

    fn paint_hide_minus(&mut self) {
        let rect = Box2::new(369, 38, 14, 4).physical(self.dpi);
        let aa = 96.0 / self.dpi as f32;
        let pixels = self.dib.pixels();
        for y in rect.top.max(0)..rect.bottom.min(self.height) {
            let ly = (y as f32 + 0.5) * aa;
            for x in rect.left.max(0)..rect.right.min(self.width) {
                let lx = (x as f32 + 0.5) * aa;
                let index = (y * self.width + x) as usize;
                let distance = segment_distance(lx, ly, (371.0, 40.0), (381.0, 40.0));
                pixels[index] = mix(pixels[index], MUTED, coverage(distance - 0.65, aa));
            }
        }
    }

    fn paint_hide_hold(&mut self, progress: f32) {
        let progress = progress.clamp(0.0, 1.0);
        let rect = Box2::new(356, 20, 40, 40).physical(self.dpi);
        let aa = 96.0 / self.dpi as f32;
        let mid = progress * std::f32::consts::PI;
        let pixels = self.dib.pixels();
        let backdrop = &self.backdrop;
        for py in rect.top.max(0)..rect.bottom.min(self.height) {
            let ly = (py as f32 + 0.5) * aa;
            for px in rect.left.max(0)..rect.right.min(self.width) {
                let lx = (px as f32 + 0.5) * aa;
                let index = (py * self.width + px) as usize;
                let mut color = backdrop[index] & 0x00ff_ffff;

                let box_dist = HIDE.distance(lx, ly, 12.0);
                color = mix(
                    color,
                    EXIT_ACCENT,
                    coverage(box_dist, aa) * (0.14 + 0.14 * progress),
                );

                let ring_cov = coverage((box_dist - 0.5).abs() - 1.15, aa);
                if ring_cov > 0.0 {
                    color = mix(color, 0xe4ffff, ring_cov * 0.16);
                    if progress > 0.001 {
                        let sweep = if progress >= 0.999 {
                            1.0
                        } else {
                            let dx = lx - 376.0;
                            let dy = ly - 40.0;
                            let r = dx.hypot(dy);
                            let angle = dx.atan2(-dy);
                            let theta = if angle >= 0.0 {
                                angle
                            } else {
                                angle + std::f32::consts::TAU
                            };
                            let delta = ((theta - mid + std::f32::consts::PI)
                                .rem_euclid(std::f32::consts::TAU)
                                - std::f32::consts::PI)
                                .abs()
                                - mid;
                            coverage(delta * r, aa)
                        };
                        color = mix(color, EXIT_ACCENT, ring_cov * sweep);
                    }
                }

                let d1 = segment_distance(lx, ly, (371.8, 35.8), (380.2, 44.2));
                let d2 = segment_distance(lx, ly, (380.2, 35.8), (371.8, 44.2));
                color = mix(color, WHITE, coverage(d1.min(d2) - 0.75, aa));
                pixels[index] = color;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftButton {
    None,
    Pause,
    Resume,
    Extend(u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ChromeKey {
    month: u16,
    day: u16,
    weekday: u16,
    seconds: bool,
    pinned: bool,
    progress_width: i32,
    status_label: &'static str,
    status_tint: u32,
    status_seconds: u64,
    left_button: LeftButton,
    action_label: &'static str,
    today: TodaySummary,
    slack_today_secs: Option<u64>,
}

fn union_rect(acc: &mut Option<RECT>, rect: RECT) {
    *acc = Some(match *acc {
        Some(existing) => RECT {
            left: existing.left.min(rect.left),
            top: existing.top.min(rect.top),
            right: existing.right.max(rect.right),
            bottom: existing.bottom.max(rect.bottom),
        },
        None => rect,
    });
}

pub struct Glass {
    pub dpi: u32,
    layer: Layer,
    clock: Digits,
    label: Font,
    small: Font,
    tiny: Font,
    deck: Option<CardDeck>,
    chrome_key: Option<ChromeKey>,
    last_cards: Option<(bool, [CardFlip; 3])>,
    last_hide: Option<u16>,
    presented_once: bool,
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
            tiny: Font::for_layer(dpi, 12, FW_NORMAL)?,
            deck: None,
            chrome_key: None,
            last_cards: None,
            last_hide: None,
            presented_once: false,
        })
    }

    pub fn reset_cache(&mut self) {
        self.chrome_key = None;
        self.last_cards = None;
        self.last_hide = None;
        self.presented_once = false;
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
        focus_seconds: u32,
        extend_minutes: u32,
        today: TodaySummary,
        slacking_ms: Option<u64>,
        slack_today_secs: Option<u64>,
        hide_progress: Option<f32>,
        force: bool,
    ) -> io::Result<()> {
        if let Some(dirty) = self.render_to_surface(
            face,
            flips,
            reminder,
            now_ms,
            pinned,
            focus_seconds,
            extend_minutes,
            today,
            slacking_ms,
            slack_today_secs,
            hide_progress,
            force,
        )? {
            self.layer.present_layered(hwnd, dirty)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_to_surface(
        &mut self,
        face: Face,
        flips: [CardFlip; 3],
        reminder: Reminder,
        now_ms: u64,
        pinned: bool,
        focus_seconds: u32,
        extend_minutes: u32,
        today: TodaySummary,
        slacking_ms: Option<u64>,
        slack_today_secs: Option<u64>,
        hide_progress: Option<f32>,
        force: bool,
    ) -> io::Result<Option<Option<RECT>>> {
        let (value, total) = reminder.progress(now_ms);
        let status = Status::new(reminder, now_ms, focus_seconds, slacking_ms);
        let width = (value * TRACK.width as u64 / total) as i32;
        let (toggle, session) = actions(reminder);
        let left_button = if toggle.is_none() {
            LeftButton::None
        } else if reminder.focus_due() {
            LeftButton::Extend(extend_minutes)
        } else if matches!(reminder.phase, Phase::Paused { .. }) {
            LeftButton::Resume
        } else {
            LeftButton::Pause
        };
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
            seconds: face.seconds,
            pinned,
            progress_width: width,
            status_label: status.label,
            status_tint: status.tint,
            status_seconds: status.seconds,
            left_button,
            action_label: action,
            today,
            slack_today_secs,
        };
        let cards_key = (face.seconds, flips);
        let hide_key = hide_progress.map(|p| (p.clamp(0.0, 1.0) * 1000.0).round() as u16);
        if !force
            && self.presented_once
            && self.chrome_key == Some(chrome_key)
            && self.last_cards == Some(cards_key)
            && self.last_hide == hide_key
        {
            return Ok(None);
        }

        if !self.presented_once || self.chrome_key != Some(chrome_key) {
            self.layer.reset();
            self.layer.paint_hide_minus();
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
                Box2::new(291, 202, 90, 22),
                &countdown,
                status.tint,
                DT_RIGHT,
                &self.label,
            )?;
            if let Some(bounds) = toggle {
                let label = match left_button {
                    LeftButton::Pause => Text::from("暂停"),
                    LeftButton::Resume => Text::from("继续"),
                    LeftButton::Extend(minutes) => {
                        Text::format(format_args!("再专注{minutes}分钟"))
                    }
                    LeftButton::None => Text::from(""),
                };
                self.layer
                    .aligned_text(bounds, &label, WHITE, DT_CENTER, &self.small)?;
            }
            self.layer.aligned_text(
                session,
                &Text::from(action),
                0x122e2a,
                DT_CENTER,
                &self.small,
            )?;
            let summary = match (today.study_rate_percent(), slack_today_secs) {
                (Some(rate), Some(slack_secs)) => Text::format(format_args!(
                    "专注 {} 次 · 休息 {} 次 · 超频 {} 次 · 好学率 {}% · 摸鱼 {:02}:{:02}",
                    today.focus_count,
                    today.rest_count,
                    today.overclock_count,
                    rate,
                    slack_secs / 60,
                    slack_secs % 60
                )),
                (None, Some(slack_secs)) => Text::format(format_args!(
                    "专注 {} 次 · 休息 {} 次 · 超频 {} 次 · 好学率 -- · 摸鱼 {:02}:{:02}",
                    today.focus_count,
                    today.rest_count,
                    today.overclock_count,
                    slack_secs / 60,
                    slack_secs % 60
                )),
                (Some(rate), None) => Text::format(format_args!(
                    "专注 {} 次 · 休息 {} 次 · 超频 {} 次 · 好学率 {}%",
                    today.focus_count, today.rest_count, today.overclock_count, rate
                )),
                (None, None) => Text::format(format_args!(
                    "专注 {} 次 · 休息 {} 次 · 超频 {} 次 · 好学率 --",
                    today.focus_count, today.rest_count, today.overclock_count
                )),
            };
            self.layer
                .aligned_text(TODAY_BAR, &summary, MUTED, DT_CENTER, &self.tiny)?;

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
            if let Some(progress) = hide_progress {
                self.layer.paint_hide_hold(progress);
            }
            ok(unsafe { GdiFlush() })?;
            let full = RECT {
                left: 0,
                top: 0,
                right: self.layer.width,
                bottom: self.layer.height,
            };
            self.layer.premultiply_rect(full);
            self.chrome_key = Some(chrome_key);
            self.last_cards = Some(cards_key);
            self.last_hide = hide_key;
            self.presented_once = true;
            return Ok(Some(None));
        }

        let mut dirty: Option<RECT> = None;
        let prev_flips = self.last_cards.map(|(_, prev)| prev);
        if let Some(deck) = self.deck.as_mut() {
            let stride = self.layer.width as usize;
            for index in 0..deck.card_count() {
                if prev_flips.is_none_or(|prev| prev[index] != flips[index]) {
                    let rect = deck.card_rect(index);
                    self.layer.restore_rect(rect);
                    deck.draw_card_at(
                        index,
                        self.layer.dib.pixels(),
                        stride,
                        &self.clock,
                        flips[index],
                    )?;
                    self.layer.premultiply_rect(rect);
                    union_rect(&mut dirty, rect);
                }
            }
        }
        if hide_key != self.last_hide {
            let hide_rect = Box2::new(356, 20, 40, 40).physical(self.dpi);
            if let Some(progress) = hide_progress {
                self.layer.paint_hide_hold(progress);
            } else {
                self.layer.restore_rect(hide_rect);
                self.layer.paint_hide_minus();
            }
            self.layer.premultiply_rect(hide_rect);
            union_rect(&mut dirty, hide_rect);
        }
        self.last_cards = Some(cards_key);
        self.last_hide = hide_key;
        if force {
            Ok(Some(None))
        } else {
            Ok(dirty.map(Some))
        }
    }
}

impl Layer {
    pub(crate) fn clamp_rect(&self, rect: RECT) -> Option<RECT> {
        let clamped = RECT {
            left: rect.left.max(0),
            top: rect.top.max(0),
            right: rect.right.min(self.width),
            bottom: rect.bottom.min(self.height),
        };
        (clamped.left < clamped.right && clamped.top < clamped.bottom).then_some(clamped)
    }

    pub(crate) fn restore_rect(&mut self, rect: RECT) {
        let Some(rect) = self.clamp_rect(rect) else {
            return;
        };
        let stride = self.width as usize;
        let width = (rect.right - rect.left) as usize;
        let pixels = self.dib.pixels();
        for y in rect.top as usize..rect.bottom as usize {
            let start = y * stride + rect.left as usize;
            pixels[start..start + width].copy_from_slice(&self.backdrop[start..start + width]);
        }
    }

    pub(crate) fn premultiply_rect(&mut self, rect: RECT) {
        let Some(rect) = self.clamp_rect(rect) else {
            return;
        };
        let stride = self.width as usize;
        let width = (rect.right - rect.left) as usize;
        let pixels = self.dib.pixels();
        for y in rect.top as usize..rect.bottom as usize {
            let start = y * stride + rect.left as usize;
            for (pixel, base) in pixels[start..start + width]
                .iter_mut()
                .zip(&self.backdrop[start..start + width])
            {
                let alpha = base >> 24;
                let red_blue = (((*pixel & 0xff00ff) * (alpha + 1)) >> 8) & 0xff00ff;
                let green = (((*pixel & 0xff00) * (alpha + 1)) >> 8) & 0xff00;
                *pixel = (alpha << 24) | red_blue | green;
            }
        }
    }

    pub(crate) fn present(&mut self, hwnd: HWND) -> io::Result<()> {
        ok(unsafe { GdiFlush() })?;
        let full = RECT {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        };
        self.premultiply_rect(full);
        self.present_layered(hwnd, None)
    }

    pub(crate) fn present_layered(&self, hwnd: HWND, dirty: Option<RECT>) -> io::Result<()> {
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
        if let Some(dirty) = dirty {
            let Some(dirty) = self.clamp_rect(dirty) else {
                return Ok(());
            };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                hdcDst: null_mut(),
                pptDst: std::ptr::null(),
                psize: &size,
                hdcSrc: self.dib.dc,
                pptSrc: &origin,
                crKey: 0,
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: &dirty,
            };
            ok(unsafe { UpdateLayeredWindowIndirect(hwnd, &info) })
        } else {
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
    units: [u16; 64],
    len: usize,
}

impl Text {
    pub(crate) fn format(args: fmt::Arguments<'_>) -> Self {
        let mut text = Self {
            units: [0; 64],
            len: 0,
        };
        text.write_fmt(args)
            .expect("widget labels fit in 64 UTF-16 units");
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
    width: i32,
    height: i32,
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
            width,
            height,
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

    #[cfg(test)]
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_supersampled_text(
    dst: &mut [u32],
    dst_width: i32,
    dst_height: i32,
    bounds: RECT,
    units: &[u16],
    rgb: u32,
    format: DRAW_TEXT_FORMAT,
    font: &Font,
) -> io::Result<()> {
    let mut temp_mask = None;
    draw_supersampled_text_with_mask(
        dst,
        dst_width,
        dst_height,
        bounds,
        units,
        rgb,
        format,
        font,
        &mut temp_mask,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_supersampled_text_with_mask(
    dst: &mut [u32],
    dst_width: i32,
    dst_height: i32,
    bounds: RECT,
    units: &[u16],
    rgb: u32,
    format: DRAW_TEXT_FORMAT,
    font: &Font,
    mask_slot: &mut Option<Dib>,
) -> io::Result<()> {
    let left = bounds.left.max(0);
    let top = bounds.top.max(0);
    let right = bounds.right.min(dst_width);
    let bottom = bounds.bottom.min(dst_height);
    let box_w = right - left;
    let box_h = bottom - top;
    if box_w <= 0 || box_h <= 0 || units.is_empty() {
        return Ok(());
    }
    let mask_w = box_w * TEXT_SCALE;
    let mask_h = box_h * TEXT_SCALE;
    if mask_slot
        .as_ref()
        .is_none_or(|mask| mask.width < mask_w || mask.height < mask_h)
    {
        let alloc_w = mask_slot.as_ref().map_or(mask_w, |m| m.width.max(mask_w));
        let alloc_h = mask_slot.as_ref().map_or(mask_h, |m| m.height.max(mask_h));
        *mask_slot = Some(Dib::new(alloc_w, alloc_h)?);
    }
    let mask = mask_slot.as_mut().unwrap();
    let dc = mask.dc;
    let _selected = Selected::new(dc, font.0)?;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: mask_w,
        bottom: mask_h,
    };
    unsafe {
        ok(PatBlt(dc, 0, 0, mask_w, mask_h, BLACKNESS))?;
        SetTextColor(dc, 0xffffff);
        ok(DrawTextW(
            dc,
            units.as_ptr(),
            units.len() as i32,
            &mut rect,
            format | DT_SINGLELINE | DT_NOPREFIX,
        ))?;
        ok(GdiFlush())?;
    }

    let stride = mask.width as usize;
    let dst_stride = dst_width as usize;
    let samples = mask.pixels();
    for y in 0..box_h as usize {
        let sample = y * TEXT_SCALE as usize * stride;
        let start = (top as usize + y) * dst_stride + left as usize;
        let row = &mut dst[start..start + box_w as usize];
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

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel_rgb(layer: &Layer, x: i32, y: i32) -> (u32, u32, u32) {
        let color = layer.dib.pixels_ref()[(y * layer.width + x) as usize];
        ((color >> 16) & 0xff, (color >> 8) & 0xff, color & 0xff)
    }

    #[test]
    fn hide_hold_renders_exit_cross_and_clockwise_ring() {
        let mut layer = Layer::new(96, HEIGHT, true).unwrap();

        layer.reset();
        layer.paint_hide_hold(0.0);
        let (cr, cg, cb) = pixel_rgb(&layer, 376, 40);
        assert!(cr > 200 && cg > 200 && cb > 200);
        let (r0, _, b0) = pixel_rgb(&layer, 392, 40);
        assert!(r0 <= b0 + 20);

        layer.reset();
        layer.paint_hide_hold(0.5);
        let (r_east, _, b_east) = pixel_rgb(&layer, 392, 40);
        let (r_west, _, b_west) = pixel_rgb(&layer, 359, 40);
        assert!(r_east > b_east + 50);
        assert!(r_west <= b_west + 20);

        layer.reset();
        layer.paint_hide_hold(1.0);
        let (r_east, _, b_east) = pixel_rgb(&layer, 392, 40);
        let (r_west, _, b_west) = pixel_rgb(&layer, 359, 40);
        assert!(r_east > b_east + 50);
        assert!(r_west > b_west + 50);
    }

    #[test]
    fn supersampled_text_renders_antialiased_chinese_headline() {
        let (w, h) = (480, 96);
        let mut pixels = vec![0x181a1f; (w * h) as usize];
        let font = Font::for_layer(96, 44, FW_BOLD).unwrap();
        let units: Vec<u16> = "已经久坐 45 分钟".encode_utf16().collect();
        draw_supersampled_text(
            &mut pixels,
            w,
            h,
            RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            },
            &units,
            WHITE,
            DT_CENTER | DT_VCENTER,
            &font,
        )
        .unwrap();
        let bright = pixels.iter().filter(|&&c| (c & 0xff) > 200).count();
        let mid = pixels
            .iter()
            .filter(|&&c| {
                let b = c & 0xff;
                b > 40 && b < 200
            })
            .count();
        assert!(bright > 50, "expected bright glyph interior, got {bright}");
        assert!(mid > 20, "expected smooth AA border pixels, got {mid}");
    }

    #[test]
    fn control_at_hits_stats_icon_and_today_bar() {
        let reminder = Reminder::idle(45 * 60, Session::Focus);
        assert_eq!(control_at(224, 40, 96, reminder), Some(Control::Stats));
        assert_eq!(control_at(212, 310, 96, reminder), Some(Control::Stats));
        assert_eq!(control_at(262, 40, 96, reminder), Some(Control::Settings));
    }

    #[test]
    fn incremental_card_and_hide_updates_match_full_redraw_bit_for_bit() {
        let mut inc = Glass::new(144).unwrap();
        let mut full = Glass::new(144).unwrap();
        let reminder = Reminder::idle(45 * 60, Session::Focus);
        let today = TodaySummary {
            focus_count: 2,
            rest_count: 1,
            overclock_count: 0,
            focus_alerts: 2,
        };
        let local = windows_sys::Win32::Foundation::SYSTEMTIME {
            wYear: 2026,
            wMonth: 12,
            wDay: 14,
            wDayOfWeek: 1,
            wHour: 11,
            wMinute: 20,
            wSecond: 58,
            wMilliseconds: 0,
        };
        let face = Face {
            local,
            seconds: true,
        };

        let frames = [
            (
                [
                    CardFlip {
                        before: 11,
                        current: 11,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 20,
                        current: 20,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 58,
                        current: 58,
                        progress: 1.0,
                    },
                ],
                None,
            ),
            (
                [
                    CardFlip {
                        before: 11,
                        current: 11,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 20,
                        current: 20,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 58,
                        current: 59,
                        progress: 0.25,
                    },
                ],
                Some(0.35),
            ),
            (
                [
                    CardFlip {
                        before: 11,
                        current: 11,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 20,
                        current: 20,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 58,
                        current: 59,
                        progress: 0.75,
                    },
                ],
                Some(0.8),
            ),
            (
                [
                    CardFlip {
                        before: 11,
                        current: 11,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 20,
                        current: 20,
                        progress: 1.0,
                    },
                    CardFlip {
                        before: 59,
                        current: 59,
                        progress: 1.0,
                    },
                ],
                None,
            ),
        ];

        for (step, (flips, hide)) in frames.into_iter().enumerate() {
            let inc_res = inc
                .render_to_surface(
                    face,
                    flips,
                    reminder,
                    0,
                    true,
                    45 * 60,
                    5,
                    today,
                    None,
                    None,
                    hide,
                    false,
                )
                .unwrap();
            assert!(inc_res.is_some(), "step {step} expected surface update");

            full.reset_cache();
            full.render_to_surface(
                face,
                flips,
                reminder,
                0,
                true,
                45 * 60,
                5,
                today,
                None,
                None,
                hide,
                true,
            )
            .unwrap();

            assert_eq!(
                inc.layer.dib.pixels_ref(),
                full.layer.dib.pixels_ref(),
                "mismatch at step {step}"
            );
        }
    }

    #[test]
    fn rest_finished_renders_normal_and_supervise_modes() {
        let mut glass = Glass::new(96).unwrap();
        let mut rest = Reminder::new(60, Session::Rest, 0);
        assert!(rest.update(60_000));
        let face = Face {
            local: windows_sys::Win32::Foundation::SYSTEMTIME {
                wYear: 2026,
                wMonth: 12,
                wDay: 14,
                wDayOfWeek: 1,
                wHour: 11,
                wMinute: 20,
                wSecond: 0,
                wMilliseconds: 0,
            },
            seconds: true,
        };
        let flips = [
            CardFlip {
                before: 11,
                current: 11,
                progress: 1.0,
            },
            CardFlip {
                before: 20,
                current: 20,
                progress: 1.0,
            },
            CardFlip {
                before: 0,
                current: 0,
                progress: 1.0,
            },
        ];
        let today = TodaySummary {
            focus_count: 12,
            rest_count: 11,
            overclock_count: 10,
            focus_alerts: 12,
        };
        assert!(
            glass
                .render_to_surface(
                    face,
                    flips,
                    rest,
                    60_000,
                    true,
                    45 * 60,
                    5,
                    today,
                    None,
                    None,
                    None,
                    false,
                )
                .unwrap()
                .is_some()
        );
        assert!(
            glass
                .render_to_surface(
                    face,
                    flips,
                    rest,
                    150_000,
                    true,
                    45 * 60,
                    5,
                    today,
                    Some(90_000),
                    Some(3690),
                    None,
                    false,
                )
                .unwrap()
                .is_some()
        );
    }
}
