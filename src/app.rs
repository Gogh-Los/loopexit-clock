use std::cell::{Cell, RefCell};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
    POINT, RECT, RPC_E_CHANGED_MODE, SYSTEMTIME, SetLastError, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTimePrecise;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_F10, VK_F11, VK_RETURN,
    VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

use crate::alert::{self, AlertClass, AlertSpec, AlertWindow};
use crate::flip::{self, Face, FlipTracker, FullClock};
use crate::glass::{self, Control, Glass};
use crate::reminder::{MAX_SECONDS, Phase, Reminder, Session};
use crate::settings::{self, NotifyStyle, Settings};
use crate::settings_panel::{self, Control as SettingControl, Panel, Slider};
use crate::stats::{self, Date, StatsStore};
use crate::stats_panel::{self, Action as StatsAction, KeyOutcome, StatsPanel};

#[cfg(not(debug_assertions))]
const CLASS: *const u16 = w!("LoopExit.Clock.Widget");
#[cfg(not(debug_assertions))]
const TITLE: *const u16 = w!("LoopExit 桌面时钟");
#[cfg(not(debug_assertions))]
const INSTANCE_MUTEX: *const u16 = w!(r"Local\LoopExit.Clock.SingleInstance");
#[cfg(not(debug_assertions))]
const ACTIVATE_MESSAGE: *const u16 = w!("LoopExit.Clock.Activate");
#[cfg(not(debug_assertions))]
const TRAY_TIP: &str = "LoopExit · 桌面时钟";

#[cfg(debug_assertions)]
const CLASS: *const u16 = w!("LoopExit.Clock.Widget.Debug");
#[cfg(debug_assertions)]
const TITLE: *const u16 = w!("LoopExit 桌面时钟 (Debug)");
#[cfg(debug_assertions)]
const INSTANCE_MUTEX: *const u16 = w!(r"Local\LoopExit.Clock.SingleInstance.Debug");
#[cfg(debug_assertions)]
const ACTIVATE_MESSAGE: *const u16 = w!("LoopExit.Clock.Activate.Debug");
#[cfg(debug_assertions)]
const TRAY_TIP: &str = "LoopExit (Debug) · 桌面时钟";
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
const MINIMIZE: usize = 9;
const EXTEND: usize = 10;
const STATS: usize = 11;
const HIDE_HOLD_DELAY: Duration = Duration::from_millis(160);
const HIDE_HOLD_DURATION: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
enum HideHold {
    Pending { wait_ms: u32 },
    Progress(f32),
    Quit,
}

fn hide_hold_state(elapsed: Duration) -> HideHold {
    if elapsed >= HIDE_HOLD_DURATION {
        HideHold::Quit
    } else if elapsed < HIDE_HOLD_DELAY {
        HideHold::Pending {
            wait_ms: (HIDE_HOLD_DELAY - elapsed).as_millis().max(1) as u32,
        }
    } else {
        let progress = (elapsed - HIDE_HOLD_DELAY).as_secs_f32()
            / (HIDE_HOLD_DURATION - HIDE_HOLD_DELAY).as_secs_f32();
        HideHold::Progress(progress.clamp(0.0, 1.0))
    }
}

struct SingleInstance(HANDLE);

impl SingleInstance {
    fn acquire(name: *const u16) -> io::Result<Option<Self>> {
        unsafe { SetLastError(0) };
        let handle = unsafe { CreateMutexW(null(), 0, name) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn activate_existing_instance(activate_message: u32) {
    for attempt in 0..5 {
        let existing = unsafe { FindWindowW(CLASS, null()) };
        if !existing.is_null() {
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(existing, &mut pid);
                if pid != 0 {
                    AllowSetForegroundWindow(pid);
                }
                PostMessageW(existing, activate_message, 0, 0);
            }
            return;
        }
        if attempt < 4 {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn run() -> io::Result<()> {
    let mut settings = Settings::load();
    if let Some(minutes) = start_minutes()? {
        settings.focus = minutes * 60;
    }
    let activate_instance = unsafe { RegisterWindowMessageW(ACTIVATE_MESSAGE) };
    if activate_instance == 0 {
        return Err(io::Error::last_os_error());
    }
    let Some(_single_instance) = SingleInstance::acquire(INSTANCE_MUTEX)? else {
        activate_existing_instance(activate_instance);
        return Ok(());
    };
    #[cfg(debug_assertions)]
    let _debug_stats_dir = stats::DebugStatsDir::create_seeded()?;
    #[cfg(debug_assertions)]
    let stats_store = StatsStore::load_from(_debug_stats_dir.stats_path());
    #[cfg(not(debug_assertions))]
    let stats_store = StatsStore::load();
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
        alert: RefCell::new(None),
        stats: RefCell::new(stats_store),
        slack: Cell::new(SlackTracker::new(local_date())),
        instance,
        icon,
        arrow: cursor,
        hand,
        taskbar_created,
        activate_instance,
        tray_added: Cell::new(false),
        pinned: Cell::new(true),
        minimized: Cell::new(false),
        timer_suppressed: Cell::new(false),
        in_modal_loop: Cell::new(false),
        hide_hold: Cell::new(None),
        ignore_lbuttonup: Cell::new(false),
        ready: Cell::new(false),
        error: Cell::new(None),
    };
    let class = WindowClass::register(instance, icon, cursor)?;
    let _alert_class = AlertClass::register(instance, icon, cursor)?;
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
            if app.timer_suppressed.get() {
                app.refresh(hwnd, false)?;
                if app.animating(hwnd) {
                    continue;
                }
            }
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

fn reveal_in_explorer(path: &Path) -> Result<(), i32> {
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct PidlGuard(*mut ITEMIDLIST);
    impl Drop for PidlGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ILFree(self.0.cast()) };
            }
        }
    }

    let hr = unsafe {
        CoInitializeEx(
            null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        return Err(hr);
    }
    let _com = ComGuard(hr >= 0);

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let pidl = unsafe { ILCreateFromPathW(wide.as_ptr()) };
    if pidl.is_null() {
        return Err(-1);
    }
    let _pidl = PidlGuard(pidl);

    let open_hr = unsafe { SHOpenFolderAndSelectItems(pidl, 0, null(), 0) };
    if open_hr < 0 { Err(open_hr) } else { Ok(()) }
}

fn awake_ms() -> u64 {
    let mut ticks = 0;
    unsafe { QueryUnbiasedInterruptTimePrecise(&mut ticks) };
    ticks / 10_000
}

fn local_date() -> Date {
    let mut local = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut local) };
    Date::from_systemtime(local)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SlackTracker {
    date: Date,
    accumulated_ms: u64,
    active_since_ms: Option<u64>,
}

impl SlackTracker {
    fn new(date: Date) -> Self {
        Self {
            date,
            accumulated_ms: 0,
            active_since_ms: None,
        }
    }

