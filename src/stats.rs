use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

#[cfg(windows)]
use windows_sys::Win32::Foundation::SYSTEMTIME;
#[cfg(windows)]
use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};

const CSV_HEADER: &str = "date,focus_count,focus_minutes,rest_count,rest_minutes,overclock_count,overclock_minutes,focus_alerts,max_sat_minutes";
const PENDING_BACKUP_FILE: &str = "stats.pending.csv";
const RETRY_INTERVAL: Duration = Duration::from_secs(10);
const RELOAD_CHECK_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl Date {
    #[cfg(windows)]
    pub fn from_systemtime(st: SYSTEMTIME) -> Self {
        Self {
            year: i32::from(st.wYear),
            month: st.wMonth as u8,
            day: st.wDay as u8,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let mut cleaned = s.trim().trim_start_matches('\u{FEFF}').trim();
        if let Some(inner) = cleaned.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
            cleaned = inner.trim();
        }
        let token = cleaned.split([' ', '\t', 'T', 't']).next()?.trim();
        if token.is_empty() {
            return None;
        }

        let (year, month, day) = if let Some((y_str, rest)) = token.split_once('年') {
            let (m_str, d_str) = rest.split_once('月')?;
            let d_str = d_str.strip_suffix('日').unwrap_or(d_str);
            if !is_ascii_digits(y_str) || !is_ascii_digits(m_str) || !is_ascii_digits(d_str) {
                return None;
            }
            (
                y_str.parse::<i32>().ok()?,
                m_str.parse::<i32>().ok()?,
                d_str.parse::<i32>().ok()?,
            )
        } else {
            let sep = ['-', '/', '.'].into_iter().find(|&c| token.contains(c))?;
            let mut parts = token.split(sep);
            let p0 = parts.next()?;
            let p1 = parts.next()?;
            let p2 = parts.next()?;
            if parts.next().is_some()
                || !is_ascii_digits(p0)
                || !is_ascii_digits(p1)
                || !is_ascii_digits(p2)
            {
                return None;
            }
            let a = p0.parse::<i32>().ok()?;
            let b = p1.parse::<i32>().ok()?;
            let c = p2.parse::<i32>().ok()?;
            if p0.len() == 4 || a >= 1000 {
                (a, b, c)
            } else if p2.len() == 4 || c >= 1000 {
                if (1..=12).contains(&a) {
                    (c, a, b)
                } else if (1..=12).contains(&b) {
                    (c, b, a)
                } else {
                    return None;
                }
            } else {
                return None;
            }
        };

        let month = u8::try_from(month).ok()?;
        let day = u8::try_from(day).ok()?;
        if year < 1 || !(1..=12).contains(&month) {
            return None;
        }
        let max_day = days_in_month(year, month);
        if !(1..=max_day).contains(&day) {
            return None;
        }
        Some(Self { year, month, day })
    }

    pub fn format_iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    pub fn format_md(self) -> String {
        format!("{:02}/{:02}", self.month, self.day)
    }

    pub fn prev_day(self) -> Self {
        if self.day > 1 {
            Self {
                year: self.year,
                month: self.month,
                day: self.day - 1,
            }
        } else if self.month > 1 {
            let month = self.month - 1;
            Self {
                year: self.year,
                month,
                day: days_in_month(self.year, month),
            }
        } else {
            Self {
                year: self.year - 1,
                month: 12,
                day: 31,
            }
        }
    }

    pub fn last_days(self, count: usize) -> Vec<Self> {
        if count == 0 {
            return Vec::new();
        }
        let mut days = Vec::with_capacity(count);
        let mut cur = self;
        days.push(cur);
        for _ in 1..count {
            cur = cur.prev_day();
            days.push(cur);
        }
        days.reverse();
        days
    }
}

fn is_ascii_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 30,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DayStats {
    pub focus_count: u32,
    pub focus_minutes: u32,
    pub rest_count: u32,
    pub rest_minutes: u32,
    pub overclock_count: u32,
    pub overclock_minutes: u32,
    pub focus_alerts: u32,
    pub max_sat_minutes: u32,
}

impl DayStats {
    pub fn study_rate_percent(self) -> Option<u32> {
        study_rate_percent(self.overclock_count, self.focus_alerts)
    }

