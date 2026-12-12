use std::cell::{Cell, RefCell};
use std::io;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SYSTEMTIME, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTimePrecise;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_F10, VK_F11, VK_RETURN,
    VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

use crate::flip::{self, Face, FlipTracker, FullClock};
use crate::glass::{self, Control, Glass};
use crate::reminder::{MAX_SECONDS, Phase, Reminder, Session};
use crate::settings::{self, Settings};
use crate::settings_panel::{self, Control as SettingControl, Panel, Slider};

const CLASS: *const u16 = w!("LoopExit.Clock.Widget");
const TITLE: *const u16 = w!("LoopExit 桌面时钟");
const TIMER: usize = 1;
const TRAY_EVENT: u32 = WM_APP + 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const DPI_REFRESH: u32 = WM_APP + 2;
const START_OR_PAUSE: usize = 1;
const RESTART: usize = 2;
const PIN: usize = 3;
const VISIBILITY: usize = 4;
const QUIT: usize = 5;
const SETTINGS: usize = 6;
const FULLSCREEN: usize = 7;
const SWITCH_SESSION: usize = 8;

pub fn run() -> io::Result<()> {
    let mut settings = Settings::load();
    if let Some(minutes) = start_minutes()? {
        settings.focus = minutes * 60;
    }
    if unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } == 0 {
        return Err(io::Error::last_os_error());
    }

    let instance = unsafe { GetModuleHandleW(null()) };
    if instance.is_null() {
        return Err(io::Error::last_os_error());
    }
    let icon: HICON = unsafe {
        LoadImageW(
            instance,
            w!("APP_ICON"),
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        ) as _
    };
    let cursor = unsafe { LoadCursorW(null_mut(), IDC_ARROW) };
    let hand = unsafe { LoadCursorW(null_mut(), IDC_HAND) };
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    if icon.is_null() || cursor.is_null() || hand.is_null() || taskbar_created == 0 {
        return Err(io::Error::last_os_error());
    }
    let app = App {
        reminder: Cell::new(Reminder::idle(settings.focus, Session::Focus)),
        settings: Cell::new(settings),
        fullscreen: Cell::new(None),
        panel: RefCell::new(None),
        panel_return: Cell::new(None),
        full_clock: RefCell::new(None),
        glass: RefCell::new(None),
        clock: RefCell::new(FlipTracker::new()),
        icon,
        hand,
        taskbar_created,
        tray_added: Cell::new(false),
        pinned: Cell::new(true),
        ready: Cell::new(false),
        error: Cell::new(None),
    };
    let class = WindowClass::register(instance, icon, cursor)?;
    // The window is destroyed before app leaves scope, so the stored shared pointer stays valid.
    let window = Window::create(&app, class.0)?;
    let hwnd = window.0;
    app.add_tray(hwnd);
    app.refresh(hwnd, true)?;
    app.ready.set(true);
    unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };

    let mut message = MSG::default();
    loop {
        if app.animating(hwnd) {
            while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                if message.message == WM_QUIT {
                    return app.error.take().map_or(Ok(()), Err);
                }
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            if app.animating(hwnd) {
                if unsafe { DwmFlush() } != 0 {
                    std::thread::sleep(Duration::from_millis(16));
                }
                app.refresh(hwnd, false)?;
            }
        } else {
            match unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } {
                -1 => return Err(io::Error::last_os_error()),
                0 => return app.error.take().map_or(Ok(()), Err),
                _ => unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                },
            }
        }
    }
}

fn start_minutes() -> io::Result<Option<u32>> {
    let mut args = std::env::args_os().skip(1);
    let Some(first) = args.next() else {
        return Ok(None);
    };
    if first == "--minutes"
        && let Some(value) = args.next()
        && let Some(minutes) = value.to_str().and_then(|text| text.parse::<u32>().ok())
        && (1..=MAX_SECONDS / 60).contains(&minutes)
        && args.next().is_none()
    {
        return Ok(Some(minutes));
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "用法：loopexit-clock.exe [--minutes 1–180]",
    ))
}

pub fn show_error(message: &str) {
    let message: Vec<u16> = message.encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(null_mut(), message.as_ptr(), TITLE, MB_OK | MB_ICONERROR) };
}

fn awake_ms() -> u64 {
    let mut ticks = 0;
    unsafe { QueryUnbiasedInterruptTimePrecise(&mut ticks) };
    ticks / 10_000
}

fn visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd) != 0 }
}

