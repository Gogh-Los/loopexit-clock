use std::io;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SYSTEMTIME};
use windows_sys::Win32::Graphics::Gdi::*;

use crate::glass::{Dib, Font, Selected, ok, scale};
use crate::reminder::{Phase, Reminder, Session};

const WHITE: u32 = 0xf1f8ff;
const MUTED: u32 = 0xbdcede;
const MINT: u32 = 0xa2f1dd;
const WARM: u32 = 0xffd4ae;
const BACKGROUND: u32 = 0x111111;
const BLUE: u32 = 0x35bdf3;
const FULL_HINGE: u32 = 0x101010;
const HINGE: u32 = 0x101826;
const FLIP_MS: u16 = 180;

#[derive(Clone, Copy)]
pub struct Face {
    pub local: SYSTEMTIME,
    pub seconds: bool,
}

impl Face {
    fn changes(self) -> bool {
        self.seconds || self.local.wSecond == 0
    }

    pub fn next_frame(self, animated_delay: u16) -> u32 {
        let elapsed = self.local.wMilliseconds;
        if self.changes() && elapsed < FLIP_MS {
            u32::from((FLIP_MS - elapsed).min(animated_delay))
        } else {
            1000 - u32::from(elapsed)
        }
    }

    fn values(self) -> [(u32, u32); 3] {
        let now = u32::from(self.local.wHour) * 3600
            + u32::from(self.local.wMinute) * 60
            + u32::from(self.local.wSecond);
        let previous = (now + 86_399) % 86_400;
        [(3600, 24), (60, 60), (1, 60)]
            .map(|(divisor, modulus)| (previous / divisor % modulus, now / divisor % modulus))
    }

    pub fn draw(self, dc: HDC, row: RECT, font: &Digits, gap: i32, radius: i32) -> io::Result<()> {
        let elapsed = self.local.wMilliseconds;
        for (card, (before, current)) in cards(row, gap, self.seconds).zip(self.values()) {
            let middle = (card.top + card.bottom) / 2;
            rounded(dc, card, radius, 0x18263a)?;
            let upper = RECT {
                bottom: middle,
                ..card
            };
            let lower = RECT {
                top: middle,
                ..card
            };
            {
                let _clip = Clip::new(dc, upper)?;
                rounded(dc, card, radius, 0x203149)?;
            }

            if current == before || elapsed >= FLIP_MS {
                font.draw(dc, card, current, WHITE)?;
            } else if elapsed < FLIP_MS / 2 {
                half(dc, font, card, lower, before, 1.0)?;
                half(dc, font, card, upper, current, 1.0)?;
                let height = (upper.bottom - upper.top) as f32;
                let ratio = 1.0 - f32::from(elapsed) / f32::from(FLIP_MS / 2);
                let flap = RECT {
                    top: middle - (height * ratio) as i32,
                    ..upper
                };
                fill(dc, flap, 0x263953)?;
                half(dc, font, card, flap, before, ratio)?;
            } else {
                half(dc, font, card, upper, current, 1.0)?;
                half(dc, font, card, lower, before, 1.0)?;
                let height = (lower.bottom - lower.top) as f32;
                let ratio = f32::from(elapsed - FLIP_MS / 2) / f32::from(FLIP_MS / 2);
                let flap = RECT {
                    bottom: middle + (height * ratio) as i32,
                    ..lower
                };
                fill(dc, flap, 0x1b2b41)?;
                half(dc, font, card, flap, current, ratio)?;
            }
            fill(
                dc,
                RECT {
                    top: middle,
                    bottom: middle + (radius / 16).max(1),
                    ..card
                },
                HINGE,
            )?;
        }
        Ok(())
    }
}

pub(crate) struct Digits {
    font: Font,
    glyphs: [GLYPHMETRICS; 10],
    digit_width: i32,
    top: i32,
    bottom: i32,
}

