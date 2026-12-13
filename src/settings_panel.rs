use std::io;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    DT_CENTER, DT_LEFT, DT_RIGHT, FW_BOLD, FW_NORMAL, FW_SEMIBOLD,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_UP,
};

use crate::glass::{Box2, Font, Layer, MINT, MUTED, Text, WHITE, mix, scale};
use crate::reminder::MAX_SECONDS;
use crate::settings::{NotifyStyle, Settings};

pub const HEIGHT: i32 = 604;
const OFF: u32 = 0x3c5068;
const BUTTON: u32 = 0x30435c;
const INK: u32 = 0x13302e;
const SLIDER_X: i32 = 76;
const SLIDER_WIDTH: i32 = 272;
const SECONDS_PER_MINUTE: u32 = 60;
const MAX_MINUTES: u32 = MAX_SECONDS / SECONDS_PER_MINUTE;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Seconds,
    Focus,
    Rest,
    Extend,
    NotifyPopup,
    NotifyFullscreen,
    Sound,
    Preview,
    Startup,
    Save,
    Cancel,
    Close,
    Less(Slider),
    More(Slider),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Slider {
    Focus,
    Rest,
    Extend,
}

impl Slider {
    fn y(self) -> i32 {
        match self {
            Self::Focus => 144,
            Self::Rest => 220,
            Self::Extend => 296,
        }
    }
}

const CLOSE: Box2 = Box2::new(359, 25, 31, 31);
const SAVE: Box2 = Box2::new(284, 542, 105, 34);
const CANCEL: Box2 = Box2::new(191, 542, 83, 34);
const NOTIFY_POPUP: Box2 = Box2::new(196, 372, 92, 28);
const NOTIFY_FULLSCREEN: Box2 = Box2::new(294, 372, 93, 28);
const PREVIEW: Box2 = Box2::new(98, 434, 55, 25);
const SECONDS: Box2 = Box2::new(342, 82, 45, 25);
const SOUND: Box2 = Box2::new(342, 434, 45, 25);
const STARTUP: Box2 = Box2::new(342, 490, 45, 25);

const ORDER: [Control; 11] = [
    Control::Seconds,
    Control::Focus,
    Control::Rest,
    Control::Extend,
    Control::NotifyPopup,
    Control::NotifyFullscreen,
    Control::Sound,
    Control::Preview,
    Control::Startup,
    Control::Cancel,
    Control::Save,
];

pub struct Panel {
    pub draft: Settings,
    pub startup: bool,
    pub initial_startup: bool,
    pub drag: Option<Slider>,
    hover_close: bool,
    selected: Option<usize>,
    layer: Layer,
    title: Font,
    label: Font,
    small: Font,
}

impl Panel {
    pub fn new(dpi: u32, draft: Settings, startup: bool) -> io::Result<Self> {
        Ok(Self {
            draft,
            startup,
            initial_startup: startup,
            drag: None,
            hover_close: false,
            selected: None,
            layer: Layer::new(dpi, HEIGHT, false)?,
            title: Font::for_layer(dpi, 22, FW_BOLD)?,
            label: Font::for_layer(dpi, 16, FW_SEMIBOLD)?,
            small: Font::for_layer(dpi, 12, FW_NORMAL)?,
        })
    }

    pub fn set_dpi(&mut self, dpi: u32) -> io::Result<()> {
        if self.layer.dpi != dpi {
            let replacement = Self::new(dpi, self.draft, self.startup)?;
            self.layer = replacement.layer;
            self.title = replacement.title;
            self.label = replacement.label;
            self.small = replacement.small;
        }
        Ok(())
    }

    pub fn control_at(&self, point: POINT) -> Option<Control> {
        [
            (CLOSE, Control::Close),
            (SAVE, Control::Save),
            (CANCEL, Control::Cancel),
            (NOTIFY_POPUP, Control::NotifyPopup),
            (NOTIFY_FULLSCREEN, Control::NotifyFullscreen),
            (PREVIEW, Control::Preview),
            (Box2::new(33, 78, 354, 38), Control::Seconds),
            (Box2::new(169, 429, 218, 37), Control::Sound),
            (Box2::new(33, 485, 354, 35), Control::Startup),
        ]
        .into_iter()
        .chain(
            [Slider::Focus, Slider::Rest, Slider::Extend]
                .into_iter()
                .flat_map(|slider| {
                    let y = slider.y() + 40;
                    let control = match slider {
                        Slider::Focus => Control::Focus,
                        Slider::Rest => Control::Rest,
                        Slider::Extend => Control::Extend,
                    };
                    [
                        (Box2::new(32, y - 9, 28, 28), Control::Less(slider)),
                        (Box2::new(65, y - 11, 292, 33), control),
                        (Box2::new(361, y - 9, 28, 28), Control::More(slider)),
                    ]
                }),
        )
        .find_map(|(bounds, control)| {
            bounds
                .contains(point.x, point.y, self.layer.dpi)
                .then_some(control)
        })
    }

    pub fn set_hover(&mut self, point: POINT) -> bool {
        let next = self.drag.is_none() && self.control_at(point) == Some(Control::Close);
        if next != self.hover_close {
            self.hover_close = next;
            true
        } else {
            false
        }
    }

