use std::io;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    DT_CENTER, DT_LEFT, DT_RIGHT, FW_BOLD, FW_NORMAL, FW_SEMIBOLD,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT};

use crate::glass::{Box2, Font, Layer, MINT, MUTED, Text, WARM, WHITE, WIDTH, mix};
use crate::stats::{Date, DayStats};

pub const HEIGHT: i32 = 516;

const OFF: u32 = 0x3c5068;
const BUTTON: u32 = 0x30435c;
const INK: u32 = 0x13302e;
const SKY: u32 = 0x7cc8f8;
const CORAL: u32 = 0xf29f9b;
const LAVENDER: u32 = 0xc4b5fd;
const SUBTLE: u32 = 0x89a1b8;
const DANGER: u32 = 0xd96b78;

const CLOSE: Box2 = Box2::new(359, 25, 31, 31);
const RESET_TODAY: Box2 = Box2::new(285, 27, 66, 27);
const OPEN_DATA: Box2 = Box2::new(211, 27, 66, 27);
const CONFIRM_CARD: Box2 = Box2::new(56, 178, 312, 152);
const CONFIRM_CANCEL: Box2 = Box2::new(78, 274, 128, 32);
const CONFIRM_OK: Box2 = Box2::new(218, 274, 128, 32);
const CARD_FOCUS: Box2 = Box2::new(32, 100, 174, 72);
const CARD_REST: Box2 = Box2::new(216, 100, 174, 72);
const CARD_OVERCLOCK: Box2 = Box2::new(32, 182, 174, 72);
const CARD_STUDY_RATE: Box2 = Box2::new(216, 182, 174, 72);
const TOGGLE_COUNT: Box2 = Box2::new(294, 280, 46, 24);
const TOGGLE_MINUTES: Box2 = Box2::new(344, 280, 46, 24);
const CHART_BOX: Box2 = Box2::new(32, 336, 358, 128);

const COL_START_X: i32 = 43;
const COL_WIDTH: i32 = 48;
const BASELINE_Y: i32 = 436;
const MAX_BAR_HEIGHT: i32 = 78;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Focus,
    Rest,
    Overclock,
    StudyRate,
}

impl Metric {
    fn primary_color(self) -> u32 {
        match self {
            Self::Focus => MINT,
            Self::Rest => SKY,
            Self::Overclock => WARM,
            Self::StudyRate => LAVENDER,
        }
    }

