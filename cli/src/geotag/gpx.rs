//! Local track loader for GPX, GPZ (V1/V2) and GPSL0 files.

use std::fs;
use std::path::Path;

use chrono::{DateTime, NaiveDateTime};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;

use crate::error::{CliError, Result};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackPoint {
    pub ts_ms: i64,
    pub lat: f64,
    pub lon: f64,
    pub alt: Option<f64>,
}

fn local_name(name: &[u8]) -> &[u8] {
    match name.iter().rposition(|&b| b == b':') {
        Some(pos) => &name[pos + 1..],
        None => name,
    }
}

fn has_gpsl0_magic(bytes: &[u8]) -> bool {
    // The real container uses "GPSL0\0\0\0"; accept the legacy/shorthand "GPL0" prefix too.
    bytes.starts_with(b"GPSL0") || bytes.starts_with(b"GPL0")
}

fn decode_gpsl0(bytes: &[u8]) -> Result<Vec<TrackPoint>> {
    let track = gpsl0_core::decode(bytes)
        .map_err(|e| CliError::Message(format!("Failed to decode GPSL0 track: {e}")))?;
    let n = track.t.len().min(track.lat.len()).min(track.lon.len());
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let alt = if track.meta.has_alt && i < track.alt.len() {
            Some(track.alt[i] as f64 / 10.0)
        } else {
            None
        };
        out.push(TrackPoint {
            ts_ms: track.t[i] as i64 * 1000,
            lat: track.lat[i] as f64 / 1e7,
            lon: track.lon[i] as f64 / 1e7,
            alt,
        });
    }
    Ok(out)
}

fn decode_gpz_points(bytes: &[u8]) -> Vec<TrackPoint> {
    let points = traceveil_etl::track::decode_gpz(bytes);
    points
        .into_iter()
        .map(|p| TrackPoint {
            ts_ms: p.timestamp as i64 * 1000,
            lat: p.lat_1e7 as f64 / 1e7,
            lon: p.lon_1e7 as f64 / 1e7,
            alt: Some(p.alt_1e1 as f64 / 10.0),
        })
        .collect()
}

fn parse_gpx_time_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.timestamp_millis());
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(ndt.and_utc().timestamp_millis());
        }
    }
    None
}

fn parse_trkpt_attrs(start: &BytesStart<'_>) -> Result<(f64, f64)> {
    let mut lat: Option<f64> = None;
    let mut lon: Option<f64> = None;
    for attr in start.attributes() {
        let attr =
            attr.map_err(|e| CliError::Message(format!("Invalid GPX <trkpt> attribute: {e}")))?;
        let key = attr.key.into_inner();
        let key_local = local_name(key);
        if key_local == b"lat" || key_local == b"lon" {
            let value = attr
                .unescape_value()
                .map_err(|e| CliError::Message(format!("Invalid GPX attribute value: {e}")))?;
            let v: f64 = value.trim().parse().map_err(|_| {
                CliError::Message(format!(
                    "Invalid GPX coordinate value '{}' in <trkpt>",
                    value.trim()
                ))
            })?;
            if key_local == b"lat" {
                lat = Some(v);
            } else {
                lon = Some(v);
            }
        }
    }
    match (lat, lon) {
        (Some(la), Some(lo)) => Ok((la, lo)),
        _ => Err(CliError::Message(
            "GPX <trkpt> is missing lat/lon attributes".to_string(),
        )),
    }
}

#[derive(Clone, Copy)]
enum Field {
    Ele,
    Time,
}

struct PartialPoint {
    lat: f64,
    lon: f64,
    ele: Option<f64>,
    time_ms: Option<i64>,
}

