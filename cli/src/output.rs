use std::io::{self, IsTerminal, Write};

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::error::{CliError, Result};

pub fn is_json_output(json: bool, pretty: bool) -> bool {
    if json {
        return true;
    }
    if pretty {
        return false;
    }
    !io::stdout().is_terminal()
}

pub fn write_json<T: Serialize + ?Sized>(data: &T, pretty: bool) -> Result<()> {
    let s = if pretty {
        serde_json::to_string_pretty(data)
    } else {
        serde_json::to_string(data)
    }
    .map_err(|e| CliError::Message(format!("JSON serialization failed: {e}")))?;
    let mut out = io::stdout().lock();
    writeln!(out, "{s}")?;
    Ok(())
}

pub fn format_duration_human(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let rem = s % 60;
    if h > 0 {
        format!("{h}h{m}m")
    } else if m > 0 {
        format!("{m}m{rem}s")
    } else {
        format!("{rem}s")
    }
}

pub fn to_iso_utc(ts: i64) -> String {
    DateTime::<Utc>::from_timestamp(ts, 0)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

pub fn to_iso_utc_opt(ts: i64) -> Option<String> {
    if ts <= 0 {
        return None;
    }
    Some(to_iso_utc(ts))
}

pub fn parse_timestamp_flag(raw: &str) -> Result<i64> {
    let trimmed = raw.trim();
    if !trimmed.is_empty()
        && trimmed.chars().all(|c| c.is_ascii_digit() || c == '.')
        && trimmed.chars().filter(|&c| c == '.').count() <= 1
        && trimmed != "."
    {
        if let Ok(n) = trimmed.parse::<f64>() {
            if n.is_finite() {
                let sec = if n > 1e12 { n / 1000.0 } else { n };
                return Ok(sec.floor() as i64);
            }
        }
    }

    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.timestamp());
    }
    // Also accept space-separated ISO-like strings or date-only YYYY-MM-DD
    if let Ok(d) = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        if let Some(ndt) = d.and_hms_opt(0, 0, 0) {
            return Ok(ndt.and_utc().timestamp());
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
    ] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            use chrono::TimeZone;
            if let Some(dt) = chrono::Local.from_local_datetime(&ndt).earliest() {
                return Ok(dt.timestamp());
            }
        }
    }

    Err(CliError::Message(format!(
        "Invalid timestamp \"{raw}\". Use ISO-8601 (e.g. 2025-10-03T14:30:00+08:00) or Unix seconds."
    )))
}

pub fn print_error(err: &CliError, json_mode: bool) {
    let code = err.error_code();
    let message = err.to_string();
    if json_mode {
        let obj = serde_json::json!({ "error": code, "message": message });
        let _ = writeln!(io::stdout(), "{obj}");
    } else {
        let _ = writeln!(io::stderr(), "Error [{code}]: {message}");
    }
}
