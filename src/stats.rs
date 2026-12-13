use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::PathBuf;

#[cfg(windows)]
use windows_sys::Win32::Foundation::SYSTEMTIME;

const CSV_HEADER: &str = "date,focus_count,focus_minutes,rest_count,rest_minutes,overclock_count,overclock_minutes,focus_alerts,max_sat_minutes";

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
        let mut parts = s.trim().split('-');
        let year: i32 = parts.next()?.parse().ok()?;
        let month: u8 = parts.next()?.parse().ok()?;
        let day: u8 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || !(1..=12).contains(&month) {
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

pub struct StatsStore {
    path: Option<PathBuf>,
    days: BTreeMap<Date, DayStats>,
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

    pub fn load() -> Self {
        match Self::default_path() {
            Some(path) => Self::load_from(path),
            None => Self {
                path: None,
                days: BTreeMap::new(),
            },
        }
    }

    pub fn load_from(path: PathBuf) -> Self {
        let days = match fs::read_to_string(&path) {
            Ok(content) => Self::parse_csv(&content),
            Err(_) => BTreeMap::new(),
        };
        Self {
            path: Some(path),
            days,
        }
    }

    fn parse_csv(content: &str) -> BTreeMap<Date, DayStats> {
        let mut days = BTreeMap::new();
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("date,") {
                continue;
            }
            let mut cols = trimmed.split(',');
            let Some(date) = cols.next().and_then(Date::parse) else {
                continue;
            };
            let mut nums = [0u32; 8];
            let mut ok = true;
            for slot in &mut nums {
                let Some(val) = cols.next().and_then(|s| s.trim().parse::<u32>().ok()) else {
                    ok = false;
                    break;
                };
                *slot = val;
            }
            if !ok || cols.next().is_some() {
                continue;
            }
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
        days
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
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_file_name("stats.csv.tmp");
        fs::write(&tmp, self.encode_csv())?;
        fs::rename(&tmp, path)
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

    pub fn record_focus_complete(&mut self, date: Date, duration_min: u32, sat_minutes: u32) {
        let entry = self.days.entry(date).or_default();
        entry.focus_count = entry.focus_count.saturating_add(1);
        entry.focus_minutes = entry.focus_minutes.saturating_add(duration_min);
        entry.focus_alerts = entry.focus_alerts.saturating_add(1);
        entry.max_sat_minutes = entry.max_sat_minutes.max(sat_minutes);
        let _ = self.save();
    }

    pub fn record_overclock_start(&mut self, date: Date) {
        let entry = self.days.entry(date).or_default();
        entry.overclock_count = entry.overclock_count.saturating_add(1);
        let _ = self.save();
    }

    pub fn record_overclock_complete(&mut self, date: Date, duration_min: u32, sat_minutes: u32) {
        let entry = self.days.entry(date).or_default();
        entry.focus_minutes = entry.focus_minutes.saturating_add(duration_min);
        entry.overclock_minutes = entry.overclock_minutes.saturating_add(duration_min);
        entry.focus_alerts = entry.focus_alerts.saturating_add(1);
        entry.max_sat_minutes = entry.max_sat_minutes.max(sat_minutes);
        let _ = self.save();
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
        let entry = self.days.entry(date).or_default();
        entry.focus_minutes = entry.focus_minutes.saturating_add(elapsed_min);
        if overclock {
            entry.overclock_minutes = entry.overclock_minutes.saturating_add(elapsed_min);
        }
        entry.max_sat_minutes = entry.max_sat_minutes.max(sat_minutes);
        let _ = self.save();
    }

    pub fn record_rest_complete(&mut self, date: Date, duration_min: u32) {
        let entry = self.days.entry(date).or_default();
        entry.rest_count = entry.rest_count.saturating_add(1);
        entry.rest_minutes = entry.rest_minutes.saturating_add(duration_min);
        let _ = self.save();
    }

    pub fn reset_day(&mut self, date: Date) {
        if self.days.remove(&date).is_some() {
            let _ = self.save();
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
}
