//! Persistent `exiftool -stay_open True -@ -` fallback session.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use chrono::{DateTime, Datelike, Timelike, Utc};
use serde_json::Value;

use crate::error::{CliError, Result};
use crate::exif::{detect_file_kind, parse_exif_datetime_ms, FileKind, GpsWriteData, PhotoMeta};

pub struct ExifToolSession {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl ExifToolSession {
    /// Returns whether an `exiftool` executable can be spawned successfully.
    pub fn is_available() -> bool {
        Command::new("exiftool")
            .arg("-ver")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .map(|out| {
                out.status.success()
                    && !out.stdout.is_empty()
                    && out.stdout.iter().any(|b| b.is_ascii_digit())
            })
            .unwrap_or(false)
    }

    /// Spawn a persistent ExifTool session in stay-open mode.
    pub fn new() -> Result<Self> {
        let mut child = Command::new("exiftool")
            .args(["-stay_open", "True", "-@", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| CliError::Message(format!("Failed to spawn exiftool: {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| CliError::Message("Failed to capture exiftool stdin".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CliError::Message("Failed to capture exiftool stdout".to_string()))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    /// Alias for [`ExifToolSession::new`].
    pub fn spawn() -> Result<Self> {
        Self::new()
    }

    fn send_and_execute(&mut self, args: &[String]) -> Result<Vec<String>> {
        for arg in args {
            writeln!(self.stdin, "{arg}")
                .map_err(|e| CliError::Message(format!("Failed to write to exiftool: {e}")))?;
        }
        writeln!(self.stdin, "-execute")
            .map_err(|e| CliError::Message(format!("Failed to write to exiftool: {e}")))?;
        self.stdin
            .flush()
            .map_err(|e| CliError::Message(format!("Failed to flush exiftool stdin: {e}")))?;

        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let n = self
                .stdout
                .read_line(&mut line)
                .map_err(|e| CliError::Message(format!("Failed to read from exiftool: {e}")))?;
            if n == 0 {
                return Err(CliError::Message(
                    "exiftool exited unexpectedly before reporting {ready}".to_string(),
                ));
            }
            let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
            if trimmed == "{ready}" {
                break;
            }
            lines.push(trimmed);
        }
        Ok(lines)
    }

    /// Batch-probe metadata for files via one persistent ExifTool command.
    pub fn probe_metadata(
        &mut self,
        paths: &[PathBuf],
        fallback_tz_offset_sec: i32,
    ) -> Result<Vec<PhotoMeta>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut args: Vec<String> = vec![
            "-charset".to_string(),
            "filename=UTF8".to_string(),
            "-j".to_string(),
            "-n".to_string(),
            "-DateTimeOriginal".to_string(),
            "-OffsetTimeOriginal".to_string(),
            "-SubSecTimeOriginal".to_string(),
            "-CreateDate".to_string(),
            "-GPSLatitude".to_string(),
            "-DateTimeDigitized".to_string(),
            "-OffsetTimeDigitized".to_string(),
            "-SubSecTimeDigitized".to_string(),
            "-DateTime".to_string(),
            "-OffsetTime".to_string(),
            "-SubSecTime".to_string(),
        ];
        for p in paths {
            args.push(p.to_string_lossy().into_owned());
        }

        let lines = self.send_and_execute(&args)?;
        parse_probe_lines(&lines, paths, fallback_tz_offset_sec)
    }

    /// Write pre-interpolated GPS tags to a single file through the persistent session.
    pub fn write_gps(
        &mut self,
        path: &Path,
        gps: &GpsWriteData,
        preserve_mtime: bool,
    ) -> Result<()> {
        let args = build_write_args(path, gps, preserve_mtime);
        let lines = self.send_and_execute(&args)?;
        let failed = lines.iter().any(|l| {
            let t = l.trim();
            t.starts_with("Error:")
                || t.contains("0 image files updated")
                || t.contains("weren't updated due to errors")
        });
        if failed {
            return Err(CliError::Message(format!(
                "exiftool failed for {}: {}",
                path.display(),
                lines.join("; ")
            )));
        }
        Ok(())
    }
}

impl Drop for ExifToolSession {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "-stay_open");
        let _ = writeln!(self.stdin, "False");
        let _ = self.stdin.flush();
        let _ = self.child.wait();
    }
}

fn json_scalar(obj: &Value, key: &str) -> Option<String> {
    match obj.get(key)? {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn json_number(obj: &Value, key: &str) -> Option<f64> {
    match obj.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|v| v.is_finite())
}

fn first_scalar(obj: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| json_scalar(obj, k))
}

/// Parse ExifTool's `-j` output lines (without the trailing `{ready}`) into `PhotoMeta`.
fn parse_probe_lines(
    lines: &[String],
    paths: &[PathBuf],
    fallback_tz_offset_sec: i32,
) -> Result<Vec<PhotoMeta>> {
    let joined = lines.join("\n");
    let start = joined
        .find('[')
        .ok_or_else(|| CliError::Message(format!("exiftool returned no JSON: {joined}")))?;
    let end = joined
        .rfind(']')
        .ok_or_else(|| CliError::Message(format!("exiftool returned malformed JSON: {joined}")))?;
    if end < start {
        return Err(CliError::Message(format!(
            "exiftool returned malformed JSON: {joined}"
        )));
    }
    let parsed: Vec<Value> = serde_json::from_str(&joined[start..=end])
        .map_err(|e| CliError::Message(format!("Failed to parse exiftool JSON: {e}")))?;

    let mut out = Vec::with_capacity(paths.len());
    for (i, path) in paths.iter().enumerate() {
        let obj_opt = if parsed.len() == paths.len() {
            parsed.get(i)
        } else {
            let path_str = path.to_string_lossy();
            parsed.iter().find(|obj| {
                obj.get("SourceFile")
                    .and_then(|v| v.as_str())
                    .map(|s| s == path_str || s.replace('\\', "/") == path_str.replace('\\', "/"))
                    .unwrap_or(false)
            })
        };

        let kind = detect_file_kind(path).unwrap_or(FileKind::Other);
        let Some(obj) = obj_opt else {
            out.push(PhotoMeta {
                path: path.clone(),
                kind,
                capture_utc_ms: None,
                raw_datetime: None,
                offset_str: None,
                subsec: None,
                has_gps: false,
            });
            continue;
        };

        let raw_datetime = first_scalar(
            obj,
            &[
                "DateTimeOriginal",
                "CreateDate",
                "DateTimeDigitized",
                "DateTime",
            ],
        );
        let offset_str = first_scalar(
            obj,
            &["OffsetTimeOriginal", "OffsetTimeDigitized", "OffsetTime"],
        );
        let subsec = first_scalar(
            obj,
            &["SubSecTimeOriginal", "SubSecTimeDigitized", "SubSecTime"],
        );
        let capture_utc_ms = raw_datetime.as_deref().and_then(|dt| {
            parse_exif_datetime_ms(
                dt,
                offset_str.as_deref(),
                subsec.as_deref(),
                fallback_tz_offset_sec,
            )
        });
        let has_gps = json_number(obj, "GPSLatitude").is_some();

        out.push(PhotoMeta {
            path: path.clone(),
            kind,
            capture_utc_ms,
            raw_datetime,
            offset_str,
            subsec,
            has_gps,
        });
    }
    Ok(out)
}

fn build_write_args(path: &Path, gps: &GpsWriteData, preserve_mtime: bool) -> Vec<String> {
    let dt = DateTime::<Utc>::from_timestamp_millis(gps.utc_ms)
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).expect("epoch is valid"));
    let date_str = format!("{:04}:{:02}:{:02}", dt.year(), dt.month(), dt.day());
    let ms = dt.timestamp_subsec_millis();
    let time_str = if ms != 0 {
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            dt.hour(),
            dt.minute(),
            dt.second(),
            ms
        )
    } else {
        format!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second())
    };

    let mut args = vec!["-overwrite_original".to_string()];
    if preserve_mtime {
        args.push("-P".to_string());
    }
    args.push("-charset".to_string());
    args.push("filename=UTF8".to_string());
    args.push(format!("-GPSLatitude={:.8}", gps.lat.abs()));
    args.push(format!(
        "-GPSLatitudeRef={}",
        if gps.lat < 0.0 { "S" } else { "N" }
    ));
    args.push(format!("-GPSLongitude={:.8}", gps.lon.abs()));
    args.push(format!(
        "-GPSLongitudeRef={}",
        if gps.lon < 0.0 { "W" } else { "E" }
    ));
    if let Some(alt) = gps.alt {
        args.push(format!("-GPSAltitude={:.2}", alt.abs()));
        args.push(format!(
            "-GPSAltitudeRef={}",
            if alt < 0.0 {
                "Below Sea Level"
            } else {
                "Above Sea Level"
            }
        ));
    }
    args.push(format!("-GPSDateStamp={date_str}"));
    args.push(format!("-GPSTimeStamp={time_str}"));
    args.push("-GPSMapDatum=WGS-84".to_string());
    args.push(path.to_string_lossy().into_owned());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_probe_json_with_fallbacks() {
        let lines = vec![
            "[{".to_string(),
            "\"SourceFile\":\"a.jpg\",".to_string(),
            "\"DateTimeOriginal\":\"2025:06:15 12:30:45\",".to_string(),
            "\"OffsetTimeOriginal\":\"+08:00\",".to_string(),
            "\"SubSecTimeOriginal\":\"243\",".to_string(),
            "\"GPSLatitude\":31.2304".to_string(),
            "},{".to_string(),
            "\"SourceFile\":\"b.cr3\",".to_string(),
            "\"CreateDate\":\"2025:06:16 01:02:03\",".to_string(),
            "\"GPSLatitude\":-33.8688".to_string(),
            "}]".to_string(),
        ];
        let paths = vec![PathBuf::from("a.jpg"), PathBuf::from("b.cr3")];
        let metas = parse_probe_lines(&lines, &paths, 0).unwrap();
        assert_eq!(metas.len(), 2);
        let expected = chrono::DateTime::parse_from_rfc3339("2025-06-15T04:30:45.243Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(metas[0].capture_utc_ms, Some(expected));
        assert_eq!(
            metas[0].raw_datetime.as_deref(),
            Some("2025:06:15 12:30:45")
        );
        assert_eq!(metas[0].offset_str.as_deref(), Some("+08:00"));
        assert_eq!(metas[0].subsec.as_deref(), Some("243"));
        assert!(metas[0].has_gps);
        assert_eq!(
            metas[1].raw_datetime.as_deref(),
            Some("2025:06:16 01:02:03")
        );
        assert!(metas[1].has_gps);
        assert_eq!(
            metas[1].capture_utc_ms,
            Some(
                chrono::DateTime::parse_from_rfc3339("2025-06-16T01:02:03Z")
                    .unwrap()
                    .timestamp_millis()
            )
        );
    }

    #[test]
    fn build_write_args_formats_exact_gps_values() {
        let gps = GpsWriteData {
            lat: -33.868819,
            lon: 151.209296,
            alt: Some(-12.34),
            utc_ms: chrono::DateTime::parse_from_rfc3339("2025-06-15T04:30:45.250Z")
                .unwrap()
                .timestamp_millis(),
        };
        let args = build_write_args(Path::new("photo.jpg"), &gps, true);
        assert!(args.contains(&"-overwrite_original".to_string()));
        assert!(args.contains(&"-P".to_string()));
        assert!(args.contains(&"-GPSLatitude=33.86881900".to_string()));
        assert!(args.contains(&"-GPSLatitudeRef=S".to_string()));
        assert!(args.contains(&"-GPSLongitude=151.20929600".to_string()));
        assert!(args.contains(&"-GPSLongitudeRef=E".to_string()));
        assert!(args.contains(&"-GPSAltitude=12.34".to_string()));
        assert!(args.contains(&"-GPSAltitudeRef=Below Sea Level".to_string()));
        assert!(args.contains(&"-GPSDateStamp=2025:06:15".to_string()));
        assert!(args.contains(&"-GPSTimeStamp=04:30:45.250".to_string()));
        assert!(args.contains(&"-GPSMapDatum=WGS-84".to_string()));
        assert_eq!(args.last().map(|s| s.as_str()), Some("photo.jpg"));
    }

    #[test]
    fn exiftool_session_roundtrip_if_available() {
        if !ExifToolSession::is_available() {
            return;
        }
        use crate::exif::TestTempDir;
        use base64::Engine;

        const TINY_JPEG_B64: &str = "/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////wgALCAABAAEBAREA/8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxA=";
        let dir = TestTempDir::new("fallback");
        let path = dir.path().join("tiny.jpg");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(TINY_JPEG_B64)
            .unwrap();
        std::fs::write(&path, bytes).unwrap();

        // Give the JPEG an EXIF capture time through a separate ExifTool invocation.
        let status = Command::new("exiftool")
            .args([
                "-overwrite_original",
                "-DateTimeOriginal=2025:06:15 12:30:45",
                "-OffsetTimeOriginal=+08:00",
                "-SubSecTimeOriginal=243",
            ])
            .arg(&path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());

        let mut session = ExifToolSession::new().unwrap();
        let probed = session
            .probe_metadata(std::slice::from_ref(&path), 0)
            .unwrap();
        assert_eq!(probed.len(), 1);
        let expected = chrono::DateTime::parse_from_rfc3339("2025-06-15T04:30:45.243Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(probed[0].capture_utc_ms, Some(expected));
        assert_eq!(probed[0].offset_str.as_deref(), Some("+08:00"));
        assert_eq!(probed[0].subsec.as_deref(), Some("243"));
        assert!(!probed[0].has_gps);

        let gps = GpsWriteData {
            lat: -33.868819,
            lon: 151.209296,
            alt: Some(-5.5),
            utc_ms: expected,
        };
        session.write_gps(&path, &gps, false).unwrap();
        drop(session);

        // Verify raw GPS tags through a fresh probe process.
        let mut session = ExifToolSession::new().unwrap();
        let probed2 = session.probe_metadata(&[path], 0).unwrap();
        assert!(probed2[0].has_gps);
        assert_eq!(probed2[0].capture_utc_ms, Some(expected));
    }
}