fn apply_timer_command(
    mut timer: Reminder,
    was_due: bool,
    command: usize,
    settings: Settings,
    now: u64,
) -> Option<Reminder> {
    match command {
        RESTART if !timer.waiting_for_focus() => {
            timer = Reminder::new(settings.focus, Session::Focus, now);
        }
        SWITCH_SESSION if timer.session == Session::Focus && timer.phase != Phase::Idle => {
            timer = Reminder::new(settings.rest, Session::Rest, now);
        }
        SWITCH_SESSION if timer.session == Session::Rest && !timer.rest_finished() => {
            timer.phase = Phase::Due
        }
        START_OR_PAUSE if was_due => {
            timer = match timer.session {
                Session::Focus => Reminder::new(settings.rest, Session::Rest, now),
                Session::Rest => Reminder::new(settings.focus, Session::Focus, now),
            };
        }
        START_OR_PAUSE if timer.session == Session::Focus && timer.phase != Phase::Due => {
            timer.toggle(now);
        }
        _ => return None,
    }
    Some(timer)
}

struct App {
    reminder: Cell<Reminder>,
    settings: Cell<Settings>,
    fullscreen: Cell<Option<RECT>>,
    panel: RefCell<Option<Panel>>,
    panel_return: Cell<Option<RECT>>,
    full_clock: RefCell<Option<FullClock>>,
    glass: RefCell<Option<Glass>>,
    clock: RefCell<FlipTracker>,
    icon: HICON,
    hand: HCURSOR,
    taskbar_created: u32,
    tray_added: Cell<bool>,
    pinned: Cell<bool>,
    ready: Cell<bool>,
    error: Cell<Option<io::Error>>,
}

impl App {
    fn animating(&self, hwnd: HWND) -> bool {
        if !self.ready.get() || !visible(hwnd) || self.panel_return.get().is_some() {
            return false;
        }
        let face = self.face();
        self.clock.borrow().needs_vsync(face.local, face.seconds)
    }

    fn refresh(&self, hwnd: HWND, draw: bool) -> io::Result<()> {
        let now = awake_ms();
        let reminder = self.update_reminder(hwnd, now);
        let draw = draw || visible(hwnd);
        let mut clock_delay = None;
        if draw {
            let face = self.face();
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            if dpi == 0 {
                return Err(io::Error::last_os_error());
            }
            if self.panel_return.get().is_some() {
                self.draw_panel(hwnd, dpi)?;
            } else if self.fullscreen.get().is_some() {
                let flips =
                    self.clock
                        .borrow_mut()
                        .sample(face.local, face.seconds, Instant::now());
                clock_delay = Some(self.clock.borrow().next_delay(face.local, face.seconds));
                let mut client = RECT::default();
                glass::ok(unsafe { GetClientRect(hwnd, &mut client) })?;
                let dirty = if let Ok(mut full) = self.full_clock.try_borrow_mut()
                    && let Some(full) = prepare_full(hwnd, &mut full, client, dpi, face.seconds)?
                {
                    full.invalidate(hwnd, client, flips, reminder, now)
                } else {
                    false
                };
                if dirty {
                    unsafe { UpdateWindow(hwnd) };
                }
            } else if let Ok(mut surface) = self.glass.try_borrow_mut() {
                let flips =
                    self.clock
                        .borrow_mut()
                        .sample(face.local, face.seconds, Instant::now());
                clock_delay = Some(self.clock.borrow().next_delay(face.local, face.seconds));
                // Synchronous window messages can reenter while presenting the surface.
                if surface.as_ref().is_none_or(|glass| glass.dpi != dpi) {
                    *surface = Some(Glass::new(dpi)?);
                }
                if let Some(glass) = surface.as_mut() {
                    glass.draw(hwnd, face, flips, reminder, now, self.pinned.get(), draw)?;
                }
            }
        }

        let deadline_delay = match reminder.phase {
            Phase::Running { deadline_ms } => Some(deadline_ms.saturating_sub(awake_ms()) as u32),
            _ => None,
        };
        let delay = clock_delay.into_iter().chain(deadline_delay).min();
        unsafe {
            if let Some(delay) = delay {
                if SetTimer(hwnd, TIMER, delay, None) == 0 {
                    return Err(io::Error::last_os_error());
                }
            } else {
                KillTimer(hwnd, TIMER);
            }
        }
        Ok(())
    }

    fn face(&self) -> Face {
        let mut local = SYSTEMTIME::default();
        unsafe { GetLocalTime(&mut local) };
        Face {
            local,
            seconds: self.settings.get().seconds,
        }
    }