    pub fn summary(self) -> TodaySummary {
        TodaySummary {
            focus_count: self.focus_count,
            rest_count: self.rest_count,
            overclock_count: self.overclock_count,
            focus_alerts: self.focus_alerts,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TodaySummary {
    pub focus_count: u32,
    pub rest_count: u32,
    pub overclock_count: u32,
    pub focus_alerts: u32,
}

impl TodaySummary {
    pub fn study_rate_percent(self) -> Option<u32> {
        study_rate_percent(self.overclock_count, self.focus_alerts)
    }
}

pub fn study_rate_percent(overclock_count: u32, focus_alerts: u32) -> Option<u32> {
    if focus_alerts == 0 {
        None
    } else {
        let pct = (u64::from(overclock_count) * 100 + u64::from(focus_alerts) / 2)
            / u64::from(focus_alerts);
        Some(pct.min(100) as u32)
    }
}

pub fn rounded_minutes(elapsed_ms: u64) -> u32 {
    ((elapsed_ms.saturating_add(30_000)) / 60_000) as u32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: SystemTime,
    len: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok()?,
        len: meta.len(),
    })
}

fn decode_csv_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&chunk| u16::from_le_bytes(chunk))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&chunk| u16::from_be_bytes(chunk))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(body) {
        return text.to_owned();
    }
    #[cfg(windows)]
    {
        if body.is_empty() {
            return String::new();
        }
        if let Ok(len) = i32::try_from(body.len()) {
            let wide_len = unsafe {
                MultiByteToWideChar(CP_ACP, 0, body.as_ptr(), len, std::ptr::null_mut(), 0)
            };
            if wide_len > 0 {
                let mut wide = vec![0u16; wide_len as usize];
                let written = unsafe {
                    MultiByteToWideChar(
                        CP_ACP,
                        0,
                        body.as_ptr(),
                        len,
                        wide.as_mut_ptr(),
                        wide_len,
                    )
                };
                if written > 0 {
                    return String::from_utf16_lossy(&wide[..written as usize]);
                }
            }
        }
    }
    String::from_utf8_lossy(body).into_owned()
}

fn read_csv_text(path: &Path) -> io::Result<String> {
    let bytes = fs::read(path)?;
    Ok(decode_csv_bytes(&bytes))
}

fn detect_delimiter(line: &str) -> char {
    let mut in_quotes = false;
    let mut has_comma = false;
    let mut has_semi = false;
    let mut has_tab = false;
    for ch in line.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if !in_quotes {
            match ch {
                ',' => has_comma = true,
                ';' => has_semi = true,
                '\t' => has_tab = true,
                _ => {}
            }
        }
    }
    if has_comma {
        ','
    } else if has_semi {
        ';'
    } else if has_tab {
        '\t'
    } else {
        ','
    }
}

fn clean_cell(cell: &str) -> String {
    cell.trim().trim_start_matches('\u{FEFF}').trim().to_owned()
}

fn split_csv_fields(line: &str, delim: char) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(ch);
            }
        } else if ch == '"' && cur.trim().is_empty() {
            cur.clear();
            in_quotes = true;
        } else if ch == delim {
            fields.push(clean_cell(&cur));
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    fields.push(clean_cell(&cur));
    fields
}

fn parse_u32_cell(cell: &str) -> Option<u32> {
    let trimmed = cell.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let no_commas: String = trimmed.chars().filter(|&c| c != ',').collect();
    if no_commas.is_empty() {
        return None;
    }
    if let Ok(val) = no_commas.parse::<u32>() {
        return Some(val);
    }
    if let Some((int_part, frac_part)) = no_commas.split_once('.')
        && !int_part.is_empty()
        && !frac_part.is_empty()
        && frac_part.bytes().all(|b| b == b'0')
    {
        return int_part.parse::<u32>().ok();
    }
    None
}

struct ParsedCsv {
    days: BTreeMap<Date, DayStats>,
    valid_rows: usize,
    invalid_rows: usize,
}

pub struct StatsStore {
    path: Option<PathBuf>,
    days: BTreeMap<Date, DayStats>,
    dirty: bool,
    last_retry: Option<Instant>,
    last_stamp: Cell<Option<FileStamp>>,
    last_check: Option<Instant>,
}

fn pending_path(path: &Path) -> PathBuf {
    path.with_file_name(PENDING_BACKUP_FILE)
}

fn is_transient_lock_error(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied || matches!(error.raw_os_error(), Some(5 | 32))
}