    fn secondary_color(self) -> u32 {
        match self {
            Self::Focus => SKY,
            Self::Rest => MINT,
            Self::Overclock => CORAL,
            Self::StudyRate => LAVENDER,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Focus => "近 7 天 · 专注",
            Self::Rest => "近 7 天 · 休息",
            Self::Overclock => "近 7 天 · 超频",
            Self::StudyRate => "近 7 天 · 好学率",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChartMode {
    Count,
    Minutes,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    Close,
    ResetToday,
    OpenData,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    Ignored,
    Redraw,
    Action(Action),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Close,
    OpenData,
    Reset,
    ConfirmCancel,
    ConfirmOk,
    Metric(Metric),
    ToggleCount,
    ToggleMinutes,
    Day(usize),
}

pub struct StatsPanel {
    pub metric: Metric,
    pub show_count: bool,
    pub show_minutes: bool,
    pub selected_day: usize,
    pub hovered_control: Option<Control>,
    pub confirm_reset: bool,
    layer: Layer,
    title: Font,
    metric_val: Font,
    section: Font,
    label: Font,
    small: Font,
    tiny: Font,
}

impl StatsPanel {
    pub fn new(dpi: u32) -> io::Result<Self> {
        Ok(Self {
            metric: Metric::Focus,
            show_count: true,
            show_minutes: true,
            selected_day: 6,
            hovered_control: None,
            confirm_reset: false,
            layer: Layer::new(dpi, HEIGHT, false)?,
            title: Font::for_layer(dpi, 22, FW_BOLD)?,
            metric_val: Font::for_layer(dpi, 20, FW_BOLD)?,
            section: Font::for_layer(dpi, 15, FW_SEMIBOLD)?,
            label: Font::for_layer(dpi, 13, FW_SEMIBOLD)?,
            small: Font::for_layer(dpi, 12, FW_NORMAL)?,
            tiny: Font::for_layer(dpi, 11, FW_NORMAL)?,
        })
    }

    pub fn set_dpi(&mut self, dpi: u32) -> io::Result<()> {
        if self.layer.dpi != dpi {
            let mut replacement = Self::new(dpi)?;
            replacement.metric = self.metric;
            replacement.show_count = self.show_count;
            replacement.show_minutes = self.show_minutes;
            replacement.selected_day = self.selected_day;
            replacement.hovered_control = self.hovered_control;
            replacement.confirm_reset = self.confirm_reset;
            *self = replacement;
        }
        Ok(())
    }

    fn hovered_day(&self) -> Option<usize> {
        match self.hovered_control {
            Some(Control::Day(idx)) => Some(idx),
            _ => None,
        }
    }

    fn chart_mode(&self) -> ChartMode {
        match (self.show_count, self.show_minutes) {
            (true, true) => ChartMode::Both,
            (true, false) => ChartMode::Count,
            (false, true) => ChartMode::Minutes,
            (false, false) => ChartMode::Count,
        }
    }

    pub fn control_at(&self, point: POINT) -> Option<Control> {
        if self.confirm_reset {
            return [
                (CONFIRM_CANCEL, Control::ConfirmCancel),
                (CONFIRM_OK, Control::ConfirmOk),
            ]
            .into_iter()
            .find_map(|(bounds, control)| {
                bounds
                    .contains(point.x, point.y, self.layer.dpi)
                    .then_some(control)
            });
        }
        let mut items: Vec<(Box2, Control)> = vec![
            (CLOSE, Control::Close),
            (OPEN_DATA, Control::OpenData),
            (RESET_TODAY, Control::Reset),
            (CARD_FOCUS, Control::Metric(Metric::Focus)),
            (CARD_REST, Control::Metric(Metric::Rest)),
            (CARD_OVERCLOCK, Control::Metric(Metric::Overclock)),
            (CARD_STUDY_RATE, Control::Metric(Metric::StudyRate)),
        ];
        if self.metric != Metric::StudyRate {
            items.push((TOGGLE_COUNT, Control::ToggleCount));
            items.push((TOGGLE_MINUTES, Control::ToggleMinutes));
        }
        for i in 0..7 {
            items.push((
                Box2::new(COL_START_X + i as i32 * COL_WIDTH, 340, COL_WIDTH, 120),
                Control::Day(i),
            ));
        }
        items.into_iter().find_map(|(bounds, control)| {
            bounds
                .contains(point.x, point.y, self.layer.dpi)
                .then_some(control)
        })
    }

    pub fn contains_confirm_card(&self, point: POINT) -> bool {
        CONFIRM_CARD.contains(point.x, point.y, self.layer.dpi)
    }

    pub fn set_hover(&mut self, point: POINT) -> bool {
        let next = self.control_at(point);
        if next != self.hovered_control {
            self.hovered_control = next;
            true
        } else {
            false
        }
    }

    pub fn clear_hover(&mut self) -> bool {
        self.hovered_control.take().is_some()
    }

    pub fn handle_key(&mut self, key: u16) -> KeyOutcome {
        if self.confirm_reset {
            return match key {
                VK_ESCAPE => {
                    self.confirm_reset = false;
                    self.hovered_control = None;
                    KeyOutcome::Redraw
                }
                VK_RETURN => {
                    self.confirm_reset = false;
                    self.hovered_control = None;
                    KeyOutcome::Action(Action::ResetToday)
                }
                _ => KeyOutcome::Ignored,
            };
        }

        match key {
            VK_ESCAPE => KeyOutcome::Action(Action::Close),
            VK_LEFT => {
                let next = self.selected_day.saturating_sub(1);
                let clear_hover = matches!(self.hovered_control, Some(Control::Day(_)));
                if next != self.selected_day || clear_hover {
                    self.selected_day = next;
                    if clear_hover {
                        self.hovered_control = None;
                    }
                    KeyOutcome::Redraw
                } else {
                    KeyOutcome::Ignored
                }
            }
            VK_RIGHT => {
                let next = (self.selected_day + 1).min(6);
                let clear_hover = matches!(self.hovered_control, Some(Control::Day(_)));
                if next != self.selected_day || clear_hover {
                    self.selected_day = next;
                    if clear_hover {
                        self.hovered_control = None;
                    }
                    KeyOutcome::Redraw
                } else {
                    KeyOutcome::Ignored
                }
            }
            0x31..=0x34 => {
                let metric = match key {
                    0x31 => Metric::Focus,
                    0x32 => Metric::Rest,
                    0x33 => Metric::Overclock,
                    _ => Metric::StudyRate,
                };
                if metric != self.metric {
                    self.metric = metric;
                    KeyOutcome::Redraw
                } else {
                    KeyOutcome::Ignored
                }
            }
            _ => KeyOutcome::Ignored,
        }
    }

    pub fn handle_click(&mut self, control: Control) -> Action {
        match control {
            Control::Close => return Action::Close,
            Control::OpenData => return Action::OpenData,
            Control::Reset => {
                self.confirm_reset = true;
                self.hovered_control = None;
            }
            Control::ConfirmCancel => {
                self.confirm_reset = false;
                self.hovered_control = None;
            }
            Control::ConfirmOk => {
                self.confirm_reset = false;
                self.hovered_control = None;
                return Action::ResetToday;
            }
            Control::Metric(metric) => self.metric = metric,
            Control::ToggleCount => {
                if self.show_minutes {
                    self.show_count = !self.show_count;
                }
            }
            Control::ToggleMinutes => {
                if self.show_count {
                    self.show_minutes = !self.show_minutes;
                }
            }
            Control::Day(idx) if idx < 7 => self.selected_day = idx,
            Control::Day(_) => {}
        }
        Action::None
    }

    pub fn draw(
        &mut self,
        hwnd: HWND,
        today: Date,
        days: &[(Date, DayStats); 7],
    ) -> io::Result<()> {
        let today_stats = days[6].1;
        let active_day = self.hovered_day().unwrap_or(self.selected_day).min(6);

        self.layer.reset();
        self.layer.paint_box(Box2::new(32, 67, 358, 1), OFF);
        self.layer.paint_box(Box2::new(32, 268, 358, 1), OFF);
        let hover_data = self.hovered_control == Some(Control::OpenData);
        let hover_reset = self.hovered_control == Some(Control::Reset);
        let hover_close = self.hovered_control == Some(Control::Close);
        self.layer
            .paint_box(OPEN_DATA, hover_tint(BUTTON, hover_data));
        self.layer
            .paint_box(RESET_TODAY, hover_tint(BUTTON, hover_reset));
        self.layer.paint_box(CLOSE, hover_tint(BUTTON, hover_close));

        self.layer
            .text(&self.title, 32, 28, &Text::from("数据统计"), WHITE)?;
        self.layer.aligned_text(
            OPEN_DATA,
            &Text::from("数据文件"),
            if hover_data { WHITE } else { MUTED },
            DT_CENTER,
            &self.small,
        )?;
        self.layer.aligned_text(
            RESET_TODAY,
            &Text::from("重置今日"),
            if hover_reset { WHITE } else { MUTED },
            DT_CENTER,
            &self.small,
        )?;
        self.layer
            .aligned_text(CLOSE, &Text::from("×"), WHITE, DT_CENTER, &self.small)?;

        self.layer
            .text(&self.label, 32, 76, &Text::from("今日概览"), MUTED)?;
        let right_header = if today_stats.max_sat_minutes > 0 {
            let max_sat = format_duration(today_stats.max_sat_minutes);
            Text::format(format_args!(
                "{}月{}日 · 最长连坐 {max_sat}",
                today.month, today.day
            ))
        } else {
            Text::format(format_args!("{}月{}日", today.month, today.day))
        };
        self.layer.aligned_text(
            Box2::new(140, 75, 250, 18),
            &right_header,
            SUBTLE,
            DT_RIGHT,
            &self.small,
        )?;

        self.draw_kpi_cards(today_stats)?;
        self.draw_chart_header()?;
        self.draw_legend_and_readout(days, active_day)?;
        self.draw_chart(days, active_day)?;
        self.draw_footer(days)?;
        if self.confirm_reset {
            self.draw_confirm_dialog()?;
        }

        self.layer.present(hwnd)
    }

    fn draw_kpi_cards(&mut self, today: DayStats) -> io::Result<()> {
        let cards = [
            (
                CARD_FOCUS,
                Metric::Focus,
                "专注",
                Text::format(format_args!("{} 次", today.focus_count)),
                Text::format(format_args!(
                    "累计 {}",
                    format_duration(today.focus_minutes)
                )),
            ),
            (
                CARD_REST,
                Metric::Rest,
                "休息",
                Text::format(format_args!("{} 次", today.rest_count)),
                Text::format(format_args!("累计 {}", format_duration(today.rest_minutes))),
            ),
            (
                CARD_OVERCLOCK,
                Metric::Overclock,
                "超频",
                Text::format(format_args!("{} 次", today.overclock_count)),
                Text::format(format_args!(
                    "累计 {}",
                    format_duration(today.overclock_minutes)
                )),
            ),
            (
                CARD_STUDY_RATE,
                Metric::StudyRate,
                "好学率",
                match today.study_rate_percent() {
                    Some(rate) => Text::format(format_args!("{rate}%")),
                    None => Text::from("--"),
                },
                Text::from("= 超频 ÷ 久坐提醒"),
            ),
        ];

        for (bounds, metric, title, value, sub) in cards {
            let selected = self.metric == metric;
            let hovered = self.hovered_control == Some(Control::Metric(metric));
            let accent = metric.primary_color();
            let (fill, fill_alpha) = if hovered {
                (0x24384f, 0.68)
            } else {
                (0x1b2a3c, 0.62)
            };
            let (border_tint, border_alpha) = if selected {
                (accent, 0.72)
            } else if hovered {
                (0x8fb4ce, 0.36)
            } else {
                (0x8fb4ce, 0.16)
            };
            self.layer
                .paint_rounded(bounds, 14.0, fill, fill_alpha, border_tint, border_alpha);
            self.layer
                .paint_box(Box2::new(bounds.x + 14, bounds.y + 15, 6, 6), accent);
            self.layer.aligned_text(
                Box2::new(bounds.x + 25, bounds.y + 9, 80, 18),
                &Text::from(title),
                if selected || hovered { WHITE } else { MUTED },
                DT_LEFT,
                &self.label,
            )?;
            if metric == Metric::StudyRate
                && let Some(rate) = today.study_rate_percent()
            {
                let (comment, badge_color) = study_rate_comment(rate);
                let badge = Box2::new(bounds.x + 106, bounds.y + 10, 56, 16);
                self.layer
                    .paint_rounded(badge, 8.0, badge_color, 0.18, badge_color, 0.42);
                self.layer.aligned_text(
                    badge,
                    &Text::from(comment),
                    badge_color,
                    DT_CENTER,
                    &self.tiny,
                )?;
            }
            self.layer.aligned_text(
                Box2::new(bounds.x + 14, bounds.y + 27, 146, 24),
                &value,
                WHITE,
                DT_LEFT,
                &self.metric_val,
            )?;
            self.layer.aligned_text(
                Box2::new(bounds.x + 14, bounds.y + 52, 146, 16),
                &sub,
                SUBTLE,
                DT_LEFT,
                &self.tiny,
            )?;
        }
        Ok(())
    }

    fn draw_chart_header(&mut self) -> io::Result<()> {
        self.layer.aligned_text(
            Box2::new(32, 281, 210, 22),
            &Text::from(self.metric.title()),
            WHITE,
            DT_LEFT,
            &self.section,
        )?;
        if self.metric == Metric::StudyRate {
            self.layer.aligned_text(
                Box2::new(280, 282, 110, 20),
                &Text::from("0% – 100%"),
                SUBTLE,
                DT_RIGHT,
                &self.small,
            )?;
            return Ok(());
        }

        for (bounds, control, active, accent, label) in [
            (
                TOGGLE_COUNT,
                Control::ToggleCount,
                self.show_count,
                self.metric.primary_color(),
                "次数",
            ),
            (
                TOGGLE_MINUTES,
                Control::ToggleMinutes,
                self.show_minutes,
                self.metric.secondary_color(),
                "时长",
            ),
        ] {
            let hovered = self.hovered_control == Some(control);
            let fill = hover_tint(if active { accent } else { BUTTON }, hovered);
            self.layer.paint_box(bounds, fill);
            self.layer.aligned_text(
                bounds,
                &Text::from(label),
                if active { INK } else { WHITE },
                DT_CENTER,
                &self.small,
            )?;
        }
        Ok(())
    }

    fn draw_legend_and_readout(
        &mut self,
        days: &[(Date, DayStats); 7],
        active_day: usize,
    ) -> io::Result<()> {
        let mode = self.chart_mode();
        if self.metric != Metric::StudyRate && mode == ChartMode::Both {
            self.layer
                .paint_box(Box2::new(32, 316, 6, 6), self.metric.primary_color());
            self.layer
                .text(&self.tiny, 42, 311, &Text::from("次数"), MUTED)?;
            self.layer
                .paint_box(Box2::new(76, 316, 6, 6), self.metric.secondary_color());
            self.layer
                .text(&self.tiny, 86, 311, &Text::from("分钟"), MUTED)?;
        } else {
            let unit = match self.metric {
                Metric::StudyRate => "单位：%",
                _ if mode == ChartMode::Minutes => "单位：分钟",
                _ => "单位：次",
            };
            self.layer
                .text(&self.tiny, 32, 311, &Text::from(unit), SUBTLE)?;
        }

        let (date, stats) = days[active_day];
        let day_tag = if active_day == 6 {
            String::from("今日")
        } else {
            date.format_md()
        };
        let readout = match self.metric {
            Metric::Focus => Text::format(format_args!(
                "{day_tag}：{} 次 · {}",
                stats.focus_count,
                format_duration(stats.focus_minutes)
            )),
            Metric::Rest => Text::format(format_args!(
                "{day_tag}：{} 次 · {}",
                stats.rest_count,
                format_duration(stats.rest_minutes)
            )),
            Metric::Overclock => Text::format(format_args!(
                "{day_tag}：{} 次 · {}",
                stats.overclock_count,
                format_duration(stats.overclock_minutes)
            )),
            Metric::StudyRate => match stats.study_rate_percent() {
                Some(rate) => Text::format(format_args!(
                    "{day_tag}：{rate}% ({}/{})",
                    stats.overclock_count, stats.focus_alerts
                )),
                None => Text::format(format_args!("{day_tag}：-- (暂无提醒)")),
            },
        };
        self.layer.aligned_text(
            Box2::new(140, 310, 250, 18),
            &readout,
            WHITE,
            DT_RIGHT,
            &self.small,
        )
    }

    fn draw_chart(&mut self, days: &[(Date, DayStats); 7], active_day: usize) -> io::Result<()> {
        self.layer
            .paint_rounded(CHART_BOX, 14.0, 0x111d2c, 0.58, 0x8fb4ce, 0.14);
        self.layer.paint_box(Box2::new(44, 397, 334, 1), 0x2c3f54);
        self.layer
            .paint_box(Box2::new(44, BASELINE_Y, 334, 1), 0x3b5068);

        let (max_count, max_minutes) = days.iter().fold((1u32, 1u32), |(mc, mm), (_, d)| {
            let (c, m) = metric_pair(self.metric, *d);
            (mc.max(c), mm.max(m))
        });

        let primary = self.metric.primary_color();
        let secondary = self.metric.secondary_color();

        for (i, &(date, stats)) in days.iter().enumerate() {
            let col_x = COL_START_X + i as i32 * COL_WIDTH;
            if i == active_day {
                self.layer.paint_rounded(
                    Box2::new(col_x + 2, 342, COL_WIDTH - 4, 116),
                    8.0,
                    0x9bead7,
                    0.07,
                    0x9bead7,
                    0.18,
                );
            }

            if self.metric == Metric::StudyRate {
                match stats.study_rate_percent() {
                    Some(rate) => {
                        let bar_x = col_x + (COL_WIDTH - 22) / 2;
                        let h = if rate == 0 {
                            3
                        } else {
                            bar_height(rate, 100, MAX_BAR_HEIGHT)
                        };
                        let y = BASELINE_Y - h;
                        self.layer.paint_rounded(
                            Box2::new(bar_x, y, 22, h),
                            5.0,
                            primary,
                            0.92,
                            primary,
                            0.0,
                        );
                        let label_y = (y - 16).max(340);
                        self.layer.aligned_text(
                            Box2::new(col_x, label_y, COL_WIDTH, 15),
                            &Text::format(format_args!("{rate}%")),
                            MUTED,
                            DT_CENTER,
                            &self.tiny,
                        )?;
                    }
                    None => {
                        let bar_x = col_x + (COL_WIDTH - 16) / 2;
                        self.layer
                            .paint_box(Box2::new(bar_x, BASELINE_Y - 2, 16, 2), OFF);
                    }
                }
            } else {
                let (count, minutes) = metric_pair(self.metric, stats);
                match self.chart_mode() {
                    ChartMode::Count => {
                        let bar_x = col_x + (COL_WIDTH - 22) / 2;
                        let h = bar_height(count, max_count, MAX_BAR_HEIGHT);
                        if h > 0 {
                            let y = BASELINE_Y - h;
                            self.layer.paint_rounded(
                                Box2::new(bar_x, y, 22, h),
                                5.0,
                                primary,
                                0.92,
                                primary,
                                0.0,
                            );
                            let label_y = (y - 16).max(340);
                            self.layer.aligned_text(
                                Box2::new(col_x, label_y, COL_WIDTH, 15),
                                &Text::format(format_args!("{count}")),
                                MUTED,
                                DT_CENTER,
                                &self.tiny,
                            )?;
                        } else {
                            self.layer
                                .paint_box(Box2::new(bar_x, BASELINE_Y - 2, 22, 2), OFF);
                        }
                    }
                    ChartMode::Minutes => {
                        let bar_x = col_x + (COL_WIDTH - 22) / 2;
                        let h = bar_height(minutes, max_minutes, MAX_BAR_HEIGHT);
                        if h > 0 {
                            let y = BASELINE_Y - h;
                            self.layer.paint_rounded(
                                Box2::new(bar_x, y, 22, h),
                                5.0,
                                secondary,
                                0.92,
                                secondary,
                                0.0,
                            );
                            let label_y = (y - 16).max(340);
                            self.layer.aligned_text(
                                Box2::new(col_x, label_y, COL_WIDTH, 15),
                                &Text::from(&format_compact_duration(minutes)),
                                MUTED,
                                DT_CENTER,
                                &self.tiny,
                            )?;
                        } else {
                            self.layer
                                .paint_box(Box2::new(bar_x, BASELINE_Y - 2, 22, 2), OFF);
                        }
                    }
                    ChartMode::Both => {
                        let left_x = col_x + (COL_WIDTH - 27) / 2;
                        let right_x = left_x + 15;
                        let hc = bar_height(count, max_count, MAX_BAR_HEIGHT);
                        let hm = bar_height(minutes, max_minutes, MAX_BAR_HEIGHT);

                        if hc > 0 {
                            let yc = BASELINE_Y - hc;
                            self.layer.paint_rounded(
                                Box2::new(left_x, yc, 12, hc),
                                4.0,
                                primary,
                                0.92,
                                primary,
                                0.0,
                            );
                        } else {
                            self.layer
                                .paint_box(Box2::new(left_x, BASELINE_Y - 2, 12, 2), OFF);
                        }

                        if hm > 0 {
                            let ym = BASELINE_Y - hm;
                            self.layer.paint_rounded(
                                Box2::new(right_x, ym, 12, hm),
                                4.0,
                                secondary,
                                0.92,
                                secondary,
                                0.0,
                            );
                        } else {
                            self.layer
                                .paint_box(Box2::new(right_x, BASELINE_Y - 2, 12, 2), OFF);
                        }
                    }
                }
            }

            let axis = if i == 6 {
                Text::from("今日")
            } else {
                Text::from(&date.format_md())
            };
            self.layer.aligned_text(
                Box2::new(col_x, 440, COL_WIDTH, 18),
                &axis,
                if i == active_day { WHITE } else { SUBTLE },
                DT_CENTER,
                &self.tiny,
            )?;
        }
        Ok(())
    }

    fn draw_footer(&mut self, days: &[(Date, DayStats); 7]) -> io::Result<()> {
        let mut total_count = 0u32;
        let mut total_minutes = 0u32;
        let mut total_overclock = 0u32;
        let mut total_alerts = 0u32;
        for &(_, stats) in days {
            let (c, m) = metric_pair(self.metric, stats);
            total_count = total_count.saturating_add(c);
            total_minutes = total_minutes.saturating_add(m);
            total_overclock = total_overclock.saturating_add(stats.overclock_count);
            total_alerts = total_alerts.saturating_add(stats.focus_alerts);
        }

        let total_text = format_duration(total_minutes);
        let summary = match self.metric {
            Metric::Focus => Text::format(format_args!(
                "近 7 天合计：专注 {total_count} 次 · {total_text}"
            )),
            Metric::Rest => Text::format(format_args!(
                "近 7 天合计：休息 {total_count} 次 · {total_text}"
            )),
            Metric::Overclock => Text::format(format_args!(
                "近 7 天合计：超频 {total_count} 次 · {total_text}"
            )),
            Metric::StudyRate => {
                match crate::stats::study_rate_percent(total_overclock, total_alerts) {
                    Some(rate) => Text::format(format_args!(
                        "近 7 天综合好学率：{rate}%（超频 {total_overclock} / 提醒 {total_alerts}）"
                    )),
                    None => Text::from("近 7 天暂无久坐提醒记录"),
                }
            }
        };
        self.layer.aligned_text(
            Box2::new(32, 474, 358, 20),
            &summary,
            MUTED,
            DT_CENTER,
            &self.small,
        )
    }

    fn draw_confirm_dialog(&mut self) -> io::Result<()> {
        self.layer.paint_rounded(
            Box2::new(8, 7, WIDTH - 16, HEIGHT - 21),
            32.0,
            0x09111c,
            0.62,
            0x09111c,
            0.0,
        );
        self.layer
            .paint_rounded(CONFIRM_CARD, 18.0, 0x1c2b3d, 0.97, 0xc3e8f1, 0.28);
        self.layer.aligned_text(
            Box2::new(72, 198, 280, 24),
            &Text::from("确认重置今日数据？"),
            WHITE,
            DT_CENTER,
            &self.section,
        )?;
        self.layer.aligned_text(
            Box2::new(72, 228, 280, 20),
            &Text::from("仅清空今日统计，历史记录将保留"),
            MUTED,
            DT_CENTER,
            &self.small,
        )?;
        self.layer.paint_box(
            CONFIRM_CANCEL,
            hover_tint(BUTTON, self.hovered_control == Some(Control::ConfirmCancel)),
        );
        self.layer.paint_box(
            CONFIRM_OK,
            hover_tint(DANGER, self.hovered_control == Some(Control::ConfirmOk)),
        );
        self.layer.aligned_text(
            CONFIRM_CANCEL,
            &Text::from("取消"),
            WHITE,
            DT_CENTER,
            &self.small,
        )?;
        self.layer.aligned_text(
            CONFIRM_OK,
            &Text::from("确认重置"),
            WHITE,
            DT_CENTER,
            &self.small,
        )
    }
}

fn hover_tint(base: u32, hovered: bool) -> u32 {
    if hovered {
        mix(base, WHITE, 0.14)
    } else {
        base
    }
}

pub fn format_duration(minutes: u32) -> String {
    if minutes < 60 {
        format!("{minutes} 分钟")
    } else if minutes.is_multiple_of(60) {
        format!("{} 小时", minutes / 60)
    } else {
        format!("{} 小时 {} 分", minutes / 60, minutes % 60)
    }
}

pub fn format_compact_duration(minutes: u32) -> String {
    if minutes < 60 {
        format!("{minutes}m")
    } else {
        let tenths = (u64::from(minutes) * 10 + 30) / 60;
        if tenths.is_multiple_of(10) {
            format!("{}h", tenths / 10)
        } else {
            format!("{}.{}h", tenths / 10, tenths % 10)
        }
    }
}

pub fn study_rate_comment(rate: u32) -> (&'static str, u32) {
    match rate {
        0 => ("乖巧起身", MINT),
        1..=30 => ("偶有拖堂", SKY),
        31..=60 => ("卷王倾向", WARM),
        _ => ("腰椎预警", CORAL),
    }
}

fn metric_pair(metric: Metric, stats: DayStats) -> (u32, u32) {
    match metric {
        Metric::Focus => (stats.focus_count, stats.focus_minutes),
        Metric::Rest => (stats.rest_count, stats.rest_minutes),
        Metric::Overclock => (stats.overclock_count, stats.overclock_minutes),
        Metric::StudyRate => (0, 0),
    }
}

pub fn bar_height(value: u32, max_value: u32, max_px: i32) -> i32 {
    if value == 0 || max_value == 0 || max_px <= 0 {
        return 0;
    }
    let scaled =
        (u64::from(value) * max_px as u64 + u64::from(max_value) / 2) / u64::from(max_value);
    scaled.clamp(4, max_px as u64) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_height_handles_zero_small_and_max_values() {
        assert_eq!(bar_height(0, 100, 78), 0);
        assert_eq!(bar_height(5, 0, 78), 0);
        assert_eq!(bar_height(1, 1000, 78), 4);
        assert_eq!(bar_height(50, 100, 78), 39);
        assert_eq!(bar_height(100, 100, 78), 78);
        assert_eq!(bar_height(200, 100, 78), 78);
    }

    #[test]
    fn control_at_hits_close_cards_modes_and_days() {
        let mut panel = StatsPanel::new(96).unwrap();
        assert_eq!(
            panel.control_at(POINT { x: 370, y: 40 }),
            Some(Control::Close)
        );
        assert_eq!(
            panel.control_at(POINT { x: 244, y: 40 }),
            Some(Control::OpenData)
        );
        assert_eq!(
            panel.control_at(POINT { x: 315, y: 40 }),
            Some(Control::Reset)
        );
        assert_eq!(
            panel.control_at(POINT { x: 100, y: 130 }),
            Some(Control::Metric(Metric::Focus))
        );
        assert_eq!(
            panel.control_at(POINT { x: 260, y: 130 }),
            Some(Control::Metric(Metric::Rest))
        );
        assert_eq!(
            panel.control_at(POINT { x: 100, y: 210 }),
            Some(Control::Metric(Metric::Overclock))
        );
        assert_eq!(
            panel.control_at(POINT { x: 260, y: 210 }),
            Some(Control::Metric(Metric::StudyRate))
        );
        assert_eq!(
            panel.control_at(POINT { x: 315, y: 290 }),
            Some(Control::ToggleCount)
        );
        assert_eq!(
            panel.control_at(POINT { x: 365, y: 290 }),
            Some(Control::ToggleMinutes)
        );
        assert_eq!(
            panel.control_at(POINT { x: 60, y: 400 }),
            Some(Control::Day(0))
        );
        assert_eq!(
            panel.control_at(POINT { x: 350, y: 400 }),
            Some(Control::Day(6))
        );

        panel.handle_click(Control::Metric(Metric::StudyRate));
        assert_eq!(panel.control_at(POINT { x: 315, y: 290 }), None);
        assert_eq!(panel.control_at(POINT { x: 365, y: 290 }), None);
    }

    #[test]
    fn toggle_series_keeps_at_least_one_enabled() {
        let mut panel = StatsPanel::new(96).unwrap();
        assert_eq!(panel.chart_mode(), ChartMode::Both);

        panel.handle_click(Control::ToggleCount);
        assert!(!panel.show_count && panel.show_minutes);
        assert_eq!(panel.chart_mode(), ChartMode::Minutes);

        // Cannot turn off the last remaining toggle.
        panel.handle_click(Control::ToggleMinutes);
        assert!(!panel.show_count && panel.show_minutes);

        panel.handle_click(Control::ToggleCount);
        assert!(panel.show_count && panel.show_minutes);
        assert_eq!(panel.chart_mode(), ChartMode::Both);

        panel.handle_click(Control::ToggleMinutes);
        assert!(panel.show_count && !panel.show_minutes);
        assert_eq!(panel.chart_mode(), ChartMode::Count);

        panel.handle_click(Control::ToggleCount);
        assert!(panel.show_count && !panel.show_minutes);
    }

    #[test]
    fn confirm_reset_modal_blocks_background_and_emits_reset_action() {
        let mut panel = StatsPanel::new(96).unwrap();
        assert_eq!(panel.handle_click(Control::Reset), Action::None);
        assert!(panel.confirm_reset);
        assert_eq!(panel.control_at(POINT { x: 370, y: 40 }), None);
        assert_eq!(panel.control_at(POINT { x: 100, y: 130 }), None);
        assert_eq!(
            panel.control_at(POINT { x: 140, y: 290 }),
            Some(Control::ConfirmCancel)
        );
        assert_eq!(
            panel.control_at(POINT { x: 280, y: 290 }),
            Some(Control::ConfirmOk)
        );

        assert_eq!(panel.handle_click(Control::ConfirmCancel), Action::None);
        assert!(!panel.confirm_reset);
        assert_eq!(
            panel.control_at(POINT { x: 370, y: 40 }),
            Some(Control::Close)
        );

        assert_eq!(panel.handle_click(Control::Reset), Action::None);
        assert_eq!(panel.handle_click(Control::ConfirmOk), Action::ResetToday);
        assert!(!panel.confirm_reset);
    }

    #[test]
    fn format_duration_and_compact_duration_cover_minutes_and_hours() {
        assert_eq!(format_duration(0), "0 分钟");
        assert_eq!(format_duration(45), "45 分钟");
        assert_eq!(format_duration(60), "1 小时");
        assert_eq!(format_duration(135), "2 小时 15 分");

        assert_eq!(format_compact_duration(45), "45m");
        assert_eq!(format_compact_duration(60), "1h");
        assert_eq!(format_compact_duration(90), "1.5h");
        assert_eq!(format_compact_duration(235), "3.9h");
    }

    #[test]
    fn study_rate_comment_ranges() {
        assert_eq!(study_rate_comment(0), ("乖巧起身", MINT));
        assert_eq!(study_rate_comment(15), ("偶有拖堂", SKY));
        assert_eq!(study_rate_comment(30), ("偶有拖堂", SKY));
        assert_eq!(study_rate_comment(50), ("卷王倾向", WARM));
        assert_eq!(study_rate_comment(75), ("腰椎预警", CORAL));
    }

    #[test]
    fn handle_key_navigates_days_metrics_and_modal() {
        let mut panel = StatsPanel::new(96).unwrap();
        assert_eq!(panel.selected_day, 6);
        assert_eq!(panel.handle_key(VK_RIGHT), KeyOutcome::Ignored);

        panel.hovered_control = Some(Control::Day(2));
        assert_eq!(panel.handle_key(VK_LEFT), KeyOutcome::Redraw);
        assert_eq!(panel.selected_day, 5);
        assert_eq!(panel.hovered_control, None);

        assert_eq!(panel.handle_key(0x32), KeyOutcome::Redraw);
        assert_eq!(panel.metric, Metric::Rest);
        assert_eq!(panel.handle_key(0x32), KeyOutcome::Ignored);
        assert_eq!(panel.handle_key(0x34), KeyOutcome::Redraw);
        assert_eq!(panel.metric, Metric::StudyRate);

        assert_eq!(
            panel.handle_key(VK_ESCAPE),
            KeyOutcome::Action(Action::Close)
        );

        panel.handle_click(Control::Reset);
        assert!(panel.confirm_reset);
        assert_eq!(panel.handle_key(0x31), KeyOutcome::Ignored);
        assert_eq!(panel.handle_key(VK_ESCAPE), KeyOutcome::Redraw);
        assert!(!panel.confirm_reset);

        panel.handle_click(Control::Reset);
        assert_eq!(
            panel.handle_key(VK_RETURN),
            KeyOutcome::Action(Action::ResetToday)
        );
        assert!(!panel.confirm_reset);
    }
}