    fn update_reminder(&self, hwnd: HWND, now: u64) -> Reminder {
        let mut timer = self.reminder.get();
        if timer.update(now) {
            self.reminder.set(timer);
            if !self.notify(hwnd, Some(timer.session)) && !visible(hwnd) {
                unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            }
        }
        timer
    }

    fn fullscreen(&self, hwnd: HWND) -> io::Result<()> {
        if self.panel_return.get().is_some() {
            return Ok(());
        }
        let previous = self.fullscreen.get();
        let mut window = RECT::default();
        glass::ok(unsafe { GetWindowRect(hwnd, &mut window) })?;
        let bounds = if let Some(rect) = previous {
            rect
        } else {
            let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            glass::ok(unsafe { GetMonitorInfoW(monitor, &mut info) })?;
            info.rcMonitor
        };
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
        let (updated_style, z_order) = if previous.is_none() {
            self.fullscreen.set(Some(window));
            (style & !(WS_EX_LAYERED as isize), HWND_TOPMOST)
        } else {
            self.fullscreen.set(None);
            let z = if self.pinned.get() {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            (style | WS_EX_LAYERED as isize, z)
        };
        if let Err(error) = set_window_mode(hwnd, updated_style, z_order, bounds) {
            self.fullscreen.set(previous);
            let old_z = if self.pinned.get() || previous.is_some() {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            let _ = set_window_mode(hwnd, style, old_z, window);
            return Err(error);
        }
        if previous.is_none() {
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
                InvalidateRect(hwnd, null(), 0);
            }
        } else {
            self.full_clock.borrow_mut().take();
        }
        if let Ok(mut glass) = self.glass.try_borrow_mut()
            && let Some(glass) = glass.as_mut()
        {
            glass.reset_cache();
        }
        self.refresh(hwnd, true)
    }

    fn edit_settings(&self, hwnd: HWND) -> io::Result<()> {
        if self.panel_return.get().is_some() {
            return Ok(());
        }
        if self.fullscreen.get().is_some() {
            self.fullscreen(hwnd)?;
        }
        if let Ok(mut glass) = self.glass.try_borrow_mut()
            && let Some(glass) = glass.as_mut()
        {
            glass.reset_cache();
        }

        let mut rect = RECT::default();
        glass::ok(unsafe { GetWindowRect(hwnd, &mut rect) })?;
        self.panel_return.set(Some(rect));
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if let Err(error) = self.draw_panel(hwnd, dpi) {
            self.panel_return.set(None);
            self.panel.borrow_mut().take();
            return Err(error);
        }
        self.show(hwnd)
    }

    fn draw_panel(&self, hwnd: HWND, dpi: u32) -> io::Result<()> {
        let Ok(mut panel) = self.panel.try_borrow_mut() else {
            return Ok(());
        };
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        glass::ok(unsafe { GetMonitorInfoW(monitor, &mut info) })?;
        let work = info.rcWork;
        let max_dpi = ((work.bottom - work.top) * 96 / settings_panel::HEIGHT)
            .min((work.right - work.left) * 96 / glass::WIDTH)
            .max(1) as u32;
        let dpi = dpi.min(max_dpi);
        let Some(original) = self.panel_return.get() else {
            return Ok(());
        };
        let width = glass::scale(glass::WIDTH, dpi);
        let height = glass::scale(settings_panel::HEIGHT, dpi);
        let x = original
            .left
            .clamp(work.left, (work.right - width).max(work.left));
        let y = original
            .top
            .clamp(work.top, (work.bottom - height).max(work.top));

        if panel.is_none() {
            *panel = Some(Panel::new(
                dpi,
                self.settings.get(),
                settings::autostart()?,
            )?);
        }
        if let Some(panel) = panel.as_mut() {
            panel.set_dpi(dpi)?;
            let mut current = RECT::default();
            glass::ok(unsafe { GetWindowRect(hwnd, &mut current) })?;
            if current.left != x || current.top != y {
                glass::ok(unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                })?;
            }
            panel.draw(hwnd)?;
        }
        Ok(())
    }