impl StatsStore {
    pub fn default_path() -> Option<PathBuf> {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            return Some(PathBuf::from(local).join("LoopExit").join("stats.csv"));
        }
        std::env::current_exe()
            .ok()?
            .parent()
            .map(|dir| dir.join("loopexit-stats.csv"))
    }

    #[cfg_attr(debug_assertions, allow(dead_code))]
    pub fn load() -> Self {
        match Self::default_path() {
            Some(path) => Self::load_from(path),
            None => Self {
                path: None,
                days: BTreeMap::new(),
                dirty: false,
                last_retry: None,
                last_stamp: Cell::new(None),
                last_check: None,
            },
        }
    }

    pub fn load_from(path: PathBuf) -> Self {
        let pending = pending_path(&path);
        if let Ok(content) = read_csv_text(&pending) {
            let mut store = Self {
                path: Some(path),
                days: Self::parse_csv(&content),
                dirty: true,
                last_retry: None,
                last_stamp: Cell::new(None),
                last_check: None,
            };
            let _ = store.flush_now();
            return store;
        }
        let stamp = file_stamp(&path);
        let days = match read_csv_text(&path) {
            Ok(content) => Self::parse_csv(&content),
            Err(_) => BTreeMap::new(),
        };
        Self {
            path: Some(path),
            days,
            dirty: false,
            last_retry: None,
            last_stamp: Cell::new(stamp),
            last_check: Some(Instant::now()),
        }
    }

    fn parse_csv(content: &str) -> BTreeMap<Date, DayStats> {
        Self::parse_csv_with_report(content).days
    }

    fn parse_csv_with_report(content: &str) -> ParsedCsv {
        let mut days = BTreeMap::new();
        let mut valid_rows = 0usize;
        let mut invalid_rows = 0usize;
        let content = content.strip_prefix('\u{FEFF}').unwrap_or(content);
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let delim = detect_delimiter(trimmed);
            let fields = split_csv_fields(trimmed, delim);
            if fields[0].eq_ignore_ascii_case("date") || fields[0] == "日期" {
                continue;
            }
            if fields.len() < 9 || fields[9..].iter().any(|cell| !cell.is_empty()) {
                invalid_rows += 1;
                continue;
            }
            let Some(date) = Date::parse(&fields[0]) else {
                invalid_rows += 1;
                continue;
            };
            let mut nums = [0u32; 8];
            let mut ok = true;
            for (slot, cell) in nums.iter_mut().zip(&fields[1..9]) {
                let Some(val) = parse_u32_cell(cell) else {
                    ok = false;
                    break;
                };
                *slot = val;
            }
            if !ok {
                invalid_rows += 1;
                continue;
            }
            valid_rows += 1;
            days.insert(
                date,
                DayStats {
                    focus_count: nums[0],
                    focus_minutes: nums[1],
                    rest_count: nums[2],
                    rest_minutes: nums[3],
                    overclock_count: nums[4],
                    overclock_minutes: nums[5],
                    focus_alerts: nums[6],
                    max_sat_minutes: nums[7],
                },
            );
        }
        ParsedCsv {
            days,
            valid_rows,
            invalid_rows,
        }
    }

    fn encode_csv(&self) -> String {
        let mut out = String::from(CSV_HEADER);
        out.push('\n');
        for (&date, &stats) in &self.days {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{},{}\n",
                date.format_iso(),
                stats.focus_count,
                stats.focus_minutes,
                stats.rest_count,
                stats.rest_minutes,
                stats.overclock_count,
                stats.overclock_minutes,
                stats.focus_alerts,
                stats.max_sat_minutes,
            ));
        }
        out
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        self.write_atomic(path, &format!("stats.{}.tmp", std::process::id()))?;
        let _ = fs::remove_file(pending_path(path));
        self.last_stamp.set(file_stamp(path));
        Ok(())
    }

    fn write_atomic(&self, target: &Path, tmp_name: &str) -> io::Result<()> {
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = target.with_file_name(tmp_name);
        fs::write(&tmp, self.encode_csv())?;
        for attempt in 0..3 {
            match fs::rename(&tmp, target) {
                Ok(()) => return Ok(()),
                Err(error) if attempt < 2 && is_transient_lock_error(&error) => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(error) => {
                    let _ = fs::remove_file(&tmp);
                    return Err(error);
                }
            }
        }
        unreachable!("loop returns on final attempt")
    }

    pub fn write_pending_backup(&self) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        let pending = pending_path(path);
        let tmp_name = format!("stats.pending.{}.tmp", std::process::id());
        let _ = self.write_atomic(&pending, &tmp_name);
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn flush_now(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        match self.save() {
            Ok(()) => {
                self.dirty = false;
                self.last_retry = None;
                Ok(())
            }
            Err(error) => {
                self.last_retry = Some(Instant::now());
                Err(error)
            }
        }
    }

    pub fn flush_if_dirty(&mut self, now: Instant) -> bool {
        if !self.dirty {
            return false;
        }
        if self
            .last_retry
            .is_some_and(|t| now.saturating_duration_since(t) < RETRY_INTERVAL)
        {
            return false;
        }
        self.flush_now().is_ok()
    }

    fn persist(&mut self) {
        self.dirty = true;
        if self.flush_now().is_err() {
            self.write_pending_backup();
        }
    }

    pub fn ensure_file(&self) -> io::Result<Option<PathBuf>> {
        let Some(path) = self.path.as_ref() else {
            return Ok(None);
        };
        if !path.exists() {
            self.save()?;
        }
        Ok(Some(path.clone()))
    }

    pub fn reload_from_disk(&mut self) -> bool {
        if self.dirty {
            return false;
        }
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        self.last_check = Some(Instant::now());
        let stamp = file_stamp(path);
        let Ok(content) = read_csv_text(path) else {
            return false;
        };
        let parsed = Self::parse_csv_with_report(&content);
        if parsed.valid_rows == 0 && parsed.invalid_rows > 0 && !self.days.is_empty() {
            return false;
        }
        self.last_stamp.set(stamp);
        if parsed.days != self.days {
            self.days = parsed.days;
            true
        } else {
            false
        }
    }

    pub fn reload_if_changed(&mut self, now: Instant) -> bool {
        if self.dirty {
            return false;
        }
        if self
            .last_check
            .is_some_and(|t| now.saturating_duration_since(t) < RELOAD_CHECK_INTERVAL)
        {
            return false;
        }
        self.last_check = Some(now);
        let Some(path) = self.path.as_ref() else {
            return false;
        };
        let Some(stamp) = file_stamp(path) else {
            return false;
        };
        if self.last_stamp.get() == Some(stamp) {
            return false;
        }
        self.reload_from_disk()
    }

    pub fn record_focus_complete(&mut self, date: Date, duration_min: u32, sat_minutes: u32) {
        self.reload_from_disk();
        let entry = self.days.entry(date).or_default();
        entry.focus_count = entry.focus_count.saturating_add(1);
        entry.focus_minutes = entry.focus_minutes.saturating_add(duration_min);
        entry.focus_alerts = entry.focus_alerts.saturating_add(1);
        entry.max_sat_minutes = entry.max_sat_minutes.max(sat_minutes);
        self.persist();
    }

    pub fn record_overclock_start(&mut self, date: Date) {
        self.reload_from_disk();
        let entry = self.days.entry(date).or_default();
        entry.overclock_count = entry.overclock_count.saturating_add(1);
        self.persist();
    }

    pub fn record_overclock_complete(&mut self, date: Date, duration_min: u32, sat_minutes: u32) {
        self.reload_from_disk();
        let entry = self.days.entry(date).or_default();
        entry.focus_minutes = entry.focus_minutes.saturating_add(duration_min);
        entry.overclock_minutes = entry.overclock_minutes.saturating_add(duration_min);
        entry.focus_alerts = entry.focus_alerts.saturating_add(1);
        entry.max_sat_minutes = entry.max_sat_minutes.max(sat_minutes);
        self.persist();
    }

    pub fn record_focus_early_end(
        &mut self,
        date: Date,
        elapsed_min: u32,
        overclock: bool,
        sat_minutes: u32,
    ) {
        if elapsed_min == 0 {
            return;
        }
        self.reload_from_disk();
        let entry = self.days.entry(date).or_default();
        entry.focus_minutes = entry.focus_minutes.saturating_add(elapsed_min);
        if overclock {
            entry.overclock_minutes = entry.overclock_minutes.saturating_add(elapsed_min);
        }
        entry.max_sat_minutes = entry.max_sat_minutes.max(sat_minutes);
        self.persist();
    }

    pub fn record_rest_complete(&mut self, date: Date, duration_min: u32) {
        self.reload_from_disk();
        let entry = self.days.entry(date).or_default();
        entry.rest_count = entry.rest_count.saturating_add(1);
        entry.rest_minutes = entry.rest_minutes.saturating_add(duration_min);
        self.persist();
    }

    pub fn reset_day(&mut self, date: Date) {
        self.reload_from_disk();
        if self.days.remove(&date).is_some() {
            self.persist();
        }
    }

    pub fn day(&self, date: Date) -> DayStats {
        self.days.get(&date).copied().unwrap_or_default()
    }

    pub fn today_summary(&self, today: Date) -> TodaySummary {
        self.day(today).summary()
    }

    pub fn last_7_days(&self, today: Date) -> [(Date, DayStats); 7] {
        let dates = today.last_days(7);
        std::array::from_fn(|i| {
            let date = dates[i];
            (date, self.day(date))
        })
    }
}