    pub fn clear_hover(&mut self) -> bool {
        if self.hover_close {
            self.hover_close = false;
            true
        } else {
            false
        }
    }

    pub fn focus_next(&mut self, backwards: bool) {
        let count = ORDER.len();
        self.selected = Some(match self.selected {
            None if backwards => count - 1,
            None => 0,
            Some(index) if backwards => (index + count - 1) % count,
            Some(index) => (index + 1) % count,
        });
    }

    pub fn selected(&self) -> Option<Control> {
        self.selected.map(|index| ORDER[index])
    }

    pub fn select(&mut self, control: Control) {
        self.selected = ORDER.iter().position(|&entry| entry == control);
    }

    pub fn slide(&mut self, slider: Slider, x: i32) {
        let start = scale(SLIDER_X, self.layer.dpi);
        let end = scale(SLIDER_X + SLIDER_WIDTH, self.layer.dpi);
        *self.value_mut(slider) = slider_value(x, start, end);
    }

    pub fn adjust(&mut self, slider: Slider, delta: i32) {
        let value = self.value_mut(slider);
        let minutes = (*value / SECONDS_PER_MINUTE) as i32 + delta;
        *value = minutes.clamp(1, MAX_MINUTES as i32) as u32 * SECONDS_PER_MINUTE;
    }

    pub fn key_adjust(&mut self, key: u16) -> bool {
        if matches!(
            self.selected(),
            Some(Control::NotifyPopup | Control::NotifyFullscreen)
        ) {
            if matches!(key, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) {
                self.draft.notify_style = match self.draft.notify_style {
                    NotifyStyle::Popup => NotifyStyle::Fullscreen,
                    NotifyStyle::Fullscreen => NotifyStyle::Popup,
                };
                return true;
            }
            return false;
        }
        let slider = match self.selected() {
            Some(Control::Focus) => Slider::Focus,
            Some(Control::Rest) => Slider::Rest,
            Some(Control::Extend) => Slider::Extend,
            _ => return false,
        };
        match key {
            VK_LEFT | VK_DOWN => self.adjust(slider, -1),
            VK_RIGHT | VK_UP => self.adjust(slider, 1),
            VK_HOME => *self.value_mut(slider) = SECONDS_PER_MINUTE,
            VK_END => *self.value_mut(slider) = MAX_SECONDS,
            _ => return false,
        }
        true
    }

    fn value_mut(&mut self, slider: Slider) -> &mut u32 {
        match slider {
            Slider::Focus => &mut self.draft.focus,
            Slider::Rest => &mut self.draft.rest,
            Slider::Extend => &mut self.draft.extend,
        }
    }

