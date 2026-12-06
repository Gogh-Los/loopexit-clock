use std::io;

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Gdi::{
    DT_CENTER, DT_LEFT, DT_RIGHT, FW_BOLD, FW_NORMAL, FW_SEMIBOLD,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_DOWN, VK_END, VK_HOME, VK_LEFT, VK_RIGHT, VK_UP,
};

use crate::glass::{Box2, Font, Layer, MINT, MUTED, Text, WHITE, scale};
use crate::reminder::MAX_SECONDS;
use crate::settings::Settings;

pub const HEIGHT: i32 = 492;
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
}

impl Slider {
    fn y(self) -> i32 {
        match self {
            Self::Focus => 159,
            Self::Rest => 242,
        }
    }
}

const CLOSE: Box2 = Box2::new(359, 25, 31, 31);
const SAVE: Box2 = Box2::new(284, 424, 105, 34);
const CANCEL: Box2 = Box2::new(191, 424, 83, 34);
const PREVIEW: Box2 = Box2::new(98, 324, 55, 25);
const SECONDS: Box2 = Box2::new(342, 83, 45, 25);
const SOUND: Box2 = Box2::new(342, 324, 45, 25);
const STARTUP: Box2 = Box2::new(342, 373, 45, 25);

const ORDER: [Control; 8] = [
    Control::Seconds,
    Control::Focus,
    Control::Rest,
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
            (PREVIEW, Control::Preview),
            (Box2::new(33, 79, 354, 38), Control::Seconds),
            (Box2::new(169, 319, 218, 37), Control::Sound),
            (Box2::new(33, 368, 354, 35), Control::Startup),
        ]
        .into_iter()
        .chain(
            [Slider::Focus, Slider::Rest]
                .into_iter()
                .flat_map(|slider| {
                    let y = slider.y() + 44;
                    let control = if slider == Slider::Focus {
                        Control::Focus
                    } else {
                        Control::Rest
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
        let slider = match self.selected() {
            Some(Control::Focus) => Slider::Focus,
            Some(Control::Rest) => Slider::Rest,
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
        }
    }

    pub fn draw(&mut self, hwnd: HWND) -> io::Result<()> {
        self.layer.reset();
        self.layer.paint_box(Box2::new(32, 67, 358, 1), OFF);
        self.layer.paint_box(Box2::new(32, 411, 358, 1), OFF);
        self.layer.paint_box(CLOSE, BUTTON);
        self.layer.paint_box(CANCEL, BUTTON);
        self.layer.paint_box(SAVE, MINT);
        self.layer.paint_box(PREVIEW, BUTTON);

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
        ];
        for (_, slider, _, seconds) in sliders {
            let y = slider.y() + 44;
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
            110,
            &Text::from("关闭后只显示小时和分钟"),
            MUTED,
        )?;
        self.layer.text(
            &self.small,
            32,
            349,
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
                Box2::new(32, y + 35, 28, 28),
                &Text::from("−"),
                WHITE,
                DT_CENTER,
                &self.label,
            )?;
            self.layer.aligned_text(
                Box2::new(361, y + 35, 28, 28),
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
        ] {
            let caption = if self.selected() == Some(control) && control != Control::Save {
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