#[cfg(debug_assertions)]
const DEBUG_DIR_PREFIX: &str = "loopexit-clock-debug-";

#[cfg(debug_assertions)]
pub struct DebugStatsDir {
    dir: PathBuf,
}

#[cfg(debug_assertions)]
impl DebugStatsDir {
    pub fn create_seeded() -> io::Result<Self> {
        Self::create_seeded_in(
            &std::env::temp_dir(),
            std::process::id(),
            StatsStore::default_path().as_deref(),
        )
    }

    fn create_seeded_in(
        base_dir: &Path,
        pid: u32,
        source_csv: Option<&Path>,
    ) -> io::Result<Self> {
        Self::cleanup_stale_in(base_dir);
        let dir = base_dir.join(format!("{DEBUG_DIR_PREFIX}{pid}"));
        fs::create_dir_all(&dir)?;
        let guard = Self { dir };
        if let Some(src) = source_csv {
            let pending = pending_path(src);
            let seed = if pending.is_file() {
                Some(pending)
            } else if src.is_file() {
                Some(src.to_path_buf())
            } else {
                None
            };
            if let Some(seed) = seed {
                fs::copy(seed, guard.stats_path())?;
            }
        }
        Ok(guard)
    }

    fn cleanup_stale_in(base_dir: &Path) {
        let Ok(entries) = fs::read_dir(base_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(DEBUG_DIR_PREFIX))
                && path.is_dir()
            {
                let _ = fs::remove_dir_all(path);
            }
        }
    }

    pub fn stats_path(&self) -> PathBuf {
        self.dir.join("stats.csv")
    }
}

