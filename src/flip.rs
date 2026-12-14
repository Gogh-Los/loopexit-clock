use std::io;
use std::mem::size_of;
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SYSTEMTIME};
use windows_sys::Win32::Graphics::Gdi::*;

use crate::glass::{Dib, Font, Selected, draw_supersampled_text_with_mask, ok, scale};
use crate::reminder::{Phase, Reminder, Session};

const WHITE: u32 = 0xf1f8ff;
const MUTED: u32 = 0xbdcede;
const MINT: u32 = 0xa2f1dd;
const WARM: u32 = 0xffd4ae;
const BACKGROUND: u32 = 0x111111;
const BLUE: u32 = 0x35bdf3;
const FULL_HINGE: u32 = 0x101010;
const HINGE: u32 = 0x101826;
const FLIP_DURATION: Duration = Duration::from_millis(360);

#[derive(Clone, Copy)]
pub struct Face {
    pub local: SYSTEMTIME,
    pub seconds: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardFlip {
    pub before: u32,
    pub current: u32,
    pub progress: f32,
}

impl CardFlip {
    pub fn is_animating(self) -> bool {
        self.before != self.current && self.progress < 1.0
    }
}

pub struct FlipTracker {
    values: Option<[u32; 3]>,
    flips: [(u32, u32, Option<Instant>); 3],
}

impl FlipTracker {
    pub fn new() -> Self {
        Self {
            values: None,
            flips: [(0, 0, None); 3],
        }
    }

    pub fn reset(&mut self) {
        self.values = None;
        self.flips = [(0, 0, None); 3];
    }

    pub fn sample(&mut self, local: SYSTEMTIME, seconds: bool, now: Instant) -> [CardFlip; 3] {
        let current = [
            u32::from(local.wHour),
            u32::from(local.wMinute),
            u32::from(local.wSecond),
        ];
        if let Some(prev) = self.values {
            self.values = Some(current);
            for (index, &value) in current.iter().enumerate() {
                if index == 2 && !seconds {
                    self.flips[2] = (value, value, None);
                } else if value != prev[index] {
                    self.flips[index] = (prev[index], value, Some(now));
                } else if let Some(started) = self.flips[index].2
                    && now.saturating_duration_since(started) >= FLIP_DURATION
                {
                    self.flips[index] = (value, value, None);
                }
            }
        } else {
            self.values = Some(current);
            for (index, &value) in current.iter().enumerate() {
                self.flips[index] = (value, value, None);
            }
        }

        let duration = FLIP_DURATION.as_secs_f32();
        std::array::from_fn(|index| {
            let (before, current, started) = self.flips[index];
            let progress = match started {
                Some(started) => (now.saturating_duration_since(started).as_secs_f32() / duration)
                    .clamp(0.0, 1.0),
                None => 1.0,
            };
            CardFlip {
                before,
                current,
                progress,
            }
        })
    }

    pub fn needs_vsync(&self, local: SYSTEMTIME, seconds: bool) -> bool {
        let count = if seconds { 3 } else { 2 };
        let current = [
            u32::from(local.wHour),
            u32::from(local.wMinute),
            u32::from(local.wSecond),
        ];
        let pending_change = self
            .values
            .is_some_and(|prev| prev[..count] != current[..count]);
        let animating = self.flips[..count]
            .iter()
            .any(|(_, _, started)| started.is_some());
        let about_to_flip = local.wMilliseconds >= 975 && (seconds || local.wSecond == 59);
        pending_change || animating || about_to_flip
    }