    pub fn draw(&mut self, hwnd: HWND) -> io::Result<()> {
        self.layer.reset();
        self.layer.paint_box(Box2::new(32, 67, 358, 1), OFF);
        self.layer.paint_box(Box2::new(32, 528, 358, 1), OFF);
        let close_fill = if self.hover_close {
            mix(BUTTON, WHITE, 0.14)
        } else {
            BUTTON
        };
        self.layer.paint_box(CLOSE, close_fill);
        self.layer.paint_box(CANCEL, BUTTON);
        self.layer.paint_box(SAVE, MINT);
        self.layer.paint_box(PREVIEW, BUTTON);
        let popup_active = self.draft.notify_style == NotifyStyle::Popup;
        self.layer
            .paint_box(NOTIFY_POPUP, if popup_active { MINT } else { BUTTON });
        self.layer
            .paint_box(NOTIFY_FULLSCREEN, if popup_active { BUTTON } else { MINT });

        let toggles = [
            (
                Control::Seconds,
                SECONDS,
                self.draft.seconds,
                "显示秒钟",
                32,
            ),
            (Control::Sound, SOUND, self.draft.sound, "提示音", 32),
            (Control::Startup, STARTUP, self.startup, "开机自启动", 32),
        ];
        for (_, bounds, on, _, _) in toggles {
            self.layer.paint_box(bounds, if on { MINT } else { OFF });
            self.layer.paint_box(
                Box2::new(bounds.x + if on { 22 } else { 4 }, bounds.y + 3, 19, 19),
                WHITE,
            );
        }

        let sliders = [
            (Control::Focus, Slider::Focus, "专注时间", self.draft.focus),
            (Control::Rest, Slider::Rest, "休息时间", self.draft.rest),
            (
                Control::Extend,
                Slider::Extend,
                "再专注时间",
                self.draft.extend,
            ),
        ];
        for (_, slider, _, seconds) in sliders {
            let y = slider.y() + 40;
            let minutes = seconds / SECONDS_PER_MINUTE;
            let fill = (SLIDER_WIDTH as u32 * (minutes - 1) / (MAX_MINUTES - 1)) as i32;
            self.layer
                .paint_box(Box2::new(SLIDER_X, y + 2, SLIDER_WIDTH, 6), OFF);
            if fill > 0 {
                self.layer
                    .paint_box(Box2::new(SLIDER_X, y + 2, fill, 6), MINT);
            }
            self.layer
                .paint_box(Box2::new(SLIDER_X + fill - 8, y - 3, 16, 16), WHITE);
            self.layer.paint_box(Box2::new(32, y - 9, 28, 28), BUTTON);
            self.layer.paint_box(Box2::new(361, y - 9, 28, 28), BUTTON);
        }

        self.layer
            .text(&self.title, 32, 28, &Text::from("时钟与提醒设置"), WHITE)?;
        self.layer.text(
            &self.small,
            32,
            109,
            &Text::from("关闭后只显示小时和分钟"),
            MUTED,
        )?;
        let notify_tint = if matches!(
            self.selected(),
            Some(Control::NotifyPopup | Control::NotifyFullscreen)
        ) {
            MINT
        } else {
            WHITE
        };
        self.layer
            .text(&self.label, 32, 376, &Text::from("通知样式"), notify_tint)?;
        self.layer.text(
            &self.small,
            32,
            405,
            &Text::from("专注到期时显示右下角弹窗或全屏遮罩"),
            MUTED,
        )?;
        self.layer.text(
            &self.small,
            32,
            461,
            &Text::from("专注到期或休息结束时播放"),
            MUTED,
        )?;
        for (control, bounds, _, title, x) in toggles {
            let tint = if self.selected() == Some(control) {
                MINT
            } else {
                WHITE
            };
            self.layer
                .text(&self.label, x, bounds.y - 2, &Text::from(title), tint)?;
        }
        for (control, slider, name, seconds) in sliders {
            let y = slider.y();
            let tint = if self.selected() == Some(control) {
                MINT
            } else {
                WHITE
            };
            let duration = Text::format(format_args!("{} 分钟", seconds / SECONDS_PER_MINUTE));
            self.layer.aligned_text(
                Box2::new(32, y, 160, 23),
                &Text::from(name),
                tint,
                DT_LEFT,
                &self.label,
            )?;
            self.layer.aligned_text(
                Box2::new(265, y, 123, 23),
                &duration,
                MINT,
                DT_RIGHT,
                &self.label,
            )?;
            self.layer.aligned_text(
                Box2::new(32, y + 31, 28, 28),
                &Text::from("−"),
                WHITE,
                DT_CENTER,
                &self.label,
            )?;
            self.layer.aligned_text(
                Box2::new(361, y + 31, 28, 28),
                &Text::from("+"),
                WHITE,
                DT_CENTER,
                &self.label,
            )?;
        }
        for (control, bounds, title, tint) in [
            (Control::Close, CLOSE, "×", WHITE),
            (Control::Save, SAVE, "保存", INK),
            (Control::Cancel, CANCEL, "取消", WHITE),
            (Control::Preview, PREVIEW, "试听", WHITE),
            (
                Control::NotifyPopup,
                NOTIFY_POPUP,
                "右下角弹窗",
                if popup_active { INK } else { WHITE },
            ),
            (
                Control::NotifyFullscreen,
                NOTIFY_FULLSCREEN,
                "全屏提醒",
                if popup_active { WHITE } else { INK },
            ),
        ] {
            let caption = if self.selected() == Some(control)
                && control != Control::Save
                && !((control == Control::NotifyPopup && popup_active)
                    || (control == Control::NotifyFullscreen && !popup_active))
            {
                MINT
            } else {
                tint
            };
            self.layer
                .aligned_text(bounds, &Text::from(title), caption, DT_CENTER, &self.small)?;
        }
        self.layer.present(hwnd)
    }
}

fn slider_value(x: i32, start: i32, end: i32) -> u32 {
    let width = (end - start).max(1);
    let offset = (x - start).clamp(0, width);
    let minutes =
        1 + ((offset as u64 * u64::from(MAX_MINUTES - 1) + width as u64 / 2) / width as u64) as u32;
    minutes * SECONDS_PER_MINUTE
}

#[cfg(test)]
#[test]
fn slider_clamps_to_endpoints_and_uses_whole_minutes() {
    assert_eq!(slider_value(-50, 60, 340), SECONDS_PER_MINUTE);
    assert_eq!(slider_value(400, 60, 340), MAX_SECONDS);
    let middle = slider_value(199, 60, 340);
    assert_eq!(middle, 90 * SECONDS_PER_MINUTE);
    for x in 60..=340 {
        assert_eq!(slider_value(x, 60, 340) % SECONDS_PER_MINUTE, 0);
    }
}

#[cfg(test)]
#[test]
fn close_button_hover_tracks_enter_leave_and_ignores_slider_drag() {
    let mut panel = Panel::new(96, Settings::default(), false).unwrap();
    assert!(!panel.hover_close);

    assert!(panel.set_hover(POINT { x: 370, y: 40 }));
    assert!(panel.hover_close);
    assert!(!panel.set_hover(POINT { x: 375, y: 42 }));

    assert!(panel.set_hover(POINT { x: 100, y: 100 }));
    assert!(!panel.hover_close);

    panel.drag = Some(Slider::Focus);
    assert!(!panel.set_hover(POINT { x: 370, y: 40 }));
    assert!(!panel.hover_close);
}