impl Digits {
    pub(crate) fn new(dc: HDC, dpi: u32, size: i32) -> io::Result<Self> {
        let font = Font::new(dpi, size, FW_BOLD)?;
        let mut glyphs = [GLYPHMETRICS::default(); 10];
        let mut identity = MAT2::default();
        identity.eM11.value = 1;
        identity.eM22.value = 1;
        {
            let _selected = Selected::new(dc, font.0)?;
            for (number, metrics) in glyphs.iter_mut().enumerate() {
                let result = unsafe {
                    GetGlyphOutlineW(
                        dc,
                        u32::from(b'0') + number as u32,
                        GGO_METRICS,
                        metrics,
                        0,
                        null_mut(),
                        &identity,
                    )
                };
                if result == u32::MAX {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        let digit_width = glyphs
            .iter()
            .map(|metrics| i32::from(metrics.gmCellIncX).max(metrics.gmBlackBoxX as i32))
            .max()
            .unwrap_or(1);
        let top = -glyphs
            .iter()
            .map(|metrics| metrics.gmptGlyphOrigin.y)
            .max()
            .unwrap_or(0);
        let bottom = glyphs
            .iter()
            .map(|metrics| metrics.gmBlackBoxY as i32 - metrics.gmptGlyphOrigin.y)
            .max()
            .unwrap_or(0);
        Ok(Self {
            font,
            glyphs,
            digit_width,
            top,
            bottom,
        })
    }

    fn draw(&self, dc: HDC, card: RECT, value: u32, color: u32) -> io::Result<()> {
        let digits = [(value / 10) as usize, (value % 10) as usize];
        let cell_left = (card.left + card.right - self.digit_width * 2) / 2;
        let baseline = (card.top + card.bottom - self.top - self.bottom) / 2;
        let _saved = Clip::new(dc, card)?;
        unsafe {
            SelectObject(dc, self.font.0);
            SetTextAlign(dc, TA_LEFT | TA_BASELINE);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, colorref(color));
            for (index, digit) in digits.into_iter().enumerate() {
                let metrics = self.glyphs[digit];
                let x = centered_glyph_origin(
                    cell_left + index as i32 * self.digit_width,
                    self.digit_width,
                    metrics.gmptGlyphOrigin.x,
                    metrics.gmBlackBoxX as i32,
                );
                let text = u16::from(b'0') + digit as u16;
                ok(TextOutW(dc, x, baseline, &text, 1))?;
            }
            Ok(())
        }
    }
}

fn centered_glyph_origin(
    cell_left: i32,
    cell_width: i32,
    glyph_left: i32,
    glyph_width: i32,
) -> i32 {
    cell_left + (cell_width - glyph_width) / 2 - glyph_left
}

fn cards(row: RECT, gap: i32, seconds: bool) -> impl Iterator<Item = RECT> {
    let count = if seconds { 3 } else { 2 };
    let available = row.right - row.left - gap * (count - 1);
    let width = available / count;
    let left = row.left + (available - width * count) / 2;
    (0..count).map(move |index| {
        let left = left + index * (width + gap);
        RECT {
            left,
            right: left + width,
            ..row
        }
    })
}

fn half(dc: HDC, font: &Digits, card: RECT, clip: RECT, number: u32, ratio: f32) -> io::Result<()> {
    if clip.bottom <= clip.top || ratio <= 0.0 {
        return Ok(());
    }
    let _clip = Clip::new(dc, clip)?;
    if ratio < 1.0 {
        let middle = (card.top + card.bottom) as f32 * 0.5;
        unsafe {
            ok(SetGraphicsMode(dc, GM_ADVANCED))?;
            ok(SetWorldTransform(
                dc,
                &XFORM {
                    eM11: 1.0,
                    eM22: ratio,
                    eDy: middle * (1.0 - ratio),
                    ..Default::default()
                },
            ))?;
        }
    }
    font.draw(dc, card, number, WHITE)
}

pub struct Status {
    pub label: &'static str,
    pub tint: u32,
    pub seconds: u64,
}

impl Status {
    pub fn new(reminder: Reminder, now: u64) -> Self {
        let (label, tint) = match (reminder.session, reminder.phase) {
            (Session::Rest, Phase::Due) => ("休息已结束 · 等待开始专注", MINT),
            (Session::Rest, _) => ("起身休息中 · 剩余休息时间", MINT),
            (_, Phase::Paused { .. }) => ("久坐专注 · 已暂停", MUTED),
            (_, Phase::Due) => ("专注已结束 · 起来活动一下", WARM),
            _ => ("久坐专注中 · 距离休息", MINT),
        };
        Self {
            label,
            tint,
            seconds: reminder.remaining_ms(now).div_ceil(1000),
        }
    }
}

pub fn full_row(client: RECT, seconds: bool) -> RECT {
    let margin = client.right / 20;
    let count = if seconds { 3 } else { 2 };
    let width = ((client.right - 2 * margin) / count).min(client.bottom * 4 / 7);
    let row_width = width * count;
    let height = (width * 9 / 10).min(client.bottom * 3 / 5);
    let left = (client.right - row_width) / 2;
    let top = (client.bottom - height) * 2 / 5;
    RECT {
        left,
        top,
        right: left + row_width,
        bottom: top + height,
    }
}

pub fn status_area(client: RECT, dpi: u32) -> RECT {
    RECT {
        top: client.bottom - scale(48, dpi),
        ..client
    }
}

pub(crate) struct FullClock {
    width: i32,
    height: i32,
    dpi: u32,
    seconds: bool,
    digits: Digits,
    label: Font,
    cards: Vec<FullCard>,
    status: Option<(&'static str, u64)>,
}

impl FullClock {
    pub fn matches(&self, client: RECT, dpi: u32, seconds: bool) -> bool {
        self.width == client.right
            && self.height == client.bottom
            && self.dpi == dpi
            && self.seconds == seconds
    }

    pub fn new(client: RECT, dpi: u32, seconds: bool) -> io::Result<Self> {
        let mut cards: Vec<_> = cards(
            full_row(client, seconds),
            (client.right / 64).max(4),
            seconds,
        )
        .map(|rect| FullCard {
            rect,
            current: None,
            previous: None,
            invalidation: None,
        })
        .collect();
        let rect = cards[0].rect;
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let surface = Dib::new(width, height)?;
        let font_size = (height * 93 / 100).min(width * 73 / 100).max(1);
        let digits = Digits::new(surface.dc, 96, font_size)?;
        cards[0].current = Some(CardImage {
            surface,
            value: None,
        });
        Ok(Self {
            width: client.right,
            height: client.bottom,
            dpi,
            seconds,
            digits,
            label: Font::new(dpi, 14, FW_NORMAL)?,
            cards,
            status: None,
        })
    }

    pub fn invalidate(&mut self, hwnd: HWND, client: RECT, face: Face, status: Status) {
        for (card, (previous, current)) in self.cards.iter_mut().zip(face.values()) {
            let flap = if previous != current {
                face.local.wMilliseconds.min(FLIP_MS)
            } else {
                FLIP_MS
            };
            let frame = (current, flap);
            if card.invalidation != Some(frame) {
                unsafe { InvalidateRect(hwnd, &card.rect, 0) };
                card.invalidation = Some(frame);
            }
        }
        let signature = (status.label, status.seconds);
        if self.status != Some(signature) {
            unsafe { InvalidateRect(hwnd, &status_area(client, self.dpi), 0) };
            self.status = Some(signature);
        }
    }

    pub fn draw(
        &mut self,
        dc: HDC,
        client: RECT,
        dirty: RECT,
        face: Face,
        reminder: Reminder,
        now: u64,
    ) -> io::Result<()> {
        let whole = dirty.left == 0
            && dirty.top == 0
            && dirty.right == client.right
            && dirty.bottom == client.bottom;
        // During timer updates the paint region contains only whole cards and/or the footer.
        // On exposure, erase just the exposed background outside those cached surfaces.
        if whole
            || !self.cards.iter().any(|card| contains(card.rect, dirty))
                && dirty.top < status_area(client, self.dpi).top
        {
            fill(dc, dirty, BACKGROUND)?;
        }
        for (card, (previous, current)) in self.cards.iter_mut().zip(face.values()) {
            let rect = card.rect;
            if intersects(rect, dirty) && unsafe { RectVisible(dc, &rect) } != 0 {
                card.draw(
                    dc,
                    &self.digits,
                    previous,
                    current,
                    face.local.wMilliseconds,
                )?;
            }
        }
        let area = status_area(client, self.dpi);
        if intersects(area, dirty) && unsafe { RectVisible(dc, &area) } != 0 {
            self.draw_status(dc, client, reminder, now)?;
        }
        Ok(())
    }

    fn draw_status(&self, dc: HDC, client: RECT, reminder: Reminder, now: u64) -> io::Result<()> {
        let status = Status::new(reminder, now);
        let area = status_area(client, self.dpi);
        fill(dc, area, BACKGROUND)?;
        let track = scale(3, self.dpi);
        let rect = RECT {
            top: area.top,
            bottom: client.bottom - track,
            ..client
        };
        let label = format!(
            "{}   {:02}:{:02}",
            status.label,
            status.seconds / 60,
            status.seconds % 60
        );
        let text: Vec<u16> = label.encode_utf16().collect();
        let tint = match (reminder.session, reminder.phase) {
            (Session::Rest, _) => MINT,
            (_, Phase::Due) => WARM,
            (_, Phase::Paused { .. }) => 0x8e8e8e,
            _ => BLUE,
        };
        draw_text(dc, &self.label, rect, &text, 0xa7a7a7)?;
        let bar = RECT {
            top: client.bottom - track,
            ..client
        };
        fill(dc, bar, 0x202020)?;
        let (value, total) = reminder.progress(now);
        fill(
            dc,
            RECT {
                right: (client.right as u64 * value / total) as i32,
                ..bar
            },
            tint,
        )
    }
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn contains(outer: RECT, inner: RECT) -> bool {
    outer.left <= inner.left
        && outer.top <= inner.top
        && outer.right >= inner.right
        && outer.bottom >= inner.bottom
}

struct FullCard {
    rect: RECT,
    current: Option<CardImage>,
    previous: Option<CardImage>,
    invalidation: Option<(u32, u16)>,
}

struct CardImage {
    surface: Dib,
    value: Option<u32>,
}

impl CardImage {
    fn prepare(
        image: &mut Option<Self>,
        rect: RECT,
        digits: &Digits,
        number: u32,
    ) -> io::Result<HDC> {
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if image.is_none() {
            *image = Some(Self {
                surface: Dib::new(width, height)?,
                value: None,
            });
        }
        let image = image.as_mut().unwrap();
        let dc = image.surface.dc;
        if image.value != Some(number) {
            let local = RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            };
            let radius = (height / 6).max(2);
            let middle = height / 2;
            fill(dc, local, BACKGROUND)?;
            rounded(dc, local, radius, 0x191919)?;
            {
                let _clip = Clip::new(
                    dc,
                    RECT {
                        bottom: middle,
                        ..local
                    },
                )?;
                rounded(dc, local, radius, 0x1e1e1e)?;
            }
            digits.draw(dc, local, number, 0xeeeeee)?;
            fill(
                dc,
                RECT {
                    top: middle,
                    bottom: middle + (height / 190).max(1),
                    ..local
                },
                FULL_HINGE,
            )?;
            image.value = Some(number);
        }
        Ok(dc)
    }
}

impl FullCard {
    fn draw(
        &mut self,
        target: HDC,
        digits: &Digits,
        before: u32,
        value: u32,
        elapsed: u16,
    ) -> io::Result<()> {
        let rect = self.rect;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let mid = height / 2;
        let animating = before != value && elapsed < FLIP_MS;
        if animating
            && self
                .current
                .as_ref()
                .is_some_and(|image| image.value == Some(before))
        {
            std::mem::swap(&mut self.current, &mut self.previous);
        }
        let current = CardImage::prepare(&mut self.current, rect, digits, value)?;
        if !animating {
            return ok(unsafe {
                BitBlt(
                    target, rect.left, rect.top, width, height, current, 0, 0, SRCCOPY,
                )
            });
        }

        let previous = CardImage::prepare(&mut self.previous, rect, digits, before)?;
        unsafe {
            ok(BitBlt(
                target, rect.left, rect.top, width, mid, current, 0, 0, SRCCOPY,
            ))?;
            ok(BitBlt(
                target,
                rect.left,
                rect.top + mid,
                width,
                height - mid,
                previous,
                0,
                mid,
                SRCCOPY,
            ))?;
            let half = i32::from(FLIP_MS / 2);
            let (image, y, source_height, flap) = if i32::from(elapsed) < half {
                (previous, 0, mid, mid * (half - i32::from(elapsed)) / half)
            } else {
                (
                    current,
                    mid,
                    height - mid,
                    (height - mid) * (i32::from(elapsed) - half) / half,
                )
            };
            if flap > 0 {
                let top = rect.top + mid - if y == 0 { flap } else { 0 };
                SetStretchBltMode(target, COLORONCOLOR);
                ok(StretchBlt(
                    target,
                    rect.left,
                    top,
                    width,
                    flap,
                    image,
                    0,
                    y,
                    width,
                    source_height,
                    SRCCOPY,
                ))?;
            }
        }
        Ok(())
    }
}

fn draw_text(dc: HDC, font: &Font, mut rect: RECT, text: &[u16], tint: u32) -> io::Result<()> {
    let _clip = Clip::new(dc, rect)?;
    let flags: DRAW_TEXT_FORMAT = DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX;
    unsafe {
        SelectObject(dc, font.0);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, colorref(tint));
        ok(DrawTextW(
            dc,
            text.as_ptr(),
            text.len() as i32,
            &mut rect,
            flags,
        ))
    }
}

fn colorref(rgb: u32) -> u32 {
    (rgb & 0xff) << 16 | rgb & 0xff00 | (rgb >> 16)
}

fn fill(dc: HDC, rect: RECT, rgb: u32) -> io::Result<()> {
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return Ok(());
    }
    unsafe {
        SetDCBrushColor(dc, colorref(rgb));
        ok(FillRect(dc, &rect, GetStockObject(DC_BRUSH)))
    }
}

fn rounded(dc: HDC, rect: RECT, radius: i32, rgb: u32) -> io::Result<()> {
    let _saved = Clip::new(dc, rect)?;
    unsafe {
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(NULL_PEN));
        SetDCBrushColor(dc, colorref(rgb));
        ok(RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            radius,
            radius,
        ))
    }
}