    pub fn next_delay(
        &self,
        local: SYSTEMTIME,
        seconds: bool,
        countdown_tick_ms: Option<u32>,
    ) -> u32 {
        let count = if seconds { 3 } else { 2 };
        if self.flips[..count]
            .iter()
            .any(|(_, _, started)| started.is_some())
        {
            return 32;
        }
        let clock_delay = if seconds || local.wSecond == 59 {
            (1000 - u32::from(local.wMilliseconds))
                .saturating_sub(20)
                .max(10)
        } else {
            let ms_until_minute_boundary =
                (60 - u32::from(local.wSecond)) * 1000 - u32::from(local.wMilliseconds);
            ms_until_minute_boundary.saturating_sub(20).max(10)
        };
        countdown_tick_ms.map_or(clock_delay, |tick| clock_delay.min(tick))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CardTheme {
    pub upper: u32,
    pub lower: u32,
    pub digit: u32,
    pub hinge: u32,
    pub hinge_height: i32,
    pub corner_radius: f32,
}

impl CardTheme {
    pub(crate) fn glass(dpi: u32) -> Self {
        let radius = scale(16, dpi);
        Self {
            upper: 0x203149,
            lower: 0x18263a,
            digit: WHITE,
            hinge: HINGE,
            hinge_height: (radius / 16).max(1),
            corner_radius: radius as f32 * 0.5,
        }
    }
}

struct RowAccum {
    r: Vec<u32>,
    g: Vec<u32>,
    b: Vec<u32>,
    a: Vec<u32>,
}

impl RowAccum {
    fn new(width: usize) -> Self {
        Self {
            r: vec![0; width],
            g: vec![0; width],
            b: vec![0; width],
            a: vec![0; width],
        }
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.r.fill(0);
        self.g.fill(0);
        self.b.fill(0);
        self.a.fill(0);
    }
}

struct DeckCard {
    rect: RECT,
    current: Option<CardImage>,
    previous: Option<CardImage>,
    invalidation: Option<(u32, u32, bool)>,
}

pub(crate) struct CardDeck {
    pub(crate) seconds: bool,
    width: i32,
    height: i32,
    theme: CardTheme,
    mask: Vec<u8>,
    cards: Vec<DeckCard>,
    acc: RowAccum,
}

impl CardDeck {
    pub(crate) fn new(row: RECT, gap: i32, seconds: bool, theme: CardTheme) -> Self {
        let cards: Vec<_> = cards(row, gap, seconds)
            .map(|rect| DeckCard {
                rect,
                current: None,
                previous: None,
                invalidation: None,
            })
            .collect();
        let rect = cards[0].rect;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        Self {
            seconds,
            width,
            height,
            theme,
            mask: rounded_mask(width, height, theme.corner_radius),
            cards,
            acc: RowAccum::new(width.max(0) as usize),
        }
    }

    pub(crate) fn card_count(&self) -> usize {
        self.cards.len()
    }

    pub(crate) fn card_rect(&self, index: usize) -> RECT {
        self.cards[index].rect
    }

    pub(crate) fn draw_card_at(
        &mut self,
        index: usize,
        dst: &mut [u32],
        dst_stride: usize,
        digits: &Digits,
        flip: CardFlip,
    ) -> io::Result<()> {
        let rect = self.cards[index].rect;
        self.draw_card(index, dst, dst_stride, rect.left, rect.top, digits, flip)
    }

    pub(crate) fn draw_into(
        &mut self,
        dst: &mut [u32],
        dst_stride: usize,
        digits: &Digits,
        flips: [CardFlip; 3],
    ) -> io::Result<()> {
        for (index, &flip) in flips.iter().enumerate().take(self.cards.len()) {
            self.draw_card_at(index, dst, dst_stride, digits, flip)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_card(
        &mut self,
        index: usize,
        dst: &mut [u32],
        dst_stride: usize,
        ox: i32,
        oy: i32,
        digits: &Digits,
        flip: CardFlip,
    ) -> io::Result<()> {
        let card = &mut self.cards[index];
        let animating = flip.is_animating();
        if animating
            && card
                .current
                .as_ref()
                .is_some_and(|image| image.value == Some(flip.before))
        {
            std::mem::swap(&mut card.current, &mut card.previous);
        }
        CardImage::prepare(
            &mut card.current,
            self.width,
            self.height,
            digits,
            flip.current,
            self.theme,
        );
        let current_pixels = &card.current.as_ref().unwrap().pixels;
        let before_pixels = if animating {
            CardImage::prepare(
                &mut card.previous,
                self.width,
                self.height,
                digits,
                flip.before,
                self.theme,
            );
            &card.previous.as_ref().unwrap().pixels
        } else {
            current_pixels
        };
        compose_card(
            dst,
            dst_stride,
            ox,
            oy,
            self.width,
            self.height,
            &self.mask,
            before_pixels,
            current_pixels,
            if animating { flip.progress } else { 1.0 },
            self.theme,
            &mut self.acc,
        );
        Ok(())
    }
}

struct GlyphBitmap {
    alpha: Vec<u8>,
    width: i32,
    height: i32,
    bmp_left: i32,
    bmp_top: i32,
    bounds_left: i32,
    bounds_width: i32,
    bounds_top: i32,
    bounds_bottom: i32,
    advance: i32,
}

pub(crate) struct Digits {
    glyphs: [GlyphBitmap; 10],
    digit_width: i32,
    top: i32,
    bottom: i32,
}

impl Digits {
    pub(crate) fn new(dc: HDC, dpi: u32, size: i32) -> io::Result<Self> {
        let font = Font::new(dpi, size, FW_BOLD)?;
        let mut identity = MAT2::default();
        identity.eM11.value = 1;
        identity.eM22.value = 1;
        let mut glyphs = Vec::with_capacity(10);
        {
            let _selected = Selected::new(dc, font.0)?;
            for number in 0..10u32 {
                glyphs.push(extract_glyph(dc, u32::from(b'0') + number, &identity)?);
            }
        }
        let glyphs: [GlyphBitmap; 10] = glyphs
            .try_into()
            .unwrap_or_else(|_| unreachable!("10 digits extracted"));
        let digit_width = glyphs
            .iter()
            .map(|glyph| glyph.advance.max(glyph.bounds_width))
            .max()
            .unwrap_or(1);
        let top = glyphs
            .iter()
            .map(|glyph| glyph.bounds_top)
            .min()
            .unwrap_or(0);
        let bottom = glyphs
            .iter()
            .map(|glyph| glyph.bounds_bottom)
            .max()
            .unwrap_or(0);
        Ok(Self {
            glyphs,
            digit_width,
            top,
            bottom,
        })
    }

    pub(crate) fn draw_into(
        &self,
        dst: &mut [u32],
        width: i32,
        height: i32,
        value: u32,
        color: u32,
    ) {
        let digits = [(value / 10) as usize, (value % 10) as usize];
        let cell_left = (width - self.digit_width * 2) / 2;
        let baseline = (height - self.top - self.bottom) / 2;
        let dst_stride = width as usize;
        for (index, digit) in digits.into_iter().enumerate() {
            let glyph = &self.glyphs[digit];
            let origin_x = centered_glyph_origin(
                cell_left + index as i32 * self.digit_width,
                self.digit_width,
                glyph.bounds_left,
                glyph.bounds_width,
            );
            let dst_x0 = origin_x + glyph.bmp_left;
            let dst_y0 = baseline + glyph.bmp_top;
            let gx_start = (-dst_x0).max(0);
            let gy_start = (-dst_y0).max(0);
            let gx_end = (width - dst_x0).min(glyph.width);
            let gy_end = (height - dst_y0).min(glyph.height);
            if gx_start >= gx_end || gy_start >= gy_end {
                continue;
            }
            let gw = glyph.width as usize;
            for gy in gy_start..gy_end {
                let dy = (dst_y0 + gy) as usize;
                let src_row = gy as usize * gw;
                let dst_row = dy * dst_stride;
                for gx in gx_start..gx_end {
                    let alpha = u32::from(glyph.alpha[src_row + gx as usize]);
                    if alpha != 0 {
                        let dx = (dst_x0 + gx) as usize;
                        dst[dst_row + dx] = blend_pixel(dst[dst_row + dx], color, alpha);
                    }
                }
            }
        }
    }
}

fn fixed_to_f32(fixed: FIXED) -> f32 {
    f32::from(fixed.value) + f32::from(fixed.fract) / 65536.0
}

fn pointfx_to_f32(point: POINTFX) -> (f32, f32) {
    (fixed_to_f32(point.x), -fixed_to_f32(point.y))
}

fn flatten_quad(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), out: &mut Vec<(f32, f32)>) {
    let d = (p0.0 - 2.0 * p1.0 + p2.0).hypot(p0.1 - 2.0 * p1.1 + p2.1);
    let steps = ((d / 0.4).sqrt().ceil() as usize).clamp(1, 64);
    for k in 1..=steps {
        let t = k as f32 / steps as f32;
        let mt = 1.0 - t;
        out.push((
            mt * mt * p0.0 + 2.0 * mt * t * p1.0 + t * t * p2.0,
            mt * mt * p0.1 + 2.0 * mt * t * p1.1 + t * t * p2.1,
        ));
    }
}

fn flatten_cubic(
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    p3: (f32, f32),
    out: &mut Vec<(f32, f32)>,
) {
    let d1 = (p0.0 - 2.0 * p1.0 + p2.0).hypot(p0.1 - 2.0 * p1.1 + p2.1);
    let d2 = (p1.0 - 2.0 * p2.0 + p3.0).hypot(p1.1 - 2.0 * p2.1 + p3.1);
    let steps = ((15.0 * d1.max(d2)).sqrt().ceil() as usize).clamp(1, 64);
    for k in 1..=steps {
        let t = k as f32 / steps as f32;
        let mt = 1.0 - t;
        let mt2 = mt * mt;
        let t2 = t * t;
        out.push((
            mt2 * mt * p0.0 + 3.0 * mt2 * t * p1.0 + 3.0 * mt * t2 * p2.0 + t2 * t * p3.0,
            mt2 * mt * p0.1 + 3.0 * mt2 * t * p1.1 + 3.0 * mt * t2 * p2.1 + t2 * t * p3.1,
        ));
    }
}

fn extract_glyph(dc: HDC, ch: u32, identity: &MAT2) -> io::Result<GlyphBitmap> {
    let mut metrics = GLYPHMETRICS::default();
    let size = unsafe {
        GetGlyphOutlineW(
            dc,
            ch,
            GGO_NATIVE | GGO_UNHINTED,
            &mut metrics,
            0,
            null_mut(),
            identity,
        )
    };
    if size == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u8; size as usize];
    if size > 0 {
        let res = unsafe {
            GetGlyphOutlineW(
                dc,
                ch,
                GGO_NATIVE | GGO_UNHINTED,
                &mut metrics,
                size,
                buf.as_mut_ptr().cast(),
                identity,
            )
        };
        if res == u32::MAX {
            return Err(io::Error::last_os_error());
        }
    }

    let mut contours = Vec::new();
    let mut offset = 0usize;
    while offset + size_of::<TTPOLYGONHEADER>() <= buf.len() {
        let header =
            unsafe { std::ptr::read_unaligned(buf.as_ptr().add(offset).cast::<TTPOLYGONHEADER>()) };
        let cb = header.cb as usize;
        if cb < size_of::<TTPOLYGONHEADER>() {
            break;
        }
        let contour_end = (offset + cb).min(buf.len());
        let start = pointfx_to_f32(header.pfxStart);
        let mut contour = vec![start];
        let mut cur = start;
        let mut pos = offset + size_of::<TTPOLYGONHEADER>();
        while pos + 4 <= contour_end {
            let w_type = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(pos).cast::<u16>()) };
            let cpfx = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(pos + 2).cast::<u16>()) };
            let pts_start = pos + 4;
            let next_pos = pts_start + usize::from(cpfx) * size_of::<POINTFX>();
            if next_pos > contour_end {
                break;
            }
            let pt = |idx: usize| -> (f32, f32) {
                pointfx_to_f32(unsafe {
                    std::ptr::read_unaligned(
                        buf.as_ptr()
                            .add(pts_start + idx * size_of::<POINTFX>())
                            .cast::<POINTFX>(),
                    )
                })
            };
            let count = usize::from(cpfx);
            match u32::from(w_type) {
                TT_PRIM_LINE => {
                    for idx in 0..count {
                        cur = pt(idx);
                        contour.push(cur);
                    }
                }
                TT_PRIM_QSPLINE if count >= 2 => {
                    for idx in 0..count - 1 {
                        let ctrl = pt(idx);
                        let next = pt(idx + 1);
                        let end = if idx + 1 == count - 1 {
                            next
                        } else {
                            ((ctrl.0 + next.0) * 0.5, (ctrl.1 + next.1) * 0.5)
                        };
                        flatten_quad(cur, ctrl, end, &mut contour);
                        cur = end;
                    }
                }
                TT_PRIM_CSPLINE => {
                    let mut idx = 0;
                    while idx + 2 < count {
                        let end = pt(idx + 2);
                        flatten_cubic(cur, pt(idx), pt(idx + 1), end, &mut contour);
                        cur = end;
                        idx += 3;
                    }
                }
                _ => {}
            }
            pos = next_pos;
        }
        if (cur.0 - start.0).abs() > 1e-4 || (cur.1 - start.1).abs() > 1e-4 {
            contour.push(start);
        }
        if contour.len() >= 3 {
            contours.push(contour);
        }
        offset = contour_end;
    }

    if contours.is_empty() {
        return Ok(GlyphBitmap {
            alpha: vec![0],
            width: 1,
            height: 1,
            bmp_left: 0,
            bmp_top: 0,
            bounds_left: 0,
            bounds_width: 1,
            bounds_top: 0,
            bounds_bottom: 0,
            advance: i32::from(metrics.gmCellIncX),
        });
    }

    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for &(x, y) in contours.iter().flatten() {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let bounds_left = min_x.floor() as i32;
    let bounds_width = (max_x.ceil() as i32 - bounds_left).max(1);
    let bounds_top = min_y.floor() as i32;
    let bounds_bottom = max_y.ceil() as i32;
    let bmp_left = bounds_left - 1;
    let bmp_top = bounds_top - 1;
    let bmp_width = bounds_width + 2;
    let bmp_height = (bounds_bottom - bounds_top).max(1) + 2;

    for point in contours.iter_mut().flatten() {
        point.0 -= bmp_left as f32;
        point.1 -= bmp_top as f32;
    }
    let alpha = rasterize_contours(&contours, bmp_width, bmp_height);
    Ok(GlyphBitmap {
        alpha,
        width: bmp_width,
        height: bmp_height,
        bmp_left,
        bmp_top,
        bounds_left,
        bounds_width,
        bounds_top,
        bounds_bottom,
        advance: i32::from(metrics.gmCellIncX),
    })
}