fn parse_gpx_xml(bytes: &[u8]) -> Result<Vec<TrackPoint>> {
    let mut reader = Reader::from_reader(bytes);
    let mut points = Vec::new();
    let mut in_trkpt = false;
    let mut trkpt_depth: usize = 0;
    let mut current: Option<PartialPoint> = None;
    let mut field: Option<(Field, String)> = None;

    loop {
        let event = reader
            .read_event()
            .map_err(|e| CliError::Message(format!("Invalid GPX XML: {e}")))?;
        match event {
            Event::Start(e) => {
                let name = local_name(e.name().into_inner());
                if name == b"trkpt" {
                    let (lat, lon) = parse_trkpt_attrs(&e)?;
                    in_trkpt = true;
                    trkpt_depth = 0;
                    field = None;
                    current = Some(PartialPoint {
                        lat,
                        lon,
                        ele: None,
                        time_ms: None,
                    });
                } else if in_trkpt {
                    trkpt_depth += 1;
                    if trkpt_depth == 1 {
                        if name == b"ele" {
                            field = Some((Field::Ele, String::new()));
                        } else if name == b"time" {
                            field = Some((Field::Time, String::new()));
                        }
                    }
                }
            }
            Event::Empty(e) => {
                let name = local_name(e.name().into_inner());
                if name == b"trkpt" {
                    // No child elements -> no timestamp, skip the point.
                    let _ = parse_trkpt_attrs(&e)?;
                }
                // Empty <ele/> or <time/> carry no text value.
            }
            Event::Text(e) => {
                if let Some((_, buf)) = field.as_mut() {
                    let text = e
                        .unescape()
                        .map_err(|err| CliError::Message(format!("Invalid GPX text: {err}")))?;
                    buf.push_str(&text);
                }
            }
            Event::CData(e) => {
                if let Some((_, buf)) = field.as_mut() {
                    buf.push_str(&String::from_utf8_lossy(&e));
                }
            }
            Event::End(e) => {
                let name = local_name(e.name().into_inner());
                if name == b"trkpt" && in_trkpt {
                    if let Some(p) = current.take() {
                        if let Some(ts_ms) = p.time_ms {
                            points.push(TrackPoint {
                                ts_ms,
                                lat: p.lat,
                                lon: p.lon,
                                alt: p.ele,
                            });
                        }
                    }
                    in_trkpt = false;
                    trkpt_depth = 0;
                    field = None;
                } else if in_trkpt {
                    if trkpt_depth == 1 {
                        match name {
                            b"ele" => {
                                if let Some((Field::Ele, buf)) = field.take() {
                                    if let Some(p) = current.as_mut() {
                                        if let Ok(v) = buf.trim().parse::<f64>() {
                                            p.ele = Some(v);
                                        }
                                    }
                                }
                            }
                            b"time" => {
                                if let Some((Field::Time, buf)) = field.take() {
                                    if let Some(p) = current.as_mut() {
                                        p.time_ms = parse_gpx_time_ms(&buf);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    trkpt_depth = trkpt_depth.saturating_sub(1);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(points)
}

/// Load a local GPX / GPZ / GPSL0 track file into timestamp-sorted points.
pub fn load_local_track_file(path: &Path) -> Result<Vec<TrackPoint>> {
    let bytes = fs::read(path)?;
    if has_gpsl0_magic(&bytes) {
        return decode_gpsl0(&bytes);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    if ext.as_deref() == Some("gpz") {
        return Ok(decode_gpz_points(&bytes));
    }
    let probe_bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let looks_xml = probe_bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .map(|b| b == b'<')
        .unwrap_or(false);
    if ext.as_deref() == Some("gpx") || looks_xml {
        return parse_gpx_xml(&bytes);
    }
    // Last chance: a GPZ stream stored under an unusual extension.
    let gpz = decode_gpz_points(&bytes);
    if !gpz.is_empty() {
        return Ok(gpz);
    }
    Err(CliError::Message(format!(
        "Unsupported or empty track file: {}",
        path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::TestTempDir;
    use chrono::Utc;
    use std::fs;
    use traceveil_etl::track::{encode_gpz_v2, GpsPoint};

    fn utc_ms(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32, ms: u32) -> i64 {
        use chrono::TimeZone;
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s)
            .unwrap()
            .timestamp_millis()
            + ms as i64
    }

    #[test]
    fn parses_gpx_with_fractional_seconds_negative_coords_and_optional_ele() {
        let dir = TestTempDir::new("gpx_xml");
        let gpx = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <trk><name>Test</name><trkseg>
    <trkpt lat="31.230416" lon="121.473701">
      <ele>12.5</ele>
      <time>2025-06-15T04:30:45.250Z</time>
    </trkpt>
    <trkpt lat="-33.868819" lon="-151.209296">
      <time>2025-06-15T12:00:00+08:00</time>
    </trkpt>
    <trkpt lat="0.0" lon="0.0">
      <ele>-3.5</ele>
    </trkpt>
  </trkseg></trk>
</gpx>"#;
        let path = dir.path().join("track.gpx");
        fs::write(&path, gpx).unwrap();

        let points = load_local_track_file(&path).unwrap();
        assert_eq!(points.len(), 2);

        let p0 = points[0];
        assert_eq!(p0.ts_ms, utc_ms(2025, 6, 15, 4, 30, 45, 250));
        assert!((p0.lat - 31.230416).abs() < 1e-9);
        assert!((p0.lon - 121.473701).abs() < 1e-9);
        assert_eq!(p0.alt, Some(12.5));

        let p1 = points[1];
        assert_eq!(p1.ts_ms, utc_ms(2025, 6, 15, 4, 0, 0, 0));
        assert!((p1.lat - (-33.868819)).abs() < 1e-9);
        assert!((p1.lon - (-151.209296)).abs() < 1e-9);
        assert_eq!(p1.alt, None);
    }

    #[test]
    fn parses_gpx_concatenated_and_empty_ele() {
        let gpx = r#"<gpx><trk><trkseg>
<trkpt lat="1.5" lon="-2.5"><ele>10.25</ele><time>2025-01-02T03:04:05.123456Z</time></trkpt>
<trkpt lat="1.6" lon="-2.6"><ele/><time>2025-01-02T03:04:06Z</time></trkpt>
</trkseg></trk></gpx>"#;
        let points = parse_gpx_xml(gpx.as_bytes()).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].alt, Some(10.25));
        assert_eq!(points[0].ts_ms, utc_ms(2025, 1, 2, 3, 4, 5, 123));
        assert_eq!(points[1].alt, None);
        assert_eq!(points[1].ts_ms, utc_ms(2025, 1, 2, 3, 4, 6, 0));
    }

    #[test]
    fn decodes_gpsl0_track_file() {
        let dir = TestTempDir::new("gpx_gpl0");
        let t = [1_700_000_000i32, 1_700_000_005];
        let lat = [312_304_100i32, 312_314_100];
        let lon = [1_214_737_000i32, 1_214_747_000];
        let alt = [150i32, 140];
        let bytes = gpsl0_core::encode(&t, &lat, &lon, &alt, &gpsl0_core::EncodeOptions::default())
            .unwrap();
        assert!(bytes.starts_with(b"GPSL0"));
        let path = dir.path().join("track.gpl0");
        fs::write(&path, &bytes).unwrap();

        let points = load_local_track_file(&path).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].ts_ms, 1_700_000_000_000);
        assert!((points[0].lat - 31.230410).abs() < 1e-6);
        assert!((points[0].lon - 121.473700).abs() < 1e-6);
        assert_eq!(points[0].alt, Some(15.0));
        assert_eq!(points[1].ts_ms, 1_700_000_005_000);
        assert_eq!(points[1].alt, Some(14.0));
    }

    #[test]
    fn decodes_gpz_track_file() {
        let dir = TestTempDir::new("gpx_gpz");
        let pts = vec![
            GpsPoint {
                timestamp: 1_700_000_000,
                lat_1e7: 312_304_100,
                lon_1e7: 1_214_737_000,
                alt_1e1: 150,
            },
            GpsPoint {
                timestamp: 1_700_000_005,
                lat_1e7: 312_314_100,
                lon_1e7: 1_214_747_000,
                alt_1e1: 145,
            },
        ];
        let bytes = encode_gpz_v2(&pts);
        let path = dir.path().join("track.gpz");
        fs::write(&path, &bytes).unwrap();

        let points = load_local_track_file(&path).unwrap();
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].ts_ms, 1_700_000_000_000);
        assert!((points[0].lat - 31.230410).abs() < 1e-9);
        assert!((points[0].lon - 121.473700).abs() < 1e-9);
        assert_eq!(points[0].alt, Some(15.0));
        assert_eq!(points[1].alt, Some(14.5));
    }
}