    fn finish_panel(&self, hwnd: HWND, save: bool) -> io::Result<()> {
        if save {
            let change = self
                .panel
                .borrow()
                .as_ref()
                .map(|p| (p.draft, p.startup, p.initial_startup));
            if let Some((updated, startup, original_startup)) = change {
                if let Err(error) = settings::save(updated, startup, original_startup) {
                    show_error(&error.to_string());
                    return Ok(());
                }
                let previous = self.settings.replace(updated);
                let now = awake_ms();
                let timer = self.update_reminder(hwnd, now);
                let (before, after) = if timer.session == Session::Rest {
                    (previous.rest, updated.rest)
                } else {
                    (previous.focus, updated.focus)
                };
                if before != after && timer.phase != Phase::Due {
                    let replacement = if timer.phase == Phase::Idle {
                        Reminder::idle(after, timer.session)
                    } else {
                        let mut replacement = Reminder::new(after, timer.session, now);
                        if matches!(timer.phase, Phase::Paused { .. }) {
                            replacement.toggle(now);
                        }
                        replacement
                    };
                    self.reminder.set(replacement);
                }
            }
        }
        if let Some(rect) = self.panel_return.take() {
            self.panel.borrow_mut().take();
            unsafe { ReleaseCapture() };
            glass::ok(unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            })?;
        }
        self.refresh(hwnd, true)
    }

    fn panel_command(&self, hwnd: HWND, control: SettingControl) -> io::Result<()> {
        match control {
            SettingControl::Save => return self.finish_panel(hwnd, true),
            SettingControl::Cancel | SettingControl::Close => {
                return self.finish_panel(hwnd, false);
            }
            _ => {}
        }
        if let Some(panel) = self.panel.borrow_mut().as_mut() {
            panel.select(control);
            match control {
                SettingControl::Seconds => panel.draft.seconds = !panel.draft.seconds,
                SettingControl::Sound => panel.draft.sound = !panel.draft.sound,
                SettingControl::Startup => panel.startup = !panel.startup,
                SettingControl::Preview => {
                    unsafe { MessageBeep(MB_ICONINFORMATION) };
                }
                SettingControl::Less(slider) => panel.adjust(slider, -1),
                SettingControl::More(slider) => panel.adjust(slider, 1),
                _ => {}
            }
        }
        self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })
    }

    fn panel_input(
        &self,
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> io::Result<Option<LRESULT>> {
        match message {
            WM_NCHITTEST => return Ok(Some(HTCLIENT as LRESULT)),
            WM_CONTEXTMENU => return Ok(Some(0)),
            WM_CAPTURECHANGED => {
                if let Ok(mut panel) = self.panel.try_borrow_mut()
                    && let Some(panel) = panel.as_mut()
                {
                    panel.drag = None;
                }
                return Ok(Some(0));
            }
            WM_KEYDOWN if wparam as u16 == VK_ESCAPE => self.finish_panel(hwnd, false)?,
            WM_KEYDOWN if wparam as u16 == VK_RETURN => self.finish_panel(hwnd, true)?,
            WM_KEYDOWN if wparam as u16 == VK_SPACE => {
                let selected = self.panel.borrow().as_ref().and_then(Panel::selected);
                if let Some(control) = selected {
                    self.panel_command(hwnd, control)?;
                }
                return Ok(Some(0));
            }
            WM_KEYDOWN => {
                let mut guard = self.panel.borrow_mut();
                let Some(panel) = guard.as_mut() else {
                    return Ok(Some(0));
                };
                let key = wparam as u16;
                if key == VK_TAB {
                    panel.focus_next(unsafe { GetKeyState(VK_SHIFT as i32) } < 0);
                } else if !panel.key_adjust(key) {
                    return Ok(Some(0));
                }
            }
            WM_LBUTTONDOWN => {
                let point = point_from(lparam);
                let mut capture = false;
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    let slider = match panel.control_at(point) {
                        Some(SettingControl::Focus) => Some(Slider::Focus),
                        Some(SettingControl::Rest) => Some(Slider::Rest),
                        _ => None,
                    };
                    if let Some(slider) = slider {
                        panel.drag = Some(slider);
                        panel.slide(slider, point.x);
                        capture = true;
                    }
                }
                if !capture {
                    return Ok(Some(0));
                }
                unsafe { SetCapture(hwnd) };
            }
            WM_MOUSEMOVE | WM_LBUTTONUP => {
                let point = point_from(lparam);
                let mut dragging = false;
                let mut control = None;
                if let Some(panel) = self.panel.borrow_mut().as_mut() {
                    if let Some(slider) = panel.drag {
                        panel.slide(slider, point.x);
                        dragging = true;
                        if message == WM_LBUTTONUP {
                            panel.drag = None;
                        }
                    } else if message == WM_LBUTTONUP {
                        control = panel.control_at(point);
                    }
                }
                if let Some(control) = control {
                    self.panel_command(hwnd, control)?;
                    return Ok(Some(0));
                }
                if !dragging {
                    return Ok(Some(0));
                }
                if message == WM_LBUTTONUP {
                    unsafe { ReleaseCapture() };
                }
            }
            _ => return Ok(None),
        }
        self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })?;
        Ok(Some(0))
    }

    fn tray_data(&self, hwnd: HWND) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        }
    }

    fn add_tray(&self, hwnd: HWND) -> bool {
        let mut data = self.tray_data(hwnd);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = TRAY_EVENT;
        data.hIcon = self.icon;
        copy_string(&mut data.szTip, "LoopExit · 桌面时钟");
        let mut added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) != 0 };
        if added {
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) } == 0 {
                unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
                added = false;
            }
        }
        self.tray_added.set(added);
        added
    }

    fn notify(&self, hwnd: HWND, session: Option<Session>) -> bool {
        if session.is_some() && self.settings.get().sound {
            unsafe { MessageBeep(MB_ICONINFORMATION) };
        }
        if !self.tray_added.get() {
            return false;
        }
        let mut data = self.tray_data(hwnd);
        data.uFlags = NIF_INFO;
        if let Some(session) = session {
            let (title, body) = match session {
                Session::Focus => (
                    "起来活动一下",
                    "专注时间到了。起身后，点击「我已起身」开始休息。",
                ),
                Session::Rest => ("休息结束", "点击「开始专注」开始下一轮倒计时。"),
            };
            copy_string(&mut data.szInfoTitle, title);
            copy_string(&mut data.szInfo, body);
            data.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME;
        }
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 }
    }

    fn destroy(&self, hwnd: HWND) {
        self.ready.set(false);
        unsafe {
            KillTimer(hwnd, TIMER);
            if self.tray_added.replace(false) {
                Shell_NotifyIconW(NIM_DELETE, &self.tray_data(hwnd));
            }
            PostQuitMessage(0);
        }
    }

    fn show(&self, hwnd: HWND) -> io::Result<()> {
        self.clock.borrow_mut().reset();
        self.refresh(hwnd, true)?;
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
        }
        Ok(())
    }

    fn command(&self, hwnd: HWND, command: usize) -> io::Result<()> {
        match command {
            0 => return self.refresh(hwnd, false),
            SETTINGS => return self.edit_settings(hwnd),
            FULLSCREEN => return self.fullscreen(hwnd),
            QUIT => {
                unsafe { DestroyWindow(hwnd) };
                return Ok(());
            }
            VISIBILITY if !visible(hwnd) => return self.show(hwnd),
            VISIBILITY if self.tray_added.get() || self.add_tray(hwnd) => {
                if self.fullscreen.get().is_some() {
                    self.fullscreen(hwnd)?;
                }
                unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            VISIBILITY => {
                unsafe {
                    MessageBoxW(
                        hwnd,
                        w!("通知区域暂不可用，时钟会保留在桌面上。"),
                        TITLE,
                        MB_OK | MB_ICONINFORMATION,
                    )
                };
            }
            PIN => {
                let pinned = !self.pinned.get();
                let position = if pinned || self.fullscreen.get().is_some() {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
                if unsafe {
                    SetWindowPos(
                        hwnd,
                        position,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                } == 0
                {
                    return Err(io::Error::last_os_error());
                }
                self.pinned.set(pinned);
            }
            START_OR_PAUSE | RESTART | SWITCH_SESSION => {
                let now = awake_ms();
                let was_due = self.reminder.get().phase == Phase::Due;
                let timer = self.update_reminder(hwnd, now);
                if let Some(timer) =
                    apply_timer_command(timer, was_due, command, self.settings.get(), now)
                {
                    self.reminder.set(timer);
                    if command != START_OR_PAUSE || was_due {
                        self.notify(hwnd, None);
                    }
                }
            }
            _ => {}
        }
        self.refresh(hwnd, false)
    }

    fn show_menu(&self, hwnd: HWND, point: POINT) -> io::Result<()> {
        let menu = Menu::new()?;
        let reminder = self.update_reminder(hwnd, awake_ms());
        if reminder.waiting_for_focus() {
            menu.add(MF_STRING, START_OR_PAUSE, w!("开始专注\t空格"))?;
        } else {
            if reminder.session == Session::Focus && reminder.phase != Phase::Due {
                let action = if matches!(reminder.phase, Phase::Paused { .. }) {
                    w!("继续专注\t空格")
                } else {
                    w!("暂停专注\t空格")
                };
                menu.add(MF_STRING, START_OR_PAUSE, action)?;
            }
            let session = if reminder.session == Session::Rest {
                w!("提前结束休息")
            } else {
                w!("我已起身")
            };
            menu.add(MF_STRING, SWITCH_SESSION, session)?;
            menu.add(MF_STRING, RESTART, w!("重置专注\tR"))?;
        }
        menu.add(MF_SEPARATOR, 0, null())?;
        menu.add(MF_STRING, SETTINGS, w!("设置"))?;
        let full = if self.fullscreen.get().is_some() {
            w!("退出全屏\tEsc")
        } else {
            w!("全屏\tF11")
        };
        menu.add(MF_STRING, FULLSCREEN, full)?;
        let pin = if self.pinned.get() {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        menu.add(MF_STRING | pin, PIN, w!("置顶\tP"))?;
        let visibility = if visible(hwnd) {
            w!("隐藏到通知区域")
        } else {
            w!("显示时钟")
        };
        menu.add(MF_STRING, VISIBILITY, visibility)?;
        menu.add(MF_STRING, QUIT, w!("退出\tAlt+F4"))?;
        let command = unsafe {
            SetForegroundWindow(hwnd);
            let command = TrackPopupMenu(
                menu.0,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                point.x,
                point.y,
                0,
                hwnd,
                null(),
            );
            // Lets the shell dismiss the next notification area menu normally.
            PostMessageW(hwnd, WM_NULL, 0, 0);
            command
        };
        self.command(hwnd, command as usize)
    }

    fn handle(
        &self,
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> io::Result<Option<LRESULT>> {
        if self.panel_return.get().is_some()
            && let Some(result) = self.panel_input(hwnd, message, wparam, lparam)?
        {
            return Ok(Some(result));
        }
        match message {
            WM_DESTROY => self.destroy(hwnd),
            _ if !self.ready.get() => return Ok(None),
            WM_TIMER if wparam == TIMER => self.refresh(hwnd, false)?,
            WM_TIMECHANGE => {
                self.clock.borrow_mut().reset();
                self.refresh(hwnd, false)?;
            }
            DPI_REFRESH => self.refresh(hwnd, false)?,
            WM_POWERBROADCAST
                if matches!(wparam as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) =>
            {
                self.clock.borrow_mut().reset();
                self.refresh(hwnd, false)?;
                return Ok(Some(1));
            }
            WM_ERASEBKGND if self.fullscreen.get().is_some() => return Ok(Some(1)),
            WM_DISPLAYCHANGE if self.fullscreen.get().is_some() => {
                let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                glass::ok(unsafe { GetMonitorInfoW(monitor, &mut info) })?;
                let rect = info.rcMonitor;
                glass::ok(unsafe {
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOACTIVATE,
                    )
                })?;
                self.refresh(hwnd, false)?;
            }
            WM_DPICHANGED
                if self.fullscreen.get().is_some() || self.panel_return.get().is_some() =>
            {
                unsafe { PostMessageW(hwnd, DPI_REFRESH, 0, 0) };
            }
            WM_DPICHANGED => unsafe {
                // The recommended rectangle is valid for this message only.
                let rect = &*(lparam as *const RECT);
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                PostMessageW(hwnd, DPI_REFRESH, 0, 0);
            },
            WM_PAINT if self.fullscreen.get().is_some() => {
                let mut client = RECT::default();
                glass::ok(unsafe { GetClientRect(hwnd, &mut client) })?;
                let mut paint = PAINTSTRUCT::default();
                let dc = unsafe { BeginPaint(hwnd, &mut paint) };
                let result = (|| {
                    if dc.is_null() {
                        return Err(io::Error::last_os_error());
                    }
                    let dpi = unsafe { GetDpiForWindow(hwnd) };
                    let face = self.face();
                    let flips =
                        self.clock
                            .borrow_mut()
                            .sample(face.local, face.seconds, Instant::now());
                    let mut full = self.full_clock.borrow_mut();
                    if let Some(full) = prepare_full(hwnd, &mut full, client, dpi, face.seconds)? {
                        full.draw(
                            dc,
                            client,
                            paint.rcPaint,
                            flips,
                            self.reminder.get(),
                            awake_ms(),
                        )?;
                    }
                    Ok(())
                })();
                unsafe { EndPaint(hwnd, &paint) };
                result?;
            }
            WM_LBUTTONDBLCLK if self.fullscreen.get().is_some() => {
                let mut client = RECT::default();
                glass::ok(unsafe { GetClientRect(hwnd, &mut client) })?;
                if flip::is_blank(
                    client,
                    self.settings.get().seconds,
                    point_from(lparam),
                    unsafe { GetDpiForWindow(hwnd) },
                ) {
                    self.fullscreen(hwnd)?;
                }
            }
            WM_NCHITTEST if self.fullscreen.get().is_some() => {
                return Ok(Some(HTCLIENT as LRESULT));
            }
            WM_NCHITTEST => {
                let mut client = point_from(lparam);
                unsafe { ScreenToClient(hwnd, &mut client) };
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let result =
                    if glass::control_at(client.x, client.y, dpi, self.reminder.get()).is_some() {
                        HTCLIENT
                    } else {
                        HTCAPTION
                    };
                return Ok(Some(result as LRESULT));
            }
            WM_SETCURSOR if self.fullscreen.get().is_none() && lparam as u16 == HTCLIENT as u16 => {
                unsafe { SetCursor(self.hand) };
                return Ok(Some(1));
            }
            WM_LBUTTONUP if self.fullscreen.get().is_none() => {
                let point = point_from(lparam);
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                match glass::control_at(point.x, point.y, dpi, self.reminder.get()) {
                    Some(Control::Toggle) => self.command(hwnd, START_OR_PAUSE)?,
                    Some(Control::Session) => self.command(hwnd, SWITCH_SESSION)?,
                    Some(Control::Pin) => self.command(hwnd, PIN)?,
                    Some(Control::Hide) => self.command(hwnd, VISIBILITY)?,
                    Some(Control::Settings) => self.command(hwnd, SETTINGS)?,
                    Some(Control::Fullscreen) => self.command(hwnd, FULLSCREEN)?,
                    None => {}
                }
            }
            WM_KEYDOWN if lparam & (1 << 30) == 0 => match wparam as u16 {
                VK_SPACE => self.command(hwnd, START_OR_PAUSE)?,
                VK_ESCAPE if self.fullscreen.get().is_some() => self.command(hwnd, FULLSCREEN)?,
                VK_ESCAPE => self.command(hwnd, VISIBILITY)?,
                VK_F11 => self.command(hwnd, FULLSCREEN)?,
                0x52 => self.command(hwnd, RESTART)?,
                0x50 => self.command(hwnd, PIN)?,
                VK_F10 => self.show_menu(hwnd, widget_menu_anchor(hwnd))?,
                _ => return Ok(None),
            },
            WM_CONTEXTMENU => {
                let mut point = point_from(lparam);
                if point.x == -1 && point.y == -1 {
                    point = widget_menu_anchor(hwnd);
                }
                self.show_menu(hwnd, point)?;
            }
            TRAY_EVENT => match u32::from(lparam as u16) {
                NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => self.show(hwnd)?,
                WM_CONTEXTMENU => self.show_menu(hwnd, point_from(wparam as LPARAM))?,
                _ => {}
            },
            _ if message == self.taskbar_created => {
                if !self.add_tray(hwnd) && !visible(hwnd) {
                    self.show(hwnd)?;
                }
            }
            _ => return Ok(None),
        }
        Ok(Some(0))
    }
}

fn prepare_full(
    hwnd: HWND,
    full: &mut Option<FullClock>,
    client: RECT,
    dpi: u32,
    seconds: bool,
) -> io::Result<Option<&mut FullClock>> {
    if client.right < 40 || client.bottom < 40 {
        return Ok(None);
    }
    if full
        .as_ref()
        .is_none_or(|clock| !clock.matches(client, dpi, seconds))
    {
        *full = Some(FullClock::new(client, dpi, seconds)?);
        unsafe { InvalidateRect(hwnd, null(), 0) };
    }
    Ok(full.as_mut())
}

fn set_window_mode(hwnd: HWND, style: isize, order: HWND, rect: RECT) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
    unsafe {
        SetLastError(0);
        if SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style) == 0 && GetLastError() != 0 {
            return Err(io::Error::last_os_error());
        }
        glass::ok(SetWindowPos(
            hwnd,
            order,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_FRAMECHANGED | SWP_NOACTIVATE,
        ))
    }
}

fn copy_string(target: &mut [u16], text: &str) {
    let count = target.len() - 1;
    for (slot, value) in target[..count].iter_mut().zip(text.encode_utf16()) {
        *slot = value;
    }
}

fn point_from(value: LPARAM) -> POINT {
    POINT {
        x: value as i16 as i32,
        y: (value >> 16) as i16 as i32,
    }
}

fn widget_menu_anchor(hwnd: HWND) -> POINT {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let mut point = POINT {
        x: glass::scale(31, dpi),
        y: glass::scale(56, dpi),
    };
    unsafe { ClientToScreen(hwnd, &mut point) };
    point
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

    let app = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const App).as_ref() };
    if let Some(app) = app {
        match app.handle(hwnd, message, wparam, lparam) {
            Ok(Some(result)) => return result,
            Ok(None) => {}
            Err(error) => {
                let first = app.error.take().unwrap_or(error);
                app.error.set(Some(first));
                unsafe { PostQuitMessage(1) };
                return 0;
            }
        }
    }

    if message == WM_NCDESTROY {
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

struct WindowClass(HINSTANCE);

impl WindowClass {
    fn register(instance: HINSTANCE, icon: HICON, cursor: HCURSOR) -> io::Result<Self> {
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            hIcon: icon,
            hCursor: cursor,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if unsafe { RegisterClassW(&class) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(instance))
        }
    }
}