struct Clip(HDC, i32);

impl Clip {
    fn new(dc: HDC, rect: RECT) -> io::Result<Self> {
        let state = unsafe { SaveDC(dc) };
        ok(state)?;
        let guard = Self(dc, state);
        unsafe {
            ok(IntersectClipRect(
                dc,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
            ))?
        };
        Ok(guard)
    }
}

impl Drop for Clip {
    fn drop(&mut self) {
        unsafe { RestoreDC(self.0, self.1) };
    }
}

pub fn is_blank(client: RECT, seconds: bool, point: POINT, dpi: u32) -> bool {
    let row = full_row(client, seconds);
    point.y < client.bottom - scale(48, dpi)
        && (point.x < row.left
            || point.x >= row.right
            || point.y < row.top
            || point.y >= row.bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_of_different_widths_share_a_fixed_cell_center() {
        let cell_left = 100;
        let cell_width = 24;
        let narrow_left = 0;
        let narrow_width = 8;
        let wide_left = 1;
        let wide_width = 16;

        let narrow_origin = centered_glyph_origin(cell_left, cell_width, narrow_left, narrow_width);
        let wide_origin = centered_glyph_origin(cell_left, cell_width, wide_left, wide_width);

        assert_eq!(
            narrow_origin + narrow_left + narrow_width / 2,
            cell_left + cell_width / 2
        );
        assert_eq!(
            wide_origin + wide_left + wide_width / 2,
            cell_left + cell_width / 2
        );
    }
}
