use crate::config::PasswordEntry;
use crate::paths::{atomic_write_json, AppPaths};
use std::fs;
use std::sync::{Mutex, OnceLock};

fn store_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn load_passwords_unlocked(paths: &AppPaths) -> Result<Vec<PasswordEntry>, String> {
    if !paths.passwords_file.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(&paths.passwords_file)
        .map_err(|e| format!("读取 passwords.json 失败: {e}"))?;
    let mut entries: Vec<PasswordEntry> = serde_json::from_str(&content).unwrap_or_default();
    sort_entries(&mut entries);
    Ok(entries)
}

pub fn load_passwords(paths: &AppPaths) -> Result<Vec<PasswordEntry>, String> {
    let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    load_passwords_unlocked(paths)
}

pub fn save_passwords(paths: &AppPaths, entries: &mut [PasswordEntry]) -> Result<(), String> {
    let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    sort_entries(entries);
    atomic_write_json(&paths.passwords_file, &entries)
}

/// 添加或更新密码（去重，保留真实密码中的前导/尾随空格）；若已存在则保留历史 hits 并更新非空备注
pub fn upsert_password(
    paths: &AppPaths,
    password: String,
    note: String,
) -> Result<Vec<PasswordEntry>, String> {
    if password.is_empty() {
        return Err("密码不能为空".to_string());
    }
    let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = load_passwords_unlocked(paths)?;
    if let Some(existing) = entries.iter_mut().find(|e| e.password == password) {
        if !note.trim().is_empty() {
            existing.note = note.trim().to_string();
        }
    } else {
        entries.push(PasswordEntry {
            password,
            note: note.trim().to_string(),
            hits: 0,
            last_used: None,
        });
    }
    sort_entries(&mut entries);
    atomic_write_json(&paths.passwords_file, &entries)?;
    Ok(entries)
}

/// 记录一次密码命中（互斥锁保护读-改-写，累加 hits、更新本地时间 last_used；若不存在则按需写入）
pub fn record_password_hit(
    paths: &AppPaths,
    password: &str,
    note_if_new: &str,
    create_if_missing: bool,
) -> Result<Vec<PasswordEntry>, String> {
    if password.is_empty() {
        return load_passwords(paths);
    }
    let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = load_passwords_unlocked(paths)?;
    let now = now_local_timestamp_string();
    if let Some(existing) = entries.iter_mut().find(|e| e.password == password) {
        existing.hits = existing.hits.saturating_add(1);
        existing.last_used = Some(now);
        sort_entries(&mut entries);
        atomic_write_json(&paths.passwords_file, &entries)?;
    } else if create_if_missing {
        entries.push(PasswordEntry {
            password: password.to_string(),
            note: note_if_new.trim().to_string(),
            hits: 1,
            last_used: Some(now),
        });
        sort_entries(&mut entries);
        atomic_write_json(&paths.passwords_file, &entries)?;
    }
    Ok(entries)
}

pub fn remove_password(paths: &AppPaths, password: &str) -> Result<Vec<PasswordEntry>, String> {
    let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = load_passwords_unlocked(paths)?;
    entries.retain(|e| e.password != password);
    sort_entries(&mut entries);
    atomic_write_json(&paths.passwords_file, &entries)?;
    Ok(entries)
}

/// 批量导入文本（每行一条：支持 `密码`、`密码 # 备注`、`密码\t备注`），自动去重
pub fn bulk_import_passwords(
    paths: &AppPaths,
    raw_text: &str,
) -> Result<(Vec<PasswordEntry>, usize), String> {
    let _guard = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = load_passwords_unlocked(paths)?;
    let mut added_count = 0usize;

    for raw_line in raw_text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (pwd, note) = if let Some((p, n)) = line.split_once('\t') {
            (p.trim(), n.trim())
        } else if let Some((p, n)) = line.split_once(" #") {
            (p.trim(), n.trim())
        } else {
            (trimmed, "")
        };

        if pwd.is_empty() {
            continue;
        }

        if let Some(existing) = entries.iter_mut().find(|e| e.password == pwd) {
            if existing.note.is_empty() && !note.is_empty() {
                existing.note = note.to_string();
            }
        } else {
            entries.push(PasswordEntry {
                password: pwd.to_string(),
                note: note.to_string(),
                hits: 0,
                last_used: None,
            });
            added_count += 1;
        }
    }

    sort_entries(&mut entries);
    atomic_write_json(&paths.passwords_file, &entries)?;
    Ok((entries, added_count))
}

fn sort_entries(entries: &mut [PasswordEntry]) {
    entries.sort_by(|a, b| {
        b.hits
            .cmp(&a.hits)
            .then_with(|| b.last_used.cmp(&a.last_used))
            .then_with(|| a.password.cmp(&b.password))
    });
}

#[cfg(target_os = "windows")]
pub fn local_datetime_parts() -> (u16, u16, u16, u16, u16, u16) {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }
    let mut st = SystemTimeWin {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    (st.year, st.month, st.day, st.hour, st.minute, st.second)
}

#[cfg(not(target_os = "windows"))]
pub fn local_datetime_parts() -> (u16, u16, u16, u16, u16, u16) {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = (rem / 3600) as u16;
    let min = ((rem % 3600) / 60) as u16;
    let sec = (rem % 60) as u16;
    let (year, month, day) = civil_from_days(days as i64);
    (year as u16, month as u16, day as u16, hour, min, sec)
}

fn now_local_timestamp_string() -> String {
    let (year, month, day, hour, min, sec) = local_datetime_parts();
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}")
}

#[cfg(not(target_os = "windows"))]
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}