fn rasterize_contours(contours: &[Vec<(f32, f32)>], width: i32, height: i32) -> Vec<u8> {
    if width <= 0 || height <= 0 {
        return Vec::new();
    }
    let stride = (width + 1) as usize;
    let mut acc = vec![0.0f32; stride * height as usize];
    let width_f = width as f32;
    let height_f = height as f32;

    for contour in contours {
        for edge in contour.windows(2) {
            let (x0, y0) = edge[0];
            let (x1, y1) = edge[1];
            if y0 == y1 {
                continue;
            }
            let (px0, py0, px1, py1, dir) = if y1 > y0 {
                (x0, y0, x1, y1, 1.0f32)
            } else {
                (x1, y1, x0, y0, -1.0f32)
            };
            if py1 <= 0.0 || py0 >= height_f {
                continue;
            }
            let dx_dy = (px1 - px0) / (py1 - py0);
            let y_start = (py0.floor() as i32).max(0);
            let y_end = (py1.ceil() as i32 - 1).min(height - 1);
            for y in y_start..=y_end {
                let sy0 = py0.max(y as f32);
                let sy1 = py1.min((y + 1) as f32);
                let dy = sy1 - sy0;
                if dy <= 0.0 {
                    continue;
                }
                let sx0 = px0 + (sy0 - py0) * dx_dy;
                let sx1 = px0 + (sy1 - py0) * dx_dy;
                let (xa, xb) = if sx0 <= sx1 { (sx0, sx1) } else { (sx1, sx0) };
                let row = y as usize * stride;
                if xb <= 0.0 {
                    acc[row] += dir * dy;
                    continue;
                }
                if xa >= width_f {
                    continue;
                }
                let span = xb - xa;
                if xa < 0.0 {
                    let sub_dy = if span > 0.0 { dy * (-xa) / span } else { dy };
                    acc[row] += dir * sub_dy;
                }
                let ix_start = (xa.floor() as i32).max(0);
                let ix_end = (xb.ceil() as i32 - 1).min(width - 1);
                for ix in ix_start..=ix_end {
                    let cx0 = xa.max(ix as f32);
                    let cx1 = xb.min((ix + 1) as f32);
                    let sub_dy = if span > 0.0 {
                        dy * (cx1 - cx0) / span
                    } else {
                        dy
                    };
                    let x_mid = 0.5 * (cx0 + cx1) - ix as f32;
                    let col = ix as usize;
                    acc[row + col] += dir * sub_dy * (1.0 - x_mid);
                    acc[row + col + 1] += dir * sub_dy * x_mid;
                }
            }
        }
    }

    let w = width as usize;
    let mut bitmap = vec![0u8; w * height as usize];
    for y in 0..height as usize {
        let row = y * stride;
        let out_row = y * w;
        let mut winding = 0.0f32;
        for x in 0..w {
            winding += acc[row + x];
            bitmap[out_row + x] = (winding.abs().min(1.0) * 255.0).round() as u8;
        }
    }
    bitmap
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

fn rounded_mask(width: i32, height: i32, radius: f32) -> Vec<u8> {
    let mut mask = Vec::with_capacity((width * height).max(0) as usize);
    let half_w = width as f32 * 0.5;
    let half_h = height as f32 * 0.5;
    let radius = radius.min(half_w).min(half_h);
    for y in 0..height {
        let dy = (y as f32 + 0.5 - half_h).abs() - half_h + radius;
        for x in 0..width {
            let dx = (x as f32 + 0.5 - half_w).abs() - half_w + radius;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            mask.push((cov * 255.0).round() as u8);
        }
    }
    mask
}

#[inline]
fn blend_pixel(bg: u32, fg: u32, alpha: u32) -> u32 {
    if alpha == 0 {
        return bg;
    }
    if alpha >= 255 {
        return fg & 0x00ff_ffff;
    }
    let w = alpha + (alpha >> 7);
    let rb = (((bg & 0x00ff_00ff) * (256 - w) + (fg & 0x00ff_00ff) * w) >> 8) & 0x00ff_00ff;
    let g = (((bg & 0x0000_ff00) * (256 - w) + (fg & 0x0000_ff00) * w) >> 8) & 0x0000_ff00;
    rb | g
}

#[inline]
fn shade_pixel(rgb: u32, shade: u32) -> u32 {
    if shade >= 256 {
        return rgb & 0x00ff_ffff;
    }
    let rb = (((rgb & 0x00ff_00ff) * shade) >> 8) & 0x00ff_00ff;
    let g = (((rgb & 0x0000_ff00) * shade) >> 8) & 0x0000_ff00;
    rb | g
}

#[allow(clippy::too_many_arguments)]
fn compose_card(
    dst: &mut [u32],
    dst_stride: usize,
    ox: i32,
    oy: i32,
    width: i32,
    height: i32,
    mask: &[u8],
    before: &[u32],
    current: &[u32],
    progress: f32,
    theme: CardTheme,
    acc: &mut RowAccum,
) {
    if width <= 0 || height <= 0 {
        return;
    }
    let w = width as usize;
    let mid = height / 2;
    let settled = progress >= 1.0;
    let corner_rows = (theme.corner_radius.ceil() as i32 + 1).min(height / 2);
    let corner_cols = (theme.corner_radius.ceil() as usize + 1).min(w / 2);

    for y in 0..height {
        let src_row = y as usize * w;
        let dst_row = (oy + y) as usize * dst_stride + ox as usize;
        let src = if settled || y < mid { current } else { before };
        if y >= corner_rows && y < height - corner_rows {
            dst[dst_row..dst_row + w].copy_from_slice(&src[src_row..src_row + w]);
        } else {
            for x in 0..corner_cols {
                let alpha = u32::from(mask[src_row + x]);
                dst[dst_row + x] = blend_pixel(dst[dst_row + x], src[src_row + x], alpha);
            }
            if w > corner_cols * 2 {
                dst[dst_row + corner_cols..dst_row + w - corner_cols]
                    .copy_from_slice(&src[src_row + corner_cols..src_row + w - corner_cols]);
            }
            for x in (w - corner_cols)..w {
                let alpha = u32::from(mask[src_row + x]);
                dst[dst_row + x] = blend_pixel(dst[dst_row + x], src[src_row + x], alpha);
            }
        }
    }

    if !settled {
        if progress < 0.5 {
            let u = progress * 2.0;
            let ratio = (u * std::f32::consts::FRAC_PI_2).cos().clamp(0.0, 1.0);
            let flap_h = mid as f32 * ratio;
            if flap_h > 0.05 {
                let shade = (256.0 * (0.72 + 0.28 * ratio)).round().clamp(0.0, 256.0) as u32;
                resample_flap_band(
                    dst,
                    dst_stride,
                    ox,
                    oy,
                    width,
                    height,
                    corner_rows,
                    before,
                    mask,
                    0,
                    mid,
                    mid as f32 - flap_h,
                    mid as f32,
                    shade,
                    acc,
                );
            }
        } else {
            let v = (progress - 0.5) * 2.0;
            let ratio = (v * std::f32::consts::FRAC_PI_2).sin().clamp(0.0, 1.0);
            let flap_h = (height - mid) as f32 * ratio;
            if flap_h > 0.05 {
                let shade = (256.0 * (0.72 + 0.28 * ratio)).round().clamp(0.0, 256.0) as u32;
                resample_flap_band(
                    dst,
                    dst_stride,
                    ox,
                    oy,
                    width,
                    height,
                    corner_rows,
                    current,
                    mask,
                    mid,
                    height,
                    mid as f32,
                    mid as f32 + flap_h,
                    shade,
                    acc,
                );
            }
        }
    }

    let hinge_end = (mid + theme.hinge_height).min(height);
    for y in mid..hinge_end {
        let src_row = y as usize * w;
        let dst_row = (oy + y) as usize * dst_stride + ox as usize;
        if y >= corner_rows && y < height - corner_rows {
            dst[dst_row..dst_row + w].fill(theme.hinge);
        } else {
            for x in 0..w {
                let alpha = u32::from(mask[src_row + x]);
                dst[dst_row + x] = blend_pixel(dst[dst_row + x], theme.hinge, alpha);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resample_flap_band(
    dst: &mut [u32],
    dst_stride: usize,
    ox: i32,
    oy: i32,
    width: i32,
    height: i32,
    corner_rows: i32,
    src: &[u32],
    mask: &[u8],
    src_y_start: i32,
    src_y_end: i32,
    dst_top_f: f32,
    dst_bottom_f: f32,
    shade: u32,
    acc: &mut RowAccum,
) {
    let dst_height_f = dst_bottom_f - dst_top_f;
    if dst_height_f <= 0.0 || src_y_end <= src_y_start {
        return;
    }
    let w = width as usize;
    let src_span_h = (src_y_end - src_y_start) as f32;
    let dy_start = (dst_top_f.floor() as i32).clamp(0, height - 1);
    let dy_end = ((dst_bottom_f - 1e-6).floor() as i32).clamp(0, height - 1);

    for dy in dy_start..=dy_end {
        let y_lo = (dy as f32).max(dst_top_f);
        let y_hi = ((dy + 1) as f32).min(dst_bottom_f);
        let edge_cov = (y_hi - y_lo).clamp(0.0, 1.0);
        if edge_cov <= 0.0 {
            continue;
        }
        let s0 = (src_y_start as f32 + (y_lo - dst_top_f) / dst_height_f * src_span_h)
            .clamp(src_y_start as f32, src_y_end as f32);
        let s1 = (src_y_start as f32 + (y_hi - dst_top_f) / dst_height_f * src_span_h)
            .clamp(src_y_start as f32, src_y_end as f32);
        let total_span = (s1 - s0).max(1e-5);
        let r_start = (s0.floor() as i32).clamp(src_y_start, src_y_end - 1);
        let r_end = ((s1 - 1e-6).floor() as i32).clamp(r_start, src_y_end - 1);

        let edge_q = (edge_cov * 256.0).round() as u32;
        let full_edge = edge_q >= 256;
        let opaque_src = r_start >= corner_rows && r_end < height - corner_rows;
        let dst_row = (oy + dy) as usize * dst_stride + ox as usize;
        let dst_slice = &mut dst[dst_row..dst_row + w];

        if r_start == r_end {
            let src_row = r_start as usize * w;
            let src_slice = &src[src_row..src_row + w];
            if opaque_src && full_edge {
                if shade >= 256 {
                    dst_slice.copy_from_slice(src_slice);
                } else {
                    for (d, &s) in dst_slice.iter_mut().zip(src_slice) {
                        *d = shade_pixel(s, shade);
                    }
                }
            } else if opaque_src {
                let alpha = (255 * edge_q + 128) >> 8;
                for (d, &s) in dst_slice.iter_mut().zip(src_slice) {
                    let fg = shade_pixel(s, shade);
                    *d = blend_pixel(*d, fg, alpha);
                }
            } else {
                let mask_slice = &mask[src_row..src_row + w];
                for ((d, &s), &m) in dst_slice.iter_mut().zip(src_slice).zip(mask_slice) {
                    let fg = shade_pixel(s, shade);
                    let alpha = (u32::from(m) * edge_q + 128) >> 8;
                    *d = blend_pixel(*d, fg, alpha);
                }
            }
            continue;
        }

        if r_end == r_start + 1 {
            let split = (r_start + 1) as f32;
            let o0 = (split - s0).max(0.0);
            let o1 = (s1 - split).max(0.0);
            let sum_o = (o0 + o1).max(1e-6);
            let w1 = ((o1 / sum_o) * 256.0).round().clamp(0.0, 256.0) as u32;
            let w0 = 256 - w1;
            let row0 = r_start as usize * w;
            let row1 = (r_start + 1) as usize * w;
            let src0 = &src[row0..row0 + w];
            let src1 = &src[row1..row1 + w];
            if opaque_src && full_edge {
                for ((d, &p0), &p1) in dst_slice.iter_mut().zip(src0).zip(src1) {
                    let rb =
                        (((p0 & 0x00ff_00ff) * w0 + (p1 & 0x00ff_00ff) * w1) >> 8) & 0x00ff_00ff;
                    let g =
                        (((p0 & 0x0000_ff00) * w0 + (p1 & 0x0000_ff00) * w1) >> 8) & 0x0000_ff00;
                    *d = shade_pixel(rb | g, shade);
                }
            } else if opaque_src {
                let alpha = (255 * edge_q + 128) >> 8;
                for ((d, &p0), &p1) in dst_slice.iter_mut().zip(src0).zip(src1) {
                    let rb =
                        (((p0 & 0x00ff_00ff) * w0 + (p1 & 0x00ff_00ff) * w1) >> 8) & 0x00ff_00ff;
                    let g =
                        (((p0 & 0x0000_ff00) * w0 + (p1 & 0x0000_ff00) * w1) >> 8) & 0x0000_ff00;
                    let fg = shade_pixel(rb | g, shade);
                    *d = blend_pixel(*d, fg, alpha);
                }
            } else {
                let mask0 = &mask[row0..row0 + w];
                let mask1 = &mask[row1..row1 + w];
                for ((((d, &p0), &p1), &m0), &m1) in dst_slice
                    .iter_mut()
                    .zip(src0)
                    .zip(src1)
                    .zip(mask0)
                    .zip(mask1)
                {
                    let rb =
                        (((p0 & 0x00ff_00ff) * w0 + (p1 & 0x00ff_00ff) * w1) >> 8) & 0x00ff_00ff;
                    let g =
                        (((p0 & 0x0000_ff00) * w0 + (p1 & 0x0000_ff00) * w1) >> 8) & 0x0000_ff00;
                    let a = (u32::from(m0) * w0 + u32::from(m1) * w1) >> 8;
                    let fg = shade_pixel(rb | g, shade);
                    let alpha = (a * edge_q + 128) >> 8;
                    *d = blend_pixel(*d, fg, alpha);
                }
            }
            continue;
        }

        let ar = &mut acc.r[..w];
        let ag = &mut acc.g[..w];
        let ab = &mut acc.b[..w];
        let aa = &mut acc.a[..w];
        ar.fill(0);
        ag.fill(0);
        ab.fill(0);
        if !opaque_src {
            aa.fill(0);
        }
        let mut sum_w = 0u32;
        for sr in r_start..=r_end {
            let overlap = (s1.min((sr + 1) as f32) - s0.max(sr as f32)).max(0.0);
            let weight = (overlap / total_span * 65536.0).round().max(1.0) as u32;
            sum_w += weight;
            let row = sr as usize * w;
            let src_slice = &src[row..row + w];
            if opaque_src {
                for (((r, g), b), &px) in ar
                    .iter_mut()
                    .zip(ag.iter_mut())
                    .zip(ab.iter_mut())
                    .zip(src_slice)
                {
                    *r += ((px >> 16) & 0xff) * weight;
                    *g += ((px >> 8) & 0xff) * weight;
                    *b += (px & 0xff) * weight;
                }
            } else {
                let mask_slice = &mask[row..row + w];
                for ((((r, g), b), a), (&px, &m)) in ar
                    .iter_mut()
                    .zip(ag.iter_mut())
                    .zip(ab.iter_mut())
                    .zip(aa.iter_mut())
                    .zip(src_slice.iter().zip(mask_slice))
                {
                    *r += ((px >> 16) & 0xff) * weight;
                    *g += ((px >> 8) & 0xff) * weight;
                    *b += (px & 0xff) * weight;
                    *a += u32::from(m) * weight;
                }
            }
        }

        let inv = ((1u64 << 32) + u64::from(sum_w) - 1) / u64::from(sum_w);
        if opaque_src && full_edge {
            for (((d, &rv), &gv), &bv) in dst_slice
                .iter_mut()
                .zip(ar.iter())
                .zip(ag.iter())
                .zip(ab.iter())
            {
                let r = ((u64::from(rv) * inv) >> 32).min(255) as u32;
                let g = ((u64::from(gv) * inv) >> 32).min(255) as u32;
                let b = ((u64::from(bv) * inv) >> 32).min(255) as u32;
                *d = shade_pixel((r << 16) | (g << 8) | b, shade);
            }
        } else if opaque_src {
            let alpha = (255 * edge_q + 128) >> 8;
            for (((d, &rv), &gv), &bv) in dst_slice
                .iter_mut()
                .zip(ar.iter())
                .zip(ag.iter())
                .zip(ab.iter())
            {
                let r = ((u64::from(rv) * inv) >> 32).min(255) as u32;
                let g = ((u64::from(gv) * inv) >> 32).min(255) as u32;
                let b = ((u64::from(bv) * inv) >> 32).min(255) as u32;
                let fg = shade_pixel((r << 16) | (g << 8) | b, shade);
                *d = blend_pixel(*d, fg, alpha);
            }
        } else {
            for ((((d, &rv), &gv), &bv), &av) in dst_slice
                .iter_mut()
                .zip(ar.iter())
                .zip(ag.iter())
                .zip(ab.iter())
                .zip(aa.iter())
            {
                let r = ((u64::from(rv) * inv) >> 32).min(255) as u32;
                let g = ((u64::from(gv) * inv) >> 32).min(255) as u32;
                let b = ((u64::from(bv) * inv) >> 32).min(255) as u32;
                let a = ((u64::from(av) * inv) >> 32).min(255) as u32;
                let fg = shade_pixel((r << 16) | (g << 8) | b, shade);
                let alpha = (a * edge_q + 128) >> 8;
                *d = blend_pixel(*d, fg, alpha);
            }
        }
    }
}

pub struct Status {
    pub label: &'static str,
    pub tint: u32,
    pub seconds: u64,
}

impl Status {
    pub fn new(reminder: Reminder, now: u64, focus_seconds: u32, slacking_ms: Option<u64>) -> Self {
        if reminder.rest_finished() {
            return if let Some(elapsed_ms) = slacking_ms {
                Self {
                    label: "摸鱼中....",
                    tint: WARM,
                    seconds: elapsed_ms / 1000,
                }
            } else {
                Self {
                    label: "休息已结束 · 等待开始专注",
                    tint: MINT,
                    seconds: u64::from(focus_seconds),
                }
            };
        }
        let (label, tint) = match (reminder.session, reminder.phase) {
            (Session::Rest, _) => ("起身休息中 · 剩余休息时间", MINT),
            (_, Phase::Idle) => ("久坐专注 · 等待开始", MINT),
            (_, Phase::Paused { .. }) if reminder.overclock => ("专注：正在超频！ · 已暂停", MUTED),
            (_, Phase::Paused { .. }) => ("久坐专注 · 已暂停", MUTED),
            (_, Phase::Due) => ("专注已结束 · 起来活动一下", WARM),
            (_, Phase::Running { .. }) if reminder.overclock => ("专注：正在超频！", MINT),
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
    digits: Digits,
    label: Font,
    deck: CardDeck,
    card_buffer: Dib,
    status_buffer: Dib,
    status_text_mask: Option<Dib>,
    status: Option<(&'static str, u32, u64, i32)>,
}

impl FullClock {
    pub fn matches(&self, client: RECT, dpi: u32, seconds: bool) -> bool {
        self.width == client.right
            && self.height == client.bottom
            && self.dpi == dpi
            && self.deck.seconds == seconds
    }

    pub fn new(client: RECT, dpi: u32, seconds: bool) -> io::Result<Self> {
        let row = full_row(client, seconds);
        let gap = (client.right / 64).max(4);
        let card_height = row.bottom - row.top;
        let theme = CardTheme {
            upper: 0x1e1e1e,
            lower: 0x191919,
            digit: 0xeeeeee,
            hinge: FULL_HINGE,
            hinge_height: (card_height / 190).max(1),
            corner_radius: (card_height / 12).max(2) as f32,
        };
        let deck = CardDeck::new(row, gap, seconds, theme);
        let card_buffer = Dib::new(deck.width, deck.height)?;
        let font_size = (deck.height * 93 / 100).min(deck.width * 73 / 100).max(1);
        let digits = Digits::new(card_buffer.dc, 96, font_size)?;
        let area = status_area(client, dpi);
        let status_buffer = Dib::new(client.right, (area.bottom - area.top).max(1))?;
        Ok(Self {
            width: client.right,
            height: client.bottom,
            dpi,
            digits,
            label: Font::for_layer(dpi, 14, FW_NORMAL)?,
            deck,
            card_buffer,
            status_buffer,
            status_text_mask: None,
            status: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn invalidate(
        &mut self,
        hwnd: HWND,
        client: RECT,
        flips: [CardFlip; 3],
        reminder: Reminder,
        now: u64,
        focus_seconds: u32,
        slacking_ms: Option<u64>,
    ) -> bool {
        let mut dirty = false;
        for (card, flip) in self.deck.cards.iter_mut().zip(flips) {
            let animating = flip.is_animating();
            let state = (flip.before, flip.current, animating);
            if animating || card.invalidation != Some(state) {
                unsafe { InvalidateRect(hwnd, &card.rect, 0) };
                card.invalidation = Some(state);
                dirty = true;
            }
        }
        let status = Status::new(reminder, now, focus_seconds, slacking_ms);
        let (value, total) = reminder.progress(now);
        let progress_px = (client.right as u64 * value / total) as i32;
        let signature = (status.label, status.tint, status.seconds, progress_px);
        if self.status != Some(signature) {
            unsafe { InvalidateRect(hwnd, &status_area(client, self.dpi), 0) };
            self.status = Some(signature);
            dirty = true;
        }
        dirty
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        dc: HDC,
        client: RECT,
        dirty: RECT,
        flips: [CardFlip; 3],
        reminder: Reminder,
        now: u64,
        focus_seconds: u32,
        slacking_ms: Option<u64>,
    ) -> io::Result<()> {
        let area = status_area(client, self.dpi);
        {
            let _saved = Clip::new(dc, dirty)?;
            for card in &self.deck.cards {
                unsafe {
                    ExcludeClipRect(
                        dc,
                        card.rect.left,
                        card.rect.top,
                        card.rect.right,
                        card.rect.bottom,
                    );
                }
            }
            unsafe {
                ExcludeClipRect(dc, area.left, area.top, area.right, area.bottom);
            }
            fill(dc, dirty, BACKGROUND)?;
        }

        let card_width = self.deck.width;
        let card_height = self.deck.height;
        let corner_rows = (self.deck.theme.corner_radius.ceil() as i32 + 1).min(card_height / 2);
        let top_band = corner_rows as usize * card_width as usize;
        let bottom_start = (card_height - corner_rows) as usize * card_width as usize;
        for index in 0..self.deck.cards.len() {
            let rect = self.deck.cards[index].rect;
            if intersects(rect, dirty) && unsafe { RectVisible(dc, &rect) } != 0 {
                let buf = self.card_buffer.pixels();
                if corner_rows * 2 >= card_height {
                    buf.fill(BACKGROUND);
                } else {
                    buf[..top_band].fill(BACKGROUND);
                    buf[bottom_start..].fill(BACKGROUND);
                }
                self.deck.draw_card(
                    index,
                    buf,
                    card_width as usize,
                    0,
                    0,
                    &self.digits,
                    flips[index],
                )?;
                ok(unsafe {
                    BitBlt(
                        dc,
                        rect.left,
                        rect.top,
                        card_width,
                        card_height,
                        self.card_buffer.dc,
                        0,
                        0,
                        SRCCOPY,
                    )
                })?;
            }
        }

        if intersects(area, dirty) && unsafe { RectVisible(dc, &area) } != 0 {
            self.draw_status(dc, area, reminder, now, focus_seconds, slacking_ms)?;
        }
        Ok(())
    }

    fn draw_status(
        &mut self,
        dc: HDC,
        area: RECT,
        reminder: Reminder,
        now: u64,
        focus_seconds: u32,
        slacking_ms: Option<u64>,
    ) -> io::Result<()> {
        let width = area.right - area.left;
        let height = area.bottom - area.top;
        let buf_dc = self.status_buffer.dc;
        let local = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        let status = Status::new(reminder, now, focus_seconds, slacking_ms);
        fill(buf_dc, local, BACKGROUND)?;
        ok(unsafe { GdiFlush() })?;
        let track = scale(3, self.dpi);
        let text_w = scale(520, self.dpi).min(width);
        let text_left = (width - text_w) / 2;
        let rect = RECT {
            left: text_left,
            top: 0,
            right: text_left + text_w,
            bottom: height - track,
        };
        let label = format!(
            "{}   {:02}:{:02}",
            status.label,
            status.seconds / 60,
            status.seconds % 60
        );
        let text: Vec<u16> = label.encode_utf16().collect();
        let tint = match (reminder.session, reminder.phase) {
            (Session::Rest, Phase::Due) if slacking_ms.is_some() => WARM,
            (Session::Rest, _) => MINT,
            (_, Phase::Due) => WARM,
            (_, Phase::Paused { .. }) => 0x8e8e8e,
            _ => BLUE,
        };
        draw_supersampled_text_with_mask(
            self.status_buffer.pixels(),
            width,
            height,
            rect,
            &text,
            0xa7a7a7,
            DT_CENTER | DT_VCENTER,
            &self.label,
            &mut self.status_text_mask,
        )?;
        let bar = RECT {
            top: height - track,
            ..local
        };
        fill(buf_dc, bar, 0x202020)?;
        let (value, total) = reminder.progress(now);
        fill(
            buf_dc,
            RECT {
                right: (width as u64 * value / total) as i32,
                ..bar
            },
            tint,
        )?;
        ok(unsafe {
            BitBlt(
                dc, area.left, area.top, width, height, buf_dc, 0, 0, SRCCOPY,
            )
        })
    }
}

fn intersects(a: RECT, b: RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

struct CardImage {
    pixels: Vec<u32>,
    value: Option<u32>,
}

impl CardImage {
    fn prepare(
        image: &mut Option<Self>,
        width: i32,
        height: i32,
        digits: &Digits,
        number: u32,
        theme: CardTheme,
    ) {
        let len = (width * height).max(0) as usize;
        if image.is_none() {
            *image = Some(Self {
                pixels: vec![0; len],
                value: None,
            });
        }
        let image = image.as_mut().unwrap();
        if image.value != Some(number) {
            let w = width as usize;
            let mid = (height / 2) as usize;
            image.pixels[..mid * w].fill(theme.upper);
            image.pixels[mid * w..].fill(theme.lower);
            digits.draw_into(&mut image.pixels, width, height, number, theme.digit);
            image.value = Some(number);
        }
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

    fn local_time(hour: u16, minute: u16, second: u16, ms: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wHour: hour,
            wMinute: minute,
            wSecond: second,
            wMilliseconds: ms,
            ..Default::default()
        }
    }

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

    #[test]
    fn flip_tracker_starts_and_settles_multiple_digits_in_sync() {
        let mut tracker = FlipTracker::new();
        let t0 = Instant::now();
        let first = tracker.sample(local_time(23, 59, 59, 100), true, t0);
        assert!(first.iter().all(|flip| !flip.is_animating()));

        let t1 = t0 + Duration::from_millis(900);
        let rollover = tracker.sample(local_time(0, 0, 0, 0), true, t1);
        assert_eq!(
            rollover,
            [
                CardFlip {
                    before: 23,
                    current: 0,
                    progress: 0.0
                },
                CardFlip {
                    before: 59,
                    current: 0,
                    progress: 0.0
                },
                CardFlip {
                    before: 59,
                    current: 0,
                    progress: 0.0
                },
            ]
        );
        assert!(rollover.iter().all(|flip| flip.is_animating()));

        let mid = tracker.sample(local_time(0, 0, 0, 180), true, t1 + FLIP_DURATION / 2);
        assert!(mid.iter().all(|flip| (flip.progress - 0.5).abs() < 1e-4));

        let settled = tracker.sample(local_time(0, 0, 0, 360), true, t1 + FLIP_DURATION);
        assert!(settled.iter().all(|flip| !flip.is_animating()));
        assert_eq!(settled[0].before, 0);
        assert_eq!(settled[1].before, 0);
        assert_eq!(settled[2].before, 0);
    }

    #[test]
    fn flip_tracker_skips_seconds_when_hidden() {
        let mut tracker = FlipTracker::new();
        let t0 = Instant::now();
        tracker.sample(local_time(12, 34, 58, 0), false, t0);
        let tick = tracker.sample(
            local_time(12, 34, 59, 0),
            false,
            t0 + Duration::from_secs(1),
        );
        assert!(tick.iter().all(|flip| !flip.is_animating()));

        let minute_rollover =
            tracker.sample(local_time(12, 35, 0, 0), false, t0 + Duration::from_secs(2));
        assert!(!minute_rollover[0].is_animating());
        assert!(minute_rollover[1].is_animating());
        assert!(!minute_rollover[2].is_animating());
    }

    #[test]
    fn compose_card_produces_expected_halves_and_rounded_corners() {
        let (w, h) = (20, 20);
        let mask = rounded_mask(w, h, 4.0);
        let theme = CardTheme {
            upper: 0x203040,
            lower: 0x102030,
            digit: WHITE,
            hinge: 0x050505,
            hinge_height: 1,
            corner_radius: 4.0,
        };
        let before = vec![0xaa_aaaa; (w * h) as usize];
        let current = vec![0x55_5555; (w * h) as usize];
        let mut acc = RowAccum::new(w as usize);

        let mut dst = vec![0xff_0000; (w * h) as usize];
        compose_card(
            &mut dst, w as usize, 0, 0, w, h, &mask, &before, &current, 1.0, theme, &mut acc,
        );
        assert_eq!(dst[0], 0xff_0000);
        assert_eq!(dst[(5 * w + 10) as usize], 0x55_5555);
        assert_eq!(dst[(10 * w + 10) as usize], 0x05_0505);

        dst.fill(0xff_0000);
        compose_card(
            &mut dst, w as usize, 0, 0, w, h, &mask, &before, &current, 0.25, theme, &mut acc,
        );
        assert_eq!(dst[(w + 10) as usize], 0x55_5555);
        assert_ne!(dst[(8 * w + 10) as usize], 0x55_5555);
        assert_eq!(dst[(15 * w + 10) as usize], 0xaa_aaaa);

        dst.fill(0xff_0000);
        compose_card(
            &mut dst, w as usize, 0, 0, w, h, &mask, &before, &current, 0.75, theme, &mut acc,
        );
        assert_eq!(dst[(5 * w + 10) as usize], 0x55_5555);
        assert_ne!(dst[(12 * w + 10) as usize], 0xaa_aaaa);
        assert_eq!(dst[(18 * w + 10) as usize], 0xaa_aaaa);
    }

    #[test]
    fn analytical_rasterizer_antialiases_edges_and_holes() {
        let (w, h) = (24, 24);
        let contours = vec![
            vec![
                (12.0, 2.0),
                (22.0, 12.0),
                (12.0, 22.0),
                (2.0, 12.0),
                (12.0, 2.0),
            ],
            vec![
                (12.0, 8.0),
                (8.0, 12.0),
                (12.0, 16.0),
                (16.0, 12.0),
                (12.0, 8.0),
            ],
        ];
        let bitmap = rasterize_contours(&contours, w, h);
        assert_eq!(bitmap[0], 0);
        assert_eq!(bitmap[(5 * w + 12) as usize], 255);
        assert_eq!(bitmap[(12 * w + 12) as usize], 0);
        assert!(bitmap.iter().any(|&a| (1..=254).contains(&a)));
    }

    #[test]
    fn fullscreen_digits_have_smooth_antialiased_edges() {
        let dib = Dib::new(16, 16).unwrap();
        let digits = Digits::new(dib.dc, 96, 400).unwrap();
        for glyph in &digits.glyphs {
            assert!(glyph.width > 20 && glyph.height > 200);
            assert!(glyph.alpha.contains(&255));
        }
        let mut seen = [false; 256];
        for &alpha in &digits.glyphs[0].alpha {
            if (1..=254).contains(&alpha) {
                seen[usize::from(alpha)] = true;
            }
        }
        let distinct_mid = seen.into_iter().filter(|&flag| flag).count();
        assert!(
            distinct_mid >= 10,
            "expected smooth grayscale AA levels, got {distinct_mid}"
        );
    }

    #[test]
    fn overclock_status_uses_overclock_label() {
        let mut focus = Reminder::new(60, Session::Focus, 0);
        assert!(focus.update(60_000));
        let extended = focus.extend_focus(300, 60_000);
        let status = Status::new(extended, 60_000, 45 * 60, None);
        assert_eq!(status.label, "专注：正在超频！");
        assert_eq!(status.tint, MINT);
    }

    #[test]
    fn rest_finished_status_shows_focus_duration_or_slacking_countup() {
        let mut rest = Reminder::new(60, Session::Rest, 0);
        assert!(rest.update(60_000));

        let waiting = Status::new(rest, 60_000, 45 * 60, None);
        assert_eq!(waiting.label, "休息已结束 · 等待开始专注");
        assert_eq!(waiting.tint, MINT);
        assert_eq!(waiting.seconds, 45 * 60);

        let slacking_start = Status::new(rest, 60_000, 45 * 60, Some(0));
        assert_eq!(slacking_start.label, "摸鱼中....");
        assert_eq!(slacking_start.tint, WARM);
        assert_eq!(slacking_start.seconds, 0);

        let slacking_later = Status::new(rest, 125_900, 45 * 60, Some(65_900));
        assert_eq!(slacking_later.label, "摸鱼中....");
        assert_eq!(slacking_later.tint, WARM);
        assert_eq!(slacking_later.seconds, 65);
    }

    #[test]
    fn next_delay_sleeps_until_next_minute_when_seconds_hidden_and_idle() {
        let mut tracker = FlipTracker::new();
        let t0 = Instant::now();
        tracker.sample(local_time(12, 34, 10, 250), false, t0);

        // Idle (countdown_tick_ms = None) and seconds hidden: sleep ~49.73s until 59.98s.
        let delay = tracker.next_delay(local_time(12, 34, 10, 250), false, None);
        assert_eq!(delay, 49_730);

        // Running countdown caps sleep to next 1s boundary.
        let running_delay = tracker.next_delay(local_time(12, 34, 10, 250), false, Some(750));
        assert_eq!(running_delay, 750);

        // Seconds shown wakes every second minus lead time.
        let sec_delay = tracker.next_delay(local_time(12, 34, 10, 250), true, None);
        assert_eq!(sec_delay, 730);
    }

    #[test]
    fn resample_flap_fast_paths_stay_within_one_channel_step_of_reference() {
        #[allow(clippy::too_many_arguments)]
        fn reference_resample(
            dst: &mut [u32],
            w: i32,
            h: i32,
            src: &[u32],
            mask: &[u8],
            src_y_start: i32,
            src_y_end: i32,
            dst_top_f: f32,
            dst_bottom_f: f32,
            shade: u32,
        ) {
            let dst_height_f = dst_bottom_f - dst_top_f;
            let src_span_h = (src_y_end - src_y_start) as f32;
            let dy_start = (dst_top_f.floor() as i32).clamp(0, h - 1);
            let dy_end = ((dst_bottom_f - 1e-6).floor() as i32).clamp(0, h - 1);
            let wu = w as usize;
            let mut acc = RowAccum::new(wu);
            for dy in dy_start..=dy_end {
                let y_lo = (dy as f32).max(dst_top_f);
                let y_hi = ((dy + 1) as f32).min(dst_bottom_f);
                let edge_cov = (y_hi - y_lo).clamp(0.0, 1.0);
                if edge_cov <= 0.0 {
                    continue;
                }
                let s0 = (src_y_start as f32 + (y_lo - dst_top_f) / dst_height_f * src_span_h)
                    .clamp(src_y_start as f32, src_y_end as f32);
                let s1 = (src_y_start as f32 + (y_hi - dst_top_f) / dst_height_f * src_span_h)
                    .clamp(src_y_start as f32, src_y_end as f32);
                let total_span = (s1 - s0).max(1e-5);
                let r_start = (s0.floor() as i32).clamp(src_y_start, src_y_end - 1);
                let r_end = ((s1 - 1e-6).floor() as i32).clamp(r_start, src_y_end - 1);
                acc.clear();
                let mut sum_w = 0u32;
                for sr in r_start..=r_end {
                    let overlap = (s1.min((sr + 1) as f32) - s0.max(sr as f32)).max(0.0);
                    let weight = (overlap / total_span * 65536.0).round().max(1.0) as u32;
                    sum_w += weight;
                    let row = sr as usize * wu;
                    for x in 0..wu {
                        let px = src[row + x];
                        let m = u32::from(mask[row + x]);
                        acc.r[x] += ((px >> 16) & 0xff) * weight;
                        acc.g[x] += ((px >> 8) & 0xff) * weight;
                        acc.b[x] += (px & 0xff) * weight;
                        acc.a[x] += m * weight;
                    }
                }
                let inv = ((1u64 << 32) + u64::from(sum_w) - 1) / u64::from(sum_w);
                let edge_q = (edge_cov * 256.0).round() as u32;
                let dst_row = dy as usize * wu;
                for x in 0..wu {
                    let r = ((u64::from(acc.r[x]) * inv) >> 32).min(255) as u32;
                    let g = ((u64::from(acc.g[x]) * inv) >> 32).min(255) as u32;
                    let b = ((u64::from(acc.b[x]) * inv) >> 32).min(255) as u32;
                    let a = ((u64::from(acc.a[x]) * inv) >> 32).min(255) as u32;
                    let fg = shade_pixel((r << 16) | (g << 8) | b, shade);
                    let alpha = (a * edge_q + 128) >> 8;
                    dst[dst_row + x] = blend_pixel(dst[dst_row + x], fg, alpha);
                }
            }
        }

        let (w, h) = (36, 48);
        let radius = 6.0f32;
        let corner_rows = (radius.ceil() as i32 + 1).min(h / 2);
        let mask = rounded_mask(w, h, radius);
        let mut src = vec![0u32; (w * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 7 + y * 5) % 256) as u32;
                let g = ((x * 3 + y * 11) % 256) as u32;
                let b = ((x * 13 + y * 2) % 256) as u32;
                src[(y * w + x) as usize] = (r << 16) | (g << 8) | b;
            }
        }
        let mut acc = RowAccum::new(w as usize);
        let mid = h / 2;
        // Covers 1-row (1.0), 2-row (~0.75), and multi-row (~0.2) foreshortening.
        for (top, bottom, shade) in [
            (0.0, mid as f32, 256),
            (mid as f32 - 17.3, mid as f32, 230),
            (mid as f32 - 5.4, mid as f32, 196),
        ] {
            let mut fast = vec![0x112233u32; (w * h) as usize];
            let mut ref_buf = vec![0x112233u32; (w * h) as usize];
            resample_flap_band(
                &mut fast,
                w as usize,
                0,
                0,
                w,
                h,
                corner_rows,
                &src,
                &mask,
                0,
                mid,
                top,
                bottom,
                shade,
                &mut acc,
            );
            reference_resample(&mut ref_buf, w, h, &src, &mask, 0, mid, top, bottom, shade);
            for (idx, (&fp, &rp)) in fast.iter().zip(&ref_buf).enumerate() {
                for shift in [16, 8, 0] {
                    let fc = ((fp >> shift) & 0xff) as i32;
                    let rc = ((rp >> shift) & 0xff) as i32;
                    assert!(
                        (fc - rc).abs() <= 1,
                        "pixel {idx} channel mismatch: fast={fp:#08x}, ref={rp:#08x}"
                    );
                }
            }
        }
    }

    #[test]
    fn flip_tracker_needs_vsync_stays_true_across_second_rollover_before_sample() {
        let mut tracker = FlipTracker::new();
        let t0 = Instant::now();
        tracker.sample(local_time(11, 59, 59, 999), true, t0);
        assert!(tracker.needs_vsync(local_time(11, 59, 59, 999), true));

        // Clock rolled over to 000ms before sample() ran: must stay true so timer suppression never sleeps forever.
        assert!(tracker.needs_vsync(local_time(12, 0, 0, 0), true));
        assert!(tracker.needs_vsync(local_time(12, 0, 0, 0), false));
        assert!(!tracker.needs_vsync(local_time(11, 59, 59, 0), false));
    }
}