    fn sync_date(&mut self, today: Date, now_ms: u64) {
        if self.date != today {
            self.date = today;
            self.accumulated_ms = 0;
            if self.active_since_ms.is_some() {
                self.active_since_ms = Some(now_ms);
            }
        }
    }

    fn start(&mut self, today: Date, now_ms: u64) {
        self.sync_date(today, now_ms);
        if self.active_since_ms.is_none() {
            self.active_since_ms = Some(now_ms);
        }
    }

    fn stop(&mut self, today: Date, now_ms: u64) {
        self.sync_date(today, now_ms);
        if let Some(started) = self.active_since_ms.take() {
            self.accumulated_ms = self.accumulated_ms.saturating_add(now_ms.saturating_sub(started));
        }
    }

    fn reset(&mut self, today: Date, now_ms: u64) {
        self.date = today;
        self.accumulated_ms = 0;
        if self.active_since_ms.is_some() {
            self.active_since_ms = Some(now_ms);
        }
    }

    fn current_ms(self, now_ms: u64) -> Option<u64> {
        self.active_since_ms.map(|started| now_ms.saturating_sub(started))
    }

    fn today_total_ms(self, now_ms: u64) -> u64 {
        self.accumulated_ms.saturating_add(self.current_ms(now_ms).unwrap_or(0))
    }
}

fn countdown_tick_ms(reminder: Reminder, slacking_ms: Option<u64>, now: u64) -> Option<u32> {
    let countdown = matches!(reminder.phase, Phase::Running { .. }).then(|| {
        let rem = reminder.remaining_ms(now);
        if rem == 0 {
            1
        } else {
            (((rem - 1) % 1000) + 1) as u32
        }
    });
    let slacking = slacking_ms.map(|elapsed| (1000 - (elapsed % 1000)) as u32);
    match (countdown, slacking) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 }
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
        EXTEND if timer.focus_due() => {
            timer = timer.extend_focus(settings.extend, now);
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

#[derive(Clone, Copy)]
enum PanelAnchor {
    Clamped(RECT),
    Moved,
}

enum ActivePanel {
    Settings(Panel),
    Stats(StatsPanel),
}

impl ActivePanel {
    fn logical_height(&self) -> i32 {
        match self {
            Self::Settings(_) => settings_panel::HEIGHT,
            Self::Stats(_) => stats_panel::HEIGHT,
        }
    }

    fn set_dpi(&mut self, dpi: u32) -> io::Result<()> {
        match self {
            Self::Settings(panel) => panel.set_dpi(dpi),
            Self::Stats(panel) => panel.set_dpi(dpi),
        }
    }

    fn clear_hover(&mut self) -> bool {
        match self {
            Self::Settings(panel) => panel.clear_hover(),
            Self::Stats(panel) => panel.clear_hover(),
        }
    }
}

struct App {
    reminder: Cell<Reminder>,
    settings: Cell<Settings>,
    fullscreen: Cell<Option<RECT>>,
    panel: RefCell<Option<ActivePanel>>,
    panel_return: Cell<Option<PanelAnchor>>,
    full_clock: RefCell<Option<FullClock>>,
    glass: RefCell<Option<Glass>>,
    clock: RefCell<FlipTracker>,
    alert: RefCell<Option<AlertWindow>>,
    stats: RefCell<StatsStore>,
    slack: Cell<SlackTracker>,
    instance: HINSTANCE,
    icon: HICON,
    arrow: HCURSOR,
    hand: HCURSOR,
    taskbar_created: u32,
    activate_instance: u32,
    tray_added: Cell<bool>,
    pinned: Cell<bool>,
    minimized: Cell<bool>,
    timer_suppressed: Cell<bool>,
    in_modal_loop: Cell<bool>,
    hide_hold: Cell<Option<Instant>>,
    ignore_lbuttonup: Cell<bool>,
    ready: Cell<bool>,
    error: Cell<Option<io::Error>>,
}

fn is_panel_owned_input(message: u32) -> bool {
    matches!(
        message,
        WM_LBUTTONDOWN
            | WM_LBUTTONDBLCLK
            | WM_LBUTTONUP
            | WM_MOUSEMOVE
            | WM_NCMOUSEMOVE
            | WM_RBUTTONDOWN
            | WM_NCRBUTTONUP
            | WM_CONTEXTMENU
            | WM_KEYDOWN
            | WM_CAPTURECHANGED
    )
}

impl App {
    fn animating(&self, hwnd: HWND) -> bool {
        if !self.ready.get() || !visible(hwnd) || self.panel_return.get().is_some() {
            return false;
        }
        if let Some(started) = self.hide_hold.get()
            && matches!(
                hide_hold_state(Instant::now().saturating_duration_since(started)),
                HideHold::Progress(_) | HideHold::Quit
            )
        {
            return true;
        }
        let face = self.face();
        self.clock
            .try_borrow()
            .is_ok_and(|clock| clock.needs_vsync(face.local, face.seconds))
    }

    fn cancel_hide_hold(&self, hwnd: HWND, release_capture: bool) -> io::Result<()> {
        if self.hide_hold.take().is_some() {
            if release_capture {
                unsafe { ReleaseCapture() };
            }
            self.refresh(hwnd, false)?;
        }
        Ok(())
    }

    fn restore_if_minimized(&self, hwnd: HWND) {
        if unsafe { IsIconic(hwnd) != 0 } {
            self.minimized.set(false);
            unsafe { ShowWindow(hwnd, SW_RESTORE) };
        }
    }

    fn refresh(&self, hwnd: HWND, force: bool) -> io::Result<()> {
        let (hide_progress, hold_delay) = match self.hide_hold.get() {
            Some(started) => {
                match hide_hold_state(Instant::now().saturating_duration_since(started)) {
                    HideHold::Quit => {
                        self.hide_hold.set(None);
                        unsafe {
                            ReleaseCapture();
                            DestroyWindow(hwnd);
                        }
                        return Ok(());
                    }
                    HideHold::Pending { wait_ms } => (None, Some(wait_ms)),
                    HideHold::Progress(progress) => (Some(progress), Some(32)),
                }
            }
            None => (None, None),
        };
        let now = awake_ms();
        let reminder = self.update_reminder(hwnd, now);
        let face = self.face();
        let today_date = Date::from_systemtime(face.local);
        let mut slack = self.slack.get();
        slack.sync_date(today_date, now);
        self.slack.set(slack);
        let settings = self.settings.get();
        let slacking_ms = slack.current_ms(now);
        let slack_today_secs = settings.supervise.then(|| slack.today_total_ms(now) / 1000);
        if let Ok(mut stats) = self.stats.try_borrow_mut() {
            let instant_now = Instant::now();
            stats.flush_if_dirty(instant_now);
            stats.reload_if_changed(instant_now);
        }
        let should_draw = force || visible(hwnd);
        let mut clock_delay = None;
        if should_draw {
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            if dpi == 0 {
                return Err(io::Error::last_os_error());
            }
            let tick_ms = countdown_tick_ms(reminder, slacking_ms, now);
            if self.panel_return.get().is_some() {
                self.draw_panel(hwnd, dpi)?;
            } else if self.fullscreen.get().is_some() {
                let flips = self
                    .clock
                    .try_borrow_mut()
                    .ok()
                    .map(|mut clock| clock.sample(face.local, face.seconds, Instant::now()));
                clock_delay = self
                    .clock
                    .try_borrow()
                    .ok()
                    .map(|clock| clock.next_delay(face.local, face.seconds, tick_ms));
                let mut client = RECT::default();
                glass::ok(unsafe { GetClientRect(hwnd, &mut client) })?;
                let dirty = if let Some(flips) = flips
                    && let Ok(mut full) = self.full_clock.try_borrow_mut()
                    && let Some(full) = prepare_full(hwnd, &mut full, client, dpi, face.seconds)?
                {
                    full.invalidate(
                        hwnd,
                        client,
                        flips,
                        reminder,
                        now,
                        settings.focus,
                        slacking_ms,
                    )
                } else {
                    false
                };
                if dirty {
                    unsafe { UpdateWindow(hwnd) };
                }
            } else if let Ok(mut surface) = self.glass.try_borrow_mut() {
                let flips = self
                    .clock
                    .try_borrow_mut()
                    .ok()
                    .map(|mut clock| clock.sample(face.local, face.seconds, Instant::now()));
                clock_delay = self
                    .clock
                    .try_borrow()
                    .ok()
                    .map(|clock| clock.next_delay(face.local, face.seconds, tick_ms));
                // Synchronous window messages can reenter while presenting the surface.
                if surface.as_ref().is_none_or(|glass| glass.dpi != dpi) {
                    *surface = Some(Glass::new(dpi)?);
                }
                if let Some(glass) = surface.as_mut()
                    && let Some(flips) = flips
                {
                    let today = self
                        .stats
                        .try_borrow()
                        .map(|stats| stats.today_summary(today_date))
                        .unwrap_or_default();
                    glass.draw(
                        hwnd,
                        face,
                        flips,
                        reminder,
                        now,
                        self.pinned.get(),
                        settings.focus,
                        settings.extend / 60,
                        today,
                        slacking_ms,
                        slack_today_secs,
                        hide_progress,
                        force,
                    )?;
                }
            }
        }

        if self.animating(hwnd) && !self.in_modal_loop.get() {
            if !self.timer_suppressed.replace(true) {
                unsafe { KillTimer(hwnd, TIMER) };
            }
        } else {
            self.timer_suppressed.set(false);
            let deadline_delay = match reminder.phase {
                Phase::Running { deadline_ms } => {
                    Some(deadline_ms.saturating_sub(awake_ms()) as u32)
                }
                _ => None,
            };
            let dirty_retry_delay = self
                .stats
                .try_borrow()
                .ok()
                .is_some_and(|stats| stats.is_dirty())
                .then_some(10_000u32);
            let delay = clock_delay
                .into_iter()
                .chain(deadline_delay)
                .chain(hold_delay)
                .chain(dirty_retry_delay)
                .min();
            unsafe {
                if let Some(delay) = delay {
                    if SetTimer(hwnd, TIMER, delay, None) == 0 {
                        return Err(io::Error::last_os_error());
                    }
                } else {
                    KillTimer(hwnd, TIMER);
                }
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

    fn today(&self) -> Date {
        Date::from_systemtime(self.face().local)
    }

    fn update_reminder(&self, hwnd: HWND, now: u64) -> Reminder {
        let mut timer = self.reminder.get();
        if timer.update(now) {
            self.reminder.set(timer);
            let today = self.today();
            let duration_min = timer.seconds / 60;
            match timer.session {
                Session::Focus if !timer.overclock => {
                    if let Ok(mut stats) = self.stats.try_borrow_mut() {
                        stats.record_focus_complete(today, duration_min, timer.sat_minutes());
                    }
                }
                Session::Focus => {
                    if let Ok(mut stats) = self.stats.try_borrow_mut() {
                        stats.record_overclock_complete(today, duration_min, timer.sat_minutes());
                    }
                }
                Session::Rest => {
                    if let Ok(mut stats) = self.stats.try_borrow_mut() {
                        stats.record_rest_complete(today, duration_min);
                    }
                    if self.settings.get().supervise {
                        let mut slack = self.slack.get();
                        slack.start(today, now);
                        self.slack.set(slack);
                    }
                }
            }
            self.notify(hwnd, timer);
        }
        timer
    }

    fn fullscreen(&self, hwnd: HWND) -> io::Result<()> {
        if self.panel_return.get().is_some() {
            return Ok(());
        }
        self.cancel_hide_hold(hwnd, true)?;
        self.restore_if_minimized(hwnd);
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
            let old = self
                .full_clock
                .try_borrow_mut()
                .ok()
                .and_then(|mut full| full.take());
            drop(old);
        }
        if let Ok(mut glass) = self.glass.try_borrow_mut()
            && let Some(glass) = glass.as_mut()
        {
            glass.reset_cache();
        }
        self.refresh(hwnd, true)
    }

    fn edit_settings(&self, hwnd: HWND) -> io::Result<()> {
        self.open_panel(hwnd, |dpi| {
            Ok(ActivePanel::Settings(Panel::new(
                dpi,
                self.settings.get(),
                settings::autostart()?,
            )?))
        })
    }

    fn open_stats(&self, hwnd: HWND) -> io::Result<()> {
        if let Ok(mut stats) = self.stats.try_borrow_mut() {
            stats.reload_from_disk();
        }
        self.open_panel(hwnd, |dpi| Ok(ActivePanel::Stats(StatsPanel::new(dpi)?)))
    }

    fn open_panel<F>(&self, hwnd: HWND, build: F) -> io::Result<()>
    where
        F: FnOnce(u32) -> io::Result<ActivePanel>,
    {
        if self.panel_return.get().is_some() {
            return Ok(());
        }
        self.cancel_hide_hold(hwnd, true)?;
        self.restore_if_minimized(hwnd);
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
        self.panel_return.set(Some(PanelAnchor::Clamped(rect)));
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        match build(dpi) {
            Ok(panel) => {
                if let Ok(mut guard) = self.panel.try_borrow_mut() {
                    *guard = Some(panel);
                } else {
                    self.panel_return.set(None);
                    return Ok(());
                }
            }
            Err(error) => {
                self.panel_return.set(None);
                let old = self
                    .panel
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut guard| guard.take());
                drop(old);
                return Err(error);
            }
        }
        if let Err(error) = self.draw_panel(hwnd, dpi) {
            self.panel_return.set(None);
            let old = self
                .panel
                .try_borrow_mut()
                .ok()
                .and_then(|mut guard| guard.take());
            drop(old);
            return Err(error);
        }
        self.show(hwnd)
    }

    fn draw_panel(&self, hwnd: HWND, dpi: u32) -> io::Result<()> {
        let panel_height = {
            let Ok(guard) = self.panel.try_borrow() else {
                return Ok(());
            };
            let Some(active) = guard.as_ref() else {
                return Ok(());
            };
            active.logical_height()
        };
        let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        glass::ok(unsafe { GetMonitorInfoW(monitor, &mut info) })?;
        let work = info.rcWork;
        let max_dpi = ((work.bottom - work.top) * 96 / panel_height)
            .min((work.right - work.left) * 96 / glass::WIDTH)
            .max(1) as u32;
        let dpi = dpi.min(max_dpi);
        let Some(anchor) = self.panel_return.get() else {
            return Ok(());
        };

        if let PanelAnchor::Clamped(original) = anchor {
            let width = glass::scale(glass::WIDTH, dpi);
            let height = glass::scale(panel_height, dpi);
            let x = original
                .left
                .clamp(work.left, (work.right - width).max(work.left));
            let y = original
                .top
                .clamp(work.top, (work.bottom - height).max(work.top));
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
        }
        if self.panel_return.get().is_none() {
            return Ok(());
        }
        let today = self.today();
        let days = self
            .stats
            .try_borrow()
            .ok()
            .map(|stats| stats.last_7_days(today));

        let Ok(mut guard) = self.panel.try_borrow_mut() else {
            return Ok(());
        };
        let Some(active) = guard.as_mut() else {
            return Ok(());
        };
        active.set_dpi(dpi)?;
        match active {
            ActivePanel::Settings(panel) => panel.draw(hwnd)?,
            ActivePanel::Stats(panel) => {
                if let Some(days) = days.as_ref() {
                    panel.draw(hwnd, today, days)?;
                }
            }
        }
        Ok(())
    }

    fn finish_panel(&self, hwnd: HWND, save: bool) -> io::Result<()> {
        if save {
            let change = self
                .panel
                .try_borrow()
                .ok()
                .and_then(|guard| {
                    guard.as_ref().and_then(|active| match active {
                        ActivePanel::Settings(p) => Some((p.draft, p.startup, p.initial_startup)),
                        ActivePanel::Stats(_) => None,
                    })
                });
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
                } else if timer.overclock {
                    (previous.extend, updated.extend)
                } else {
                    (previous.focus, updated.focus)
                };
                if before != after && timer.phase != Phase::Due {
                    let mut replacement = if timer.phase == Phase::Idle {
                        Reminder::idle(after, timer.session)
                    } else {
                        let mut replacement = Reminder::new(after, timer.session, now);
                        if matches!(timer.phase, Phase::Paused { .. }) {
                            replacement.toggle(now);
                        }
                        replacement
                    };
                    if timer.session == Session::Focus && timer.overclock {
                        replacement.overclock = true;
                        replacement.sat_seconds = timer
                            .sat_seconds
                            .saturating_sub(before)
                            .saturating_add(after);
                    }
                    self.reminder.set(replacement);
                }
                let mut slack = self.slack.get();
                if updated.supervise && !previous.supervise && self.reminder.get().rest_finished() {
                    slack.start(self.today(), now);
                } else if !updated.supervise && previous.supervise {
                    slack.stop(self.today(), now);
                }
                self.slack.set(slack);
            }
        }
        if let Some(anchor) = self.panel_return.take() {
            let old = self
                .panel
                .try_borrow_mut()
                .ok()
                .and_then(|mut guard| guard.take());
            drop(old);
            unsafe { ReleaseCapture() };
            if let PanelAnchor::Clamped(rect) = anchor {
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
        let mut beep = false;
        if let Ok(mut guard) = self.panel.try_borrow_mut()
            && let Some(ActivePanel::Settings(panel)) = guard.as_mut()
        {
            panel.select(control);
            match control {
                SettingControl::Seconds => panel.draft.seconds = !panel.draft.seconds,
                SettingControl::NotifyPopup => panel.draft.notify_style = NotifyStyle::Popup,
                SettingControl::NotifyFullscreen => {
                    panel.draft.notify_style = NotifyStyle::Fullscreen;
                }
                SettingControl::Sound => panel.draft.sound = !panel.draft.sound,
                SettingControl::Supervise => panel.draft.supervise = !panel.draft.supervise,
                SettingControl::Startup => panel.startup = !panel.startup,
                SettingControl::Preview => beep = true,
                SettingControl::Less(slider) => panel.adjust(slider, -1),
                SettingControl::More(slider) => panel.adjust(slider, 1),
                _ => {}
            }
        }
        if beep {
            unsafe { MessageBeep(MB_ICONINFORMATION) };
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
            WM_NCMOUSEMOVE => {
                let changed = self
                    .panel
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut guard| guard.as_mut().map(ActivePanel::clear_hover))
                    .unwrap_or(false);
                if changed {
                    self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })?;
                }
                return Ok(Some(0));
            }
            WM_RBUTTONDOWN | WM_NCRBUTTONUP | WM_CONTEXTMENU => return Ok(Some(0)),
            WM_ENTERSIZEMOVE => {
                self.panel_return.set(Some(PanelAnchor::Moved));
                let changed = self
                    .panel
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut guard| guard.as_mut().map(ActivePanel::clear_hover))
                    .unwrap_or(false);
                if changed {
                    self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })?;
                }
                return Ok(None);
            }
            _ => {}
        }
        let is_stats = match self.panel.try_borrow() {
            Ok(guard) => matches!(guard.as_ref(), Some(ActivePanel::Stats(_))),
            Err(_) => {
                return Ok(match message {
                    WM_NCHITTEST => Some(HTCLIENT as LRESULT),
                    msg if is_panel_owned_input(msg) => Some(0),
                    _ => None,
                });
            }
        };
        if is_stats {
            return self.stats_panel_input(hwnd, message, wparam, lparam);
        }
        match message {
            WM_NCHITTEST => {
                let mut client = point_from(lparam);
                unsafe { ScreenToClient(hwnd, &mut client) };
                let hit = self.panel.try_borrow().ok().is_some_and(|guard| {
                    matches!(
                        guard.as_ref(),
                        Some(ActivePanel::Settings(panel))
                            if panel.drag.is_some() || panel.control_at(client).is_some()
                    )
                });
                return Ok(Some(if hit { HTCLIENT } else { HTCAPTION } as LRESULT));
            }
            WM_CAPTURECHANGED => {
                if let Ok(mut guard) = self.panel.try_borrow_mut()
                    && let Some(ActivePanel::Settings(panel)) = guard.as_mut()
                {
                    panel.drag = None;
                }
                return Ok(Some(0));
            }
            WM_KEYDOWN if wparam as u16 == VK_ESCAPE => self.finish_panel(hwnd, false)?,
            WM_KEYDOWN if wparam as u16 == VK_RETURN => self.finish_panel(hwnd, true)?,
            WM_KEYDOWN if wparam as u16 == VK_SPACE => {
                let selected = self.panel.try_borrow().ok().and_then(|guard| {
                    guard.as_ref().and_then(|active| match active {
                        ActivePanel::Settings(panel) => panel.selected(),
                        ActivePanel::Stats(_) => None,
                    })
                });
                if let Some(control) = selected {
                    self.panel_command(hwnd, control)?;
                }
                return Ok(Some(0));
            }
            WM_KEYDOWN => {
                let Ok(mut guard) = self.panel.try_borrow_mut() else {
                    return Ok(Some(0));
                };
                let Some(ActivePanel::Settings(panel)) = guard.as_mut() else {
                    return Ok(Some(0));
                };
                let key = wparam as u16;
                if key == VK_TAB {
                    panel.focus_next(unsafe { GetKeyState(VK_SHIFT as i32) } < 0);
                } else if !panel.key_adjust(key) {
                    return Ok(Some(0));
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let point = point_from(lparam);
                let mut capture = false;
                if let Ok(mut guard) = self.panel.try_borrow_mut()
                    && let Some(ActivePanel::Settings(panel)) = guard.as_mut()
                {
                    let slider = match panel.control_at(point) {
                        Some(SettingControl::Focus) => Some(Slider::Focus),
                        Some(SettingControl::Rest) => Some(Slider::Rest),
                        Some(SettingControl::Extend) => Some(Slider::Extend),
                        _ => None,
                    };
                    if let Some(slider) = slider {
                        panel.drag = Some(slider);
                        panel.set_hover(point);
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
                let mut hover_changed = false;
                let mut control = None;
                if let Ok(mut guard) = self.panel.try_borrow_mut()
                    && let Some(ActivePanel::Settings(panel)) = guard.as_mut()
                {
                    if let Some(slider) = panel.drag {
                        panel.slide(slider, point.x);
                        dragging = true;
                        if message == WM_LBUTTONUP {
                            panel.drag = None;
                        }
                    } else if message == WM_LBUTTONUP {
                        control = panel.control_at(point);
                    } else {
                        hover_changed = panel.set_hover(point);
                    }
                }
                if let Some(control) = control {
                    self.panel_command(hwnd, control)?;
                    return Ok(Some(0));
                }
                if !dragging && !hover_changed {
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

    fn open_stats_file(&self) {
        if let Ok(mut stats) = self.stats.try_borrow_mut() {
            let _ = stats.flush_now();
        }
        let ensured = match self.stats.try_borrow() {
            Ok(stats) => stats.ensure_file(),
            Err(_) => return,
        };
        match ensured {
            Ok(Some(path)) => {
                if reveal_in_explorer(&path).is_err() {
                    show_error("无法在资源管理器中定位统计数据文件。");
                }
            }
            Ok(None) => show_error("当前未配置统计数据文件路径。"),
            Err(error) => show_error(&error.to_string()),
        }
    }

    fn apply_stats_action(&self, hwnd: HWND, action: StatsAction) -> io::Result<()> {
        match action {
            StatsAction::Close => self.finish_panel(hwnd, false),
            StatsAction::ResetToday => {
                let today = self.today();
                if let Ok(mut stats) = self.stats.try_borrow_mut() {
                    stats.reset_day(today);
                }
                let mut slack = self.slack.get();
                slack.reset(today, awake_ms());
                self.slack.set(slack);
                self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })
            }
            StatsAction::OpenData => {
                self.open_stats_file();
                self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })
            }
            StatsAction::None => self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) }),
        }
    }

    fn stats_panel_input(
        &self,
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> io::Result<Option<LRESULT>> {
        match message {
            WM_NCHITTEST => {
                let mut client = point_from(lparam);
                unsafe { ScreenToClient(hwnd, &mut client) };
                let hit = self.panel.try_borrow().ok().is_some_and(|guard| {
                    matches!(
                        guard.as_ref(),
                        Some(ActivePanel::Stats(panel))
                            if panel.confirm_reset || panel.control_at(client).is_some()
                    )
                });
                Ok(Some(if hit { HTCLIENT } else { HTCAPTION } as LRESULT))
            }
            WM_SETCURSOR if lparam as u16 == HTCLIENT as u16 => {
                let mut pt = POINT::default();
                unsafe {
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                }
                let hit = self.panel.try_borrow().ok().is_some_and(|guard| {
                    guard
                        .as_ref()
                        .and_then(|active| match active {
                            ActivePanel::Stats(panel) => panel.control_at(pt),
                            ActivePanel::Settings(_) => None,
                        })
                        .is_some()
                });
                unsafe { SetCursor(if hit { self.hand } else { self.arrow }) };
                Ok(Some(1))
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN => Ok(Some(0)),
            WM_KEYDOWN => {
                let outcome = if let Ok(mut guard) = self.panel.try_borrow_mut()
                    && let Some(ActivePanel::Stats(panel)) = guard.as_mut()
                {
                    panel.handle_key(wparam as u16)
                } else {
                    KeyOutcome::Ignored
                };
                match outcome {
                    KeyOutcome::Action(action) => self.apply_stats_action(hwnd, action)?,
                    KeyOutcome::Redraw => {
                        self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })?
                    }
                    KeyOutcome::Ignored => {}
                }
                Ok(Some(0))
            }
            WM_MOUSEMOVE => {
                let point = point_from(lparam);
                let changed = if let Ok(mut guard) = self.panel.try_borrow_mut()
                    && let Some(ActivePanel::Stats(panel)) = guard.as_mut()
                {
                    panel.set_hover(point)
                } else {
                    false
                };
                if changed {
                    self.draw_panel(hwnd, unsafe { GetDpiForWindow(hwnd) })?;
                }
                Ok(Some(0))
            }
            WM_LBUTTONUP => {
                let point = point_from(lparam);
                let action = if let Ok(mut guard) = self.panel.try_borrow_mut()
                    && let Some(ActivePanel::Stats(panel)) = guard.as_mut()
                {
                    match panel.control_at(point) {
                        Some(control) => panel.handle_click(control),
                        None if panel.confirm_reset && !panel.contains_confirm_card(point) => {
                            panel.confirm_reset = false;
                            panel.hovered_control = None;
                            StatsAction::None
                        }
                        None => StatsAction::None,
                    }
                } else {
                    StatsAction::None
                };
                self.apply_stats_action(hwnd, action)?;
                Ok(Some(0))
            }
            _ => Ok(None),
        }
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
        copy_string(&mut data.szTip, TRAY_TIP);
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

    fn dismiss_alert(&self) {
        let old = self
            .alert
            .try_borrow_mut()
            .ok()
            .and_then(|mut guard| guard.take());
        drop(old);
    }

    fn notify(&self, hwnd: HWND, reminder: Reminder) {
        let settings = self.settings.get();
        if settings.sound {
            unsafe { MessageBeep(MB_ICONINFORMATION) };
        }
        let monitor = if visible(hwnd) {
            unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
        } else {
            let mut pt = POINT::default();
            unsafe { GetCursorPos(&mut pt) };
            unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) }
        };
        let spec = AlertSpec {
            style: settings.notify_style,
            session: reminder.session,
            sat_minutes: reminder.sat_minutes(),
            rest_minutes: (reminder.seconds / 60).max(1),
            extend_minutes: settings.extend / 60,
        };
        self.dismiss_alert();
        match AlertWindow::show(self.instance, hwnd, monitor, spec, self.arrow, self.hand) {
            Ok(window) => {
                let old = self
                    .alert
                    .try_borrow_mut()
                    .ok()
                    .and_then(|mut guard| guard.replace(window));
                drop(old);
            }
            Err(_) if !visible(hwnd) => {
                if unsafe { IsIconic(hwnd) != 0 } {
                    self.restore_if_minimized(hwnd);
                } else {
                    unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
                }
            }
            Err(_) => {}
        }
    }

    fn destroy(&self, hwnd: HWND) {
        self.ready.set(false);
        self.hide_hold.set(None);
        self.dismiss_alert();
        if let Ok(mut stats) = self.stats.try_borrow_mut()
            && stats.is_dirty()
            && stats.flush_now().is_err()
        {
            stats.write_pending_backup();
        }
        unsafe {
            KillTimer(hwnd, TIMER);
            if self.tray_added.replace(false) {
                Shell_NotifyIconW(NIM_DELETE, &self.tray_data(hwnd));
            }
            PostQuitMessage(0);
        }
    }

    fn show(&self, hwnd: HWND) -> io::Result<()> {
        if let Ok(mut clock) = self.clock.try_borrow_mut() {
            clock.reset();
        }
        if unsafe { IsIconic(hwnd) != 0 } {
            self.restore_if_minimized(hwnd);
            self.refresh(hwnd, true)?;
        } else {
            self.refresh(hwnd, true)?;
            unsafe { ShowWindow(hwnd, SW_SHOW) };
        }
        unsafe {
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
        }
        Ok(())
    }

    fn command(&self, hwnd: HWND, command: usize) -> io::Result<()> {
        match command {
            0 => return self.refresh(hwnd, false),
            STATS => return self.open_stats(hwnd),
            SETTINGS => return self.edit_settings(hwnd),
            FULLSCREEN => return self.fullscreen(hwnd),
            MINIMIZE => {
                self.cancel_hide_hold(hwnd, true)?;
                unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
                return Ok(());
            }
            QUIT => {
                self.dismiss_alert();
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
            START_OR_PAUSE | RESTART | SWITCH_SESSION | EXTEND => {
                let now = awake_ms();
                let was_due = self.reminder.get().phase == Phase::Due;
                let timer = self.update_reminder(hwnd, now);
                if let Some(next) =
                    apply_timer_command(timer, was_due, command, self.settings.get(), now)
                {
                    let today = self.today();
                    if command == EXTEND {
                        if let Ok(mut stats) = self.stats.try_borrow_mut() {
                            stats.record_overclock_start(today);
                        }
                    } else if command == SWITCH_SESSION {
                        if timer.session == Session::Focus
                            && timer.phase != Phase::Idle
                            && timer.phase != Phase::Due
                        {
                            let elapsed_ms =
                                timer.duration_ms().saturating_sub(timer.remaining_ms(now));
                            let elapsed_min = stats::rounded_minutes(elapsed_ms);
                            if elapsed_min > 0 {
                                let prior_sat_min =
                                    timer.sat_seconds.saturating_sub(timer.seconds) / 60;
                                if let Ok(mut stats) = self.stats.try_borrow_mut() {
                                    stats.record_focus_early_end(
                                        today,
                                        elapsed_min,
                                        timer.overclock,
                                        prior_sat_min.saturating_add(elapsed_min),
                                    );
                                }
                            }
                        } else if timer.session == Session::Rest && !timer.rest_finished() {
                            let elapsed_ms =
                                timer.duration_ms().saturating_sub(timer.remaining_ms(now));
                            if let Ok(mut stats) = self.stats.try_borrow_mut() {
                                stats.record_rest_complete(today, stats::rounded_minutes(elapsed_ms));
                            }
                        }
                    }
                    self.reminder.set(next);
                    let mut slack = self.slack.get();
                    if next.rest_finished() && self.settings.get().supervise {
                        slack.start(today, now);
                    } else {
                        slack.stop(today, now);
                    }
                    self.slack.set(slack);
                    self.dismiss_alert();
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
            if reminder.focus_due() {
                let extend_label: Vec<u16> =
                    format!("再专注 {} 分钟", self.settings.get().extend / 60)
                        .encode_utf16()
                        .chain([0])
                        .collect();
                menu.add(MF_STRING, EXTEND, extend_label.as_ptr())?;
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
        menu.add(MF_STRING, STATS, w!("统计"))?;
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
            WM_ACTIVATE if (wparam as u16) != WA_INACTIVE as u16 => {
                let reloaded = self
                    .stats
                    .try_borrow_mut()
                    .is_ok_and(|mut stats| stats.reload_from_disk());
                if reloaded {
                    self.refresh(hwnd, true)?;
                }
                return Ok(None);
            }
            WM_SIZE if wparam as u32 == SIZE_MINIMIZED => {
                self.minimized.set(true);
                self.cancel_hide_hold(hwnd, true)?;
                self.refresh(hwnd, false)?;
            }
            WM_SIZE if matches!(wparam as u32, SIZE_RESTORED | SIZE_MAXIMIZED) => {
                if self.minimized.replace(false) {
                    if let Ok(mut clock) = self.clock.try_borrow_mut() {
                        clock.reset();
                    }
                    self.refresh(hwnd, true)?;
                }
            }
            WM_TIMER if wparam == TIMER => self.refresh(hwnd, false)?,
            WM_ENTERSIZEMOVE | WM_ENTERMENULOOP => {
                self.in_modal_loop.set(true);
                self.refresh(hwnd, false)?;
                return Ok(None);
            }
            WM_EXITSIZEMOVE | WM_EXITMENULOOP => {
                self.in_modal_loop.set(false);
                self.refresh(hwnd, false)?;
                return Ok(None);
            }
            WM_TIMECHANGE => {
                if let Ok(mut clock) = self.clock.try_borrow_mut() {
                    clock.reset();
                }
                self.refresh(hwnd, false)?;
            }
            DPI_REFRESH => self.refresh(hwnd, false)?,
            WM_POWERBROADCAST
                if matches!(wparam as u32, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) =>
            {
                if let Ok(mut clock) = self.clock.try_borrow_mut() {
                    clock.reset();
                }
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
                if self.fullscreen.get().is_some()
                    || matches!(self.panel_return.get(), Some(PanelAnchor::Clamped(_))) =>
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
                    let now = awake_ms();
                    let mut slack = self.slack.get();
                    slack.sync_date(Date::from_systemtime(face.local), now);
                    self.slack.set(slack);
                    let flips = self
                        .clock
                        .try_borrow_mut()
                        .ok()
                        .map(|mut clock| clock.sample(face.local, face.seconds, Instant::now()));
                    if let Some(flips) = flips
                        && let Ok(mut full) = self.full_clock.try_borrow_mut()
                        && let Some(full) = prepare_full(hwnd, &mut full, client, dpi, face.seconds)?
                    {
                        full.draw(
                            dc,
                            client,
                            paint.rcPaint,
                            flips,
                            self.reminder.get(),
                            now,
                            self.settings.get().focus,
                            slack.current_ms(now),
                        )?;
                    }
                    Ok(())
                })();
                unsafe { EndPaint(hwnd, &paint) };
                result?;
            }
            WM_LBUTTONDBLCLK
                if self.fullscreen.get().is_some() && self.panel_return.get().is_none() =>
            {
                let mut client = RECT::default();
                glass::ok(unsafe { GetClientRect(hwnd, &mut client) })?;
                if flip::is_blank(
                    client,
                    self.settings.get().seconds,
                    point_from(lparam),
                    unsafe { GetDpiForWindow(hwnd) },
                ) {
                    self.ignore_lbuttonup.set(true);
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
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK
                if self.fullscreen.get().is_none() && self.panel_return.get().is_none() =>
            {
                self.ignore_lbuttonup.set(false);
                let point = point_from(lparam);
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                if matches!(
                    glass::control_at(point.x, point.y, dpi, self.reminder.get()),
                    Some(Control::Hide)
                ) {
                    self.hide_hold.set(Some(Instant::now()));
                    unsafe { SetCapture(hwnd) };
                    self.refresh(hwnd, false)?;
                }
            }
            WM_MOUSEMOVE
                if self.hide_hold.get().is_some() && self.panel_return.get().is_none() =>
            {
                let point = point_from(lparam);
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                if !matches!(
                    glass::control_at(point.x, point.y, dpi, self.reminder.get()),
                    Some(Control::Hide)
                ) {
                    self.cancel_hide_hold(hwnd, true)?;
                }
            }
            WM_CAPTURECHANGED => {
                self.cancel_hide_hold(hwnd, false)?;
            }
            WM_CANCELMODE if self.hide_hold.get().is_some() => {
                self.cancel_hide_hold(hwnd, true)?;
            }
            WM_RBUTTONDOWN | WM_KILLFOCUS if self.hide_hold.get().is_some() => {
                self.cancel_hide_hold(hwnd, true)?;
                return Ok(None);
            }
            WM_LBUTTONUP
                if self.fullscreen.get().is_none() && self.panel_return.get().is_none() =>
            {
                if self.ignore_lbuttonup.replace(false) {
                    return Ok(Some(0));
                }
                let point = point_from(lparam);
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let control = glass::control_at(point.x, point.y, dpi, self.reminder.get());
                if let Some(started) = self.hide_hold.take() {
                    unsafe { ReleaseCapture() };
                    let over_hide = matches!(control, Some(Control::Hide));
                    match (
                        over_hide,
                        hide_hold_state(Instant::now().saturating_duration_since(started)),
                    ) {
                        (true, HideHold::Quit) => self.command(hwnd, QUIT)?,
                        (true, HideHold::Pending { .. }) => self.command(hwnd, MINIMIZE)?,
                        _ => self.refresh(hwnd, false)?,
                    }
                    return Ok(Some(0));
                }
                match control {
                    Some(Control::Stats) => self.command(hwnd, STATS)?,
                    Some(Control::Toggle) => self.command(hwnd, START_OR_PAUSE)?,
                    Some(Control::Extend) => self.command(hwnd, EXTEND)?,
                    Some(Control::Session) => self.command(hwnd, SWITCH_SESSION)?,
                    Some(Control::Pin) => self.command(hwnd, PIN)?,
                    Some(Control::Hide) => {}
                    Some(Control::Settings) => self.command(hwnd, SETTINGS)?,
                    Some(Control::Fullscreen) => self.command(hwnd, FULLSCREEN)?,
                    None => {}
                }
            }
            WM_KEYDOWN if lparam & (1 << 30) == 0 && self.panel_return.get().is_none() => {
                match wparam as u16 {
                    VK_SPACE => self.command(hwnd, START_OR_PAUSE)?,
                    VK_ESCAPE if self.fullscreen.get().is_some() => {
                        self.command(hwnd, FULLSCREEN)?
                    }
                    VK_ESCAPE => self.command(hwnd, VISIBILITY)?,
                    VK_F11 => self.command(hwnd, FULLSCREEN)?,
                    0x52 => self.command(hwnd, RESTART)?,
                    0x50 => self.command(hwnd, PIN)?,
                    VK_F10 => self.show_menu(hwnd, widget_menu_anchor(hwnd))?,
                    _ => return Ok(None),
                }
            }
            WM_CONTEXTMENU if self.panel_return.get().is_none() => {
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
            msg if msg == alert::ACTION_MESSAGE => {
                self.dismiss_alert();
                match wparam {
                    alert::ACTION_EXTEND => self.command(hwnd, EXTEND)?,
                    alert::ACTION_REST => self.command(hwnd, SWITCH_SESSION)?,
                    alert::ACTION_START_FOCUS => self.command(hwnd, START_OR_PAUSE)?,
                    alert::ACTION_OPEN_MAIN => self.show(hwnd)?,
                    alert::ACTION_DISMISS => {}
                    _ => {}
                }
            }
            _ if message == self.taskbar_created => {
                if !self.add_tray(hwnd) && !visible(hwnd) {
                    self.show(hwnd)?;
                }
            }
            _ if message == self.activate_instance => {
                self.show(hwnd)?;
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
                WS_POPUP | WS_MINIMIZEBOX,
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

    #[test]
    fn hide_hold_state_transitions_from_pending_to_progress_to_quit() {
        assert_eq!(
            hide_hold_state(Duration::ZERO),
            HideHold::Pending { wait_ms: 160 }
        );
        assert_eq!(
            hide_hold_state(Duration::from_millis(100)),
            HideHold::Pending { wait_ms: 60 }
        );
        assert_eq!(hide_hold_state(HIDE_HOLD_DELAY), HideHold::Progress(0.0));
        match hide_hold_state(Duration::from_millis(580)) {
            HideHold::Progress(p) => assert!((p - 0.5).abs() < 1e-4, "p={p}"),
            other => panic!("expected Progress, got {other:?}"),
        }
        assert_eq!(hide_hold_state(HIDE_HOLD_DURATION), HideHold::Quit);
        assert_eq!(hide_hold_state(Duration::from_millis(1500)), HideHold::Quit);
    }

    #[test]
    fn extend_command_only_runs_when_focus_is_due() {
        let settings = Settings::default();
        let mut focus = Reminder::new(45 * 60, Session::Focus, 0);
        assert!(apply_timer_command(focus, false, EXTEND, settings, 10_000).is_none());

        assert!(focus.update(45 * 60 * 1000));
        let extended = apply_timer_command(focus, true, EXTEND, settings, 45 * 60 * 1000).unwrap();
        assert!(extended.overclock);
        assert_eq!(extended.seconds, settings.extend);
        assert_eq!(extended.sat_seconds, 50 * 60);

        let rest = Reminder::new(settings.rest, Session::Rest, 0);
        assert!(apply_timer_command(rest, false, EXTEND, settings, 10_000).is_none());
    }

    #[test]
    fn single_instance_mutex_blocks_second_acquire_until_dropped() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let name: Vec<u16> = format!(
            "Local\\LoopExit.Clock.Test.{}.{}",
            std::process::id(),
            nonce
        )
        .encode_utf16()
        .chain([0])
        .collect();

        let first = SingleInstance::acquire(name.as_ptr()).unwrap();
        assert!(first.is_some());
        let second = SingleInstance::acquire(name.as_ptr()).unwrap();
        assert!(second.is_none());

        drop(first);
        let third = SingleInstance::acquire(name.as_ptr()).unwrap();
        assert!(third.is_some());
    }

    #[test]
    fn slack_tracker_accumulates_resets_and_rolls_over_by_day() {
        let day1 = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        let day2 = Date {
            year: 2026,
            month: 12,
            day: 15,
        };
        let mut tracker = SlackTracker::new(day1);
        assert_eq!(tracker.current_ms(1_000), None);
        assert_eq!(tracker.today_total_ms(1_000), 0);

        tracker.start(day1, 10_000);
        assert_eq!(tracker.current_ms(15_500), Some(5_500));
        assert_eq!(tracker.today_total_ms(15_500), 5_500);

        tracker.stop(day1, 20_000);
        assert_eq!(tracker.current_ms(25_000), None);
        assert_eq!(tracker.today_total_ms(25_000), 10_000);

        tracker.start(day1, 30_000);
        assert_eq!(tracker.current_ms(34_000), Some(4_000));
        assert_eq!(tracker.today_total_ms(34_000), 14_000);

        // Day rollover clears accumulated time and resets active start to rollover instant.
        tracker.sync_date(day2, 40_000);
        assert_eq!(tracker.current_ms(42_500), Some(2_500));
        assert_eq!(tracker.today_total_ms(42_500), 2_500);

        tracker.reset(day2, 50_000);
        assert_eq!(tracker.current_ms(51_000), Some(1_000));
        assert_eq!(tracker.today_total_ms(51_000), 1_000);
    }

    #[test]
    fn countdown_tick_ms_ticks_for_slacking_even_when_due() {
        let mut rest = Reminder::new(60, Session::Rest, 0);
        assert!(rest.update(60_000));
        assert_eq!(countdown_tick_ms(rest, None, 60_000), None);
        assert_eq!(countdown_tick_ms(rest, Some(0), 60_000), Some(1000));
        assert_eq!(countdown_tick_ms(rest, Some(1_250), 61_250), Some(750));
    }

    fn test_app() -> App {
        let settings = Settings::default();
        let unused_stats = std::env::temp_dir().join("loopexit_app_unit_test_nonexistent.csv");
        App {
            reminder: Cell::new(Reminder::idle(settings.focus, Session::Focus)),
            settings: Cell::new(settings),
            fullscreen: Cell::new(None),
            panel: RefCell::new(None),
            panel_return: Cell::new(None),
            full_clock: RefCell::new(None),
            glass: RefCell::new(None),
            clock: RefCell::new(FlipTracker::new()),
            alert: RefCell::new(None),
            stats: RefCell::new(StatsStore::load_from(unused_stats)),
            slack: Cell::new(SlackTracker::new(Date {
                year: 2026,
                month: 12,
                day: 14,
            })),
            instance: null_mut(),
            icon: null_mut(),
            arrow: null_mut(),
            hand: null_mut(),
            taskbar_created: 0,
            activate_instance: 0,
            tray_added: Cell::new(false),
            pinned: Cell::new(true),
            minimized: Cell::new(false),
            timer_suppressed: Cell::new(false),
            in_modal_loop: Cell::new(false),
            hide_hold: Cell::new(None),
            ignore_lbuttonup: Cell::new(false),
            ready: Cell::new(true),
            error: Cell::new(None),
        }
    }

    #[test]
    fn is_panel_owned_input_covers_pointer_and_keyboard_only() {
        for msg in [
            WM_LBUTTONDOWN,
            WM_LBUTTONDBLCLK,
            WM_LBUTTONUP,
            WM_MOUSEMOVE,
            WM_RBUTTONDOWN,
            WM_KEYDOWN,
        ] {
            assert!(is_panel_owned_input(msg), "expected msg {msg} to be owned");
        }
        for msg in [
            WM_WINDOWPOSCHANGING,
            WM_WINDOWPOSCHANGED,
            WM_TIMER,
            WM_DESTROY,
        ] {
            assert!(
                !is_panel_owned_input(msg),
                "expected msg {msg} to pass through"
            );
        }
    }

    #[test]
    fn panel_input_handles_reentrant_borrow_without_panicking() {
        let app = test_app();
        app.panel_return.set(Some(PanelAnchor::Moved));
        *app.panel.borrow_mut() = Some(ActivePanel::Stats(StatsPanel::new(96).unwrap()));

        let _held = app.panel.borrow_mut();
        assert_eq!(
            app.panel_input(null_mut(), WM_WINDOWPOSCHANGED, 0, 0)
                .unwrap(),
            None
        );
        assert_eq!(
            app.panel_input(null_mut(), WM_NCHITTEST, 0, 0).unwrap(),
            Some(HTCLIENT as LRESULT)
        );
        assert_eq!(
            app.panel_input(null_mut(), WM_LBUTTONDBLCLK, 0, 0).unwrap(),
            Some(0)
        );
        assert_eq!(
            app.panel_input(null_mut(), WM_LBUTTONUP, 0, 0).unwrap(),
            Some(0)
        );
    }

    #[test]
    fn panel_double_click_never_arms_main_hide_hold() {
        let close_lparam = (40isize << 16) | 370isize;

        let app = test_app();
        app.panel_return.set(Some(PanelAnchor::Moved));
        *app.panel.borrow_mut() = Some(ActivePanel::Stats(StatsPanel::new(96).unwrap()));
        for msg in [WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, WM_RBUTTONDOWN] {
            assert_eq!(
                app.handle(null_mut(), msg, 0, close_lparam).unwrap(),
                Some(0)
            );
            assert!(app.hide_hold.get().is_none());
        }

        let app = test_app();
        app.panel_return.set(Some(PanelAnchor::Moved));
        *app.panel.borrow_mut() = Some(ActivePanel::Settings(
            Panel::new(96, Settings::default(), false).unwrap(),
        ));
        for msg in [WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, WM_RBUTTONDOWN] {
            assert_eq!(
                app.handle(null_mut(), msg, 0, close_lparam).unwrap(),
                Some(0)
            );
            assert!(app.hide_hold.get().is_none());
        }
    }
}