impl Drop for WindowClass {
    fn drop(&mut self) {
        unsafe { UnregisterClassW(CLASS, self.0) };
    }
}

struct Window(HWND);

impl Window {
    fn create(app: &App, instance: HINSTANCE) -> io::Result<Self> {
        let dpi = unsafe { GetDpiForSystem() };
        let width = glass::scale(glass::WIDTH, dpi);
        let height = glass::scale(glass::HEIGHT, dpi);
        let mut work = RECT::default();
        if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        let margin = glass::scale(24, dpi);
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_APPWINDOW | WS_EX_TOPMOST,
                CLASS,
                TITLE,
                WS_POPUP,
                (work.right - width - margin).max(work.left),
                work.top + margin,
                width,
                height,
                null_mut(),
                null_mut(),
                instance,
                (app as *const App).cast(),
            )
        };
        if hwnd.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(hwnd))
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.0) != 0 {
                DestroyWindow(self.0);
            }
        }
    }
}

struct Menu(HMENU);

impl Menu {
    fn new() -> io::Result<Self> {
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(menu))
        }
    }

    fn add(&self, flags: MENU_ITEM_FLAGS, id: usize, label: *const u16) -> io::Result<()> {
        if unsafe { AppendMenuW(self.0, flags, id, label) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        unsafe { DestroyMenu(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_rest_waits_for_focus_to_start() {
        let settings = Settings::default();
        let mut timer = Reminder::new(60, Session::Rest, 0);
        assert!(timer.update(60_000));
        assert!(timer.rest_finished());
        assert!(apply_timer_command(timer, false, START_OR_PAUSE, settings, 60_000).is_none());
        assert!(apply_timer_command(timer, false, SWITCH_SESSION, settings, 60_000).is_none());

        let later = 120_000;
        assert!(!timer.update(later));
        assert_eq!(timer.remaining_ms(later), 0);
        assert!(apply_timer_command(timer, true, RESTART, settings, later).is_none());

        let focus = apply_timer_command(timer, true, START_OR_PAUSE, settings, later).unwrap();
        assert_eq!(focus.session, Session::Focus);
        assert_eq!(focus.remaining_ms(later), u64::from(settings.focus) * 1000);
        assert_eq!(focus.progress(later).0, 0);
    }

    #[test]
    fn ending_rest_early_waits_for_focus_to_start() {
        let settings = Settings::default();
        let timer = Reminder::new(60, Session::Rest, 0);
        let mut timer =
            apply_timer_command(timer, false, SWITCH_SESSION, settings, 10_000).unwrap();
        assert!(timer.rest_finished());
        assert!(!timer.update(60_000));
        assert_eq!(timer.remaining_ms(60_000), 0);
    }

    #[test]
    fn startup_idle_waits_for_focus_to_start() {
        let settings = Settings::default();
        let mut timer = Reminder::idle(settings.focus, Session::Focus);
        let later = 120_000;
        assert!(!timer.update(later));
        assert!(timer.waiting_for_focus());
        assert_eq!(timer.remaining_ms(later), u64::from(settings.focus) * 1000);
        assert_eq!(timer.progress(later).0, 0);
        assert!(apply_timer_command(timer, false, RESTART, settings, later).is_none());
        assert!(apply_timer_command(timer, false, SWITCH_SESSION, settings, later).is_none());

        let focus = apply_timer_command(timer, false, START_OR_PAUSE, settings, later).unwrap();
        assert_eq!(focus.session, Session::Focus);
        assert!(matches!(focus.phase, Phase::Running { .. }));
        assert_eq!(focus.remaining_ms(later), u64::from(settings.focus) * 1000);
        assert_eq!(focus.progress(later).0, 0);
    }
}