#[cfg(debug_assertions)]
impl Drop for DebugStatsDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn date_prev_day_handles_month_leap_and_year_boundaries() {
        assert_eq!(
            Date {
                year: 2026,
                month: 1,
                day: 1
            }
            .prev_day(),
            Date {
                year: 2025,
                month: 12,
                day: 31
            }
        );
        assert_eq!(
            Date {
                year: 2024,
                month: 3,
                day: 1
            }
            .prev_day(),
            Date {
                year: 2024,
                month: 2,
                day: 29
            }
        );
        assert_eq!(
            Date {
                year: 2025,
                month: 3,
                day: 1
            }
            .prev_day(),
            Date {
                year: 2025,
                month: 2,
                day: 28
            }
        );
        assert_eq!(
            Date::parse("2024-02-29").map(Date::format_md).as_deref(),
            Some("02/29")
        );
        assert_eq!(Date::parse("2025-02-29"), None);
        assert_eq!(Date::parse("2026-13-01"), None);
    }

    #[test]
    fn last_days_returns_chronological_window() {
        let today = Date {
            year: 2026,
            month: 3,
            day: 3,
        };
        let days = today.last_days(7);
        assert_eq!(days.len(), 7);
        assert_eq!(
            days[0],
            Date {
                year: 2026,
                month: 2,
                day: 25
            }
        );
        assert_eq!(days[6], today);
    }

    #[test]
    fn csv_roundtrip_and_malformed_lines_ignored() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("loopexit_stats_test_{nonce}"));
        let path = dir.join("stats.csv");
        let _ = fs::create_dir_all(&dir);

        let content = format!(
            "{CSV_HEADER}\n\
             2026-12-12,4,180,3,15,1,5,5,50\n\
             bad-line,1,2,3\n\
             2026-02-30,1,2,3,4,5,6,7,8\n\
             2026-12-13,2,95,2,10,1,5,3,50\n"
        );
        fs::write(&path, content).unwrap();

        let store = StatsStore::load_from(path.clone());
        let d1 = Date {
            year: 2026,
            month: 12,
            day: 12,
        };
        let d2 = Date {
            year: 2026,
            month: 12,
            day: 13,
        };
        assert_eq!(
            store.day(d1),
            DayStats {
                focus_count: 4,
                focus_minutes: 180,
                rest_count: 3,
                rest_minutes: 15,
                overclock_count: 1,
                overclock_minutes: 5,
                focus_alerts: 5,
                max_sat_minutes: 50,
            }
        );
        assert_eq!(store.day(d2).focus_count, 2);

        store.save().unwrap();
        let reloaded = StatsStore::load_from(path);
        assert_eq!(reloaded.day(d1), store.day(d1));
        assert_eq!(reloaded.day(d2), store.day(d2));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn study_rate_percent_rounding_and_zero_alerts() {
        assert_eq!(study_rate_percent(0, 0), None);
        assert_eq!(study_rate_percent(0, 3), Some(0));
        assert_eq!(study_rate_percent(1, 2), Some(50));
        assert_eq!(study_rate_percent(1, 3), Some(33));
        assert_eq!(study_rate_percent(2, 3), Some(67));
        assert_eq!(study_rate_percent(5, 4), Some(100));
    }

    #[test]
    fn rounded_minutes_rounds_at_30_seconds() {
        assert_eq!(rounded_minutes(0), 0);
        assert_eq!(rounded_minutes(29_999), 0);
        assert_eq!(rounded_minutes(30_000), 1);
        assert_eq!(rounded_minutes(89_999), 1);
        assert_eq!(rounded_minutes(90_000), 2);
    }

    #[test]
    fn recording_lifecycle_updates_counts_minutes_and_max_sat() {
        let mut store = StatsStore {
            path: None,
            days: BTreeMap::new(),
            dirty: false,
            last_retry: None,
            last_stamp: Cell::new(None),
            last_check: None,
        };
        let today = Date {
            year: 2026,
            month: 12,
            day: 13,
        };
        store.record_focus_complete(today, 45, 45);
        store.record_overclock_start(today);
        store.record_overclock_complete(today, 5, 50);
        store.record_rest_complete(today, 3);
        store.record_focus_early_end(today, 12, false, 12);
        store.record_focus_early_end(today, 0, false, 0);

        let stats = store.day(today);
        assert_eq!(stats.focus_count, 1);
        assert_eq!(stats.focus_minutes, 62);
        assert_eq!(stats.overclock_count, 1);
        assert_eq!(stats.overclock_minutes, 5);
        assert_eq!(stats.focus_alerts, 2);
        assert_eq!(stats.rest_count, 1);
        assert_eq!(stats.rest_minutes, 3);
        assert_eq!(stats.max_sat_minutes, 50);
        assert_eq!(stats.study_rate_percent(), Some(50));
    }

    #[test]
    fn reset_day_clears_only_target_date_and_persists() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("loopexit_stats_reset_{nonce}"));
        let path = dir.join("stats.csv");
        let _ = fs::create_dir_all(&dir);

        let yesterday = Date {
            year: 2026,
            month: 12,
            day: 12,
        };
        let today = Date {
            year: 2026,
            month: 12,
            day: 13,
        };

        let mut store = StatsStore::load_from(path.clone());
        store.record_focus_complete(yesterday, 45, 45);
        store.record_focus_complete(today, 45, 45);
        store.record_overclock_start(today);
        store.reset_day(today);

        assert_eq!(store.day(today), DayStats::default());
        assert_eq!(store.day(yesterday).focus_count, 1);

        let reloaded = StatsStore::load_from(path);
        assert_eq!(reloaded.day(today), DayStats::default());
        assert_eq!(reloaded.day(yesterday).focus_count, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_file_creates_csv_when_missing() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("loopexit_stats_ensure_{nonce}"));
        let path = dir.join("nested").join("stats.csv");
        let store = StatsStore::load_from(path.clone());
        assert!(!path.exists());

        let ensured = store.ensure_file().unwrap();
        assert_eq!(ensured.as_ref(), Some(&path));
        assert!(path.exists());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with(CSV_HEADER));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn locked_stats_file_retries_and_flushes_after_unlock() {
        use std::os::windows::fs::OpenOptionsExt;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("loopexit_stats_lock_{nonce}"));
        let path = dir.join("stats.csv");
        fs::create_dir_all(&dir).unwrap();

        let today = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        let mut store = StatsStore::load_from(path.clone());
        store.record_focus_complete(today, 45, 45);
        assert!(!store.is_dirty());

        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .unwrap();

        store.record_overclock_start(today);
        assert!(store.is_dirty());
        assert!(pending_path(&path).exists());

        // Throttled right after failure, then succeeds once lock is released.
        assert!(!store.flush_if_dirty(Instant::now()));
        drop(lock);
        assert!(store.flush_if_dirty(Instant::now() + RETRY_INTERVAL));
        assert!(!store.is_dirty());
        assert!(!pending_path(&path).exists());

        let reloaded = StatsStore::load_from(path);
        assert_eq!(reloaded.day(today).overclock_count, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn pending_backup_recovers_data_on_reload_after_exit_while_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("loopexit_stats_recover_{nonce}"));
        let path = dir.join("stats.csv");
        fs::create_dir_all(&dir).unwrap();

        let today = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        let mut store = StatsStore::load_from(path.clone());
        store.record_focus_complete(today, 45, 45);

        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        store.record_rest_complete(today, 5);
        assert!(store.is_dirty());
        drop(store);
        drop(lock);

        let recovered = StatsStore::load_from(path.clone());
        assert!(!recovered.is_dirty());
        assert!(!pending_path(&path).exists());
        assert_eq!(recovered.day(today).rest_count, 1);
        assert_eq!(recovered.day(today).rest_minutes, 5);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn date_parse_accepts_excel_slash_dot_chinese_us_and_datetime_formats() {
        let dec14 = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        let jan5 = Date {
            year: 2026,
            month: 1,
            day: 5,
        };
        assert_eq!(Date::parse("2026-12-14"), Some(dec14));
        assert_eq!(Date::parse("2026/12/14"), Some(dec14));
        assert_eq!(Date::parse("2026/1/5"), Some(jan5));
        assert_eq!(Date::parse("2026.12.14"), Some(dec14));
        assert_eq!(Date::parse("2026年12月14日"), Some(dec14));
        assert_eq!(Date::parse("2026年1月5"), Some(jan5));
        assert_eq!(Date::parse("12/14/2026"), Some(dec14));
        assert_eq!(Date::parse("14/12/2026"), Some(dec14));
        assert_eq!(Date::parse("\"2026/12/14 00:00:00\""), Some(dec14));
        assert_eq!(Date::parse("\u{FEFF}2026-12-14T08:30:00"), Some(dec14));

        assert_eq!(Date::parse("2026-12/14"), None);
        assert_eq!(Date::parse("2025/02/29"), None);
        assert_eq!(Date::parse("2026/13/01"), None);
        assert_eq!(Date::parse("2026/00/10"), None);
        assert_eq!(Date::parse("not-a-date"), None);
    }

    #[test]
    fn csv_parses_excel_edited_variants_bom_quotes_semicolon_crlf_and_trailing_commas() {
        let dec13 = Date {
            year: 2026,
            month: 12,
            day: 13,
        };
        let dec14 = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        let dec15 = Date {
            year: 2026,
            month: 12,
            day: 15,
        };
        let dec16 = Date {
            year: 2026,
            month: 12,
            day: 16,
        };

        let utf8_bom_csv = format!(
            "\u{FEFF}{CSV_HEADER},,\r\n\
             2026/12/13,1,45,1,3,0,0,1,45,,\r\n\
             \"2026/12/14\",2,\"1,200\",,5.0,6,30,8,65\r\n\
             2026-12-15;3;135;2;10;1;5;4;50\r\n"
        );
        let parsed = StatsStore::parse_csv(&utf8_bom_csv);
        assert_eq!(
            parsed.get(&dec13).copied(),
            Some(DayStats {
                focus_count: 1,
                focus_minutes: 45,
                rest_count: 1,
                rest_minutes: 3,
                overclock_count: 0,
                overclock_minutes: 0,
                focus_alerts: 1,
                max_sat_minutes: 45,
            })
        );
        assert_eq!(
            parsed.get(&dec14).copied(),
            Some(DayStats {
                focus_count: 2,
                focus_minutes: 1200,
                rest_count: 0,
                rest_minutes: 5,
                overclock_count: 6,
                overclock_minutes: 30,
                focus_alerts: 8,
                max_sat_minutes: 65,
            })
        );
        assert_eq!(parsed.get(&dec15).map(|d| d.focus_minutes), Some(135));

        // UTF-16 LE BOM + tab-delimited text (common Excel "Unicode Text" export).
        let tsv = "日期\tfocus\tfocus_m\trest\trest_m\toc\toc_m\talerts\tsat\r\n\
                   2026/12/16\t4\t180\t3\t15\t1\t5\t5\t50\r\n";
        let mut utf16_bytes = vec![0xFFu8, 0xFEu8];
        for unit in tsv.encode_utf16() {
            utf16_bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let decoded = decode_csv_bytes(&utf16_bytes);
        let tsv_parsed = StatsStore::parse_csv(&decoded);
        assert_eq!(tsv_parsed.get(&dec16).map(|d| d.focus_count), Some(4));

        // Non-whole decimal or negative values must still be rejected.
        assert_eq!(parse_u32_cell("45.5"), None);
        assert_eq!(parse_u32_cell("-1"), None);
    }

    #[test]
    fn csv_decodes_non_utf8_ansi_bytes_without_losing_rows() {
        let mut bytes = Vec::new();
        // Invalid UTF-8 bytes in a Chinese/ANSI header before valid ASCII data rows.
        bytes.extend_from_slice(&[0xC8, 0xD5, 0xC6, 0xDA]);
        bytes.extend_from_slice(
            b",focus_count,focus_minutes,rest_count,rest_minutes,overclock_count,overclock_minutes,focus_alerts,max_sat_minutes\r\n",
        );
        bytes.extend_from_slice(b"2026/12/14,2,120,2,5,6,30,8,65\r\n");

        let text = decode_csv_bytes(&bytes);
        let parsed = StatsStore::parse_csv(&text);
        let dec14 = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        assert_eq!(parsed.get(&dec14).map(|d| d.focus_minutes), Some(120));
    }

    #[test]
    fn external_edit_reloads_and_is_preserved_across_new_recordings() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("loopexit_stats_external_edit_{nonce}"));
        let path = dir.join("stats.csv");
        fs::create_dir_all(&dir).unwrap();

        let dec14 = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        let mut store = StatsStore::load_from(path.clone());
        store.record_focus_complete(dec14, 45, 45);
        assert_eq!(store.day(dec14).focus_count, 1);

        // Same byte length as the saved row, formatted with '/' like Excel.
        let edited = format!("{CSV_HEADER}\r\n2026/12/14,9,45,0,0,0,0,1,45\r\n");
        fs::write(&path, edited).unwrap();

        assert!(store.reload_from_disk());
        assert_eq!(store.day(dec14).focus_count, 9);

        // Recording new progress merges on top of external edits instead of clobbering them.
        let edited_again = format!("{CSV_HEADER}\r\n2026/12/14,5,200,1,5,0,0,5,50\r\n");
        fs::write(&path, edited_again).unwrap();
        store.record_focus_complete(dec14, 45, 45);
        assert_eq!(store.day(dec14).focus_count, 6);
        assert_eq!(store.day(dec14).focus_minutes, 245);

        // A completely unparseable file must not wipe existing in-memory stats.
        fs::write(&path, "corrupted-content-without-valid-rows\r\n").unwrap();
        assert!(!store.reload_from_disk());
        assert_eq!(store.day(dec14).focus_count, 6);

        // A valid header-only file intentionally clears stats.
        fs::write(&path, format!("{CSV_HEADER}\r\n")).unwrap();
        assert!(store.reload_from_disk());
        assert_eq!(store.day(dec14), DayStats::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_stats_dir_seeds_isolates_and_cleans_up_on_drop() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("loopexit_debug_dir_test_{nonce}"));
        let release_dir = root.join("release");
        let temp_base = root.join("temp");
        fs::create_dir_all(&release_dir).unwrap();
        fs::create_dir_all(&temp_base).unwrap();

        let release_csv = release_dir.join("stats.csv");
        let release_pending = pending_path(&release_csv);
        let stale_dir = temp_base.join(format!("{DEBUG_DIR_PREFIX}99999"));
        let unrelated_dir = temp_base.join("keep-me");
        fs::create_dir_all(&stale_dir).unwrap();
        fs::write(stale_dir.join("stats.csv"), "stale").unwrap();
        fs::create_dir_all(&unrelated_dir).unwrap();

        let dec14 = Date {
            year: 2026,
            month: 12,
            day: 14,
        };
        let csv_body = format!("{CSV_HEADER}\n2026-12-14,3,135,2,10,1,5,4,50\n");
        let pending_body = format!("{CSV_HEADER}\n2026-12-14,4,180,2,10,1,5,5,55\n");
        fs::write(&release_csv, &csv_body).unwrap();
        fs::write(&release_pending, &pending_body).unwrap();

        let debug_dir_path;
        {
            let guard = DebugStatsDir::create_seeded_in(&temp_base, 12345, Some(&release_csv))
                .unwrap();
            debug_dir_path = guard.dir.clone();
            assert!(!stale_dir.exists());
            assert!(unrelated_dir.exists());

            let mut debug_store = StatsStore::load_from(guard.stats_path());
            assert_eq!(debug_store.day(dec14).focus_count, 4);

            debug_store.record_focus_complete(dec14, 45, 60);
            assert_eq!(debug_store.day(dec14).focus_count, 5);
            assert_eq!(fs::read_to_string(&release_csv).unwrap(), csv_body);
            assert_eq!(fs::read_to_string(&release_pending).unwrap(), pending_body);

            // Simulate extra temp/pending file left in the debug folder.
            fs::write(debug_dir_path.join(PENDING_BACKUP_FILE), "extra").unwrap();
        }

        assert!(!debug_dir_path.exists());
        assert!(unrelated_dir.exists());

        // Missing source stats.csv still creates a clean isolated folder and cleans up on drop.
        let missing_csv = root.join("missing_release").join("stats.csv");
        let missing_dir_path;
        {
            let guard = DebugStatsDir::create_seeded_in(&temp_base, 23456, Some(&missing_csv))
                .unwrap();
            missing_dir_path = guard.dir.clone();
            assert!(missing_dir_path.exists());
            assert!(!guard.stats_path().exists());
        }
        assert!(!missing_dir_path.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
