//! Photo geotagging orchestrator: scan, probe, filter, match against tracks, and tag.

pub mod dateexpr;
pub mod gpx;
pub mod matcher;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use serde::Serialize;
use walkdir::WalkDir;

use crate::error::{CliError, Result};
use crate::exif::{
    self, jpeg, tiff, ExifToolSession, FileKind, GpsWriteData, PhotoMeta, WriteEngine,
};
use crate::geotag::gpx::load_local_track_file;
use crate::geotag::matcher::{cluster_time_ranges, MatchMode, MatchedLocation, TrackTimeline};

pub use dateexpr::DateExpression;
pub use gpx::TrackPoint;

/// Default clustering gap between photo sessions (6 hours).
pub const DEFAULT_SPLIT_GAP_S: i64 = 21_600;
/// Default padding added around each clustered range (1 hour).
pub const DEFAULT_RANGE_PAD_S: i64 = 3_600;

#[derive(Debug, Clone)]
pub struct FetchedTrack {
    pub id: String,
    pub title: String,
    pub points: Vec<TrackPoint>,
}

pub trait TrackSource: Sync {
    fn fetch_for_ranges(&self, ranges: &[(i64, i64)]) -> Result<Vec<FetchedTrack>>;
}

#[derive(Debug, Clone)]
pub struct GeotagOptions {
    pub inputs: Vec<PathBuf>,
    pub gpx_files: Vec<PathBuf>,
    pub filter_expr: Option<String>,
    pub fallback_tz_offset_sec: i32,
    pub time_offset_s: f64,
    pub max_gap_s: i64,
    pub max_nearest_s: i64,
    pub force: bool,
    pub dry_run: bool,
    pub allow_fallback: bool,
    pub preserve_mtime: bool,
    pub concurrency: usize,
    pub show_progress: bool,
}

impl Default for GeotagOptions {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            gpx_files: Vec::new(),
            filter_expr: None,
            fallback_tz_offset_sec: 0,
            time_offset_s: 0.0,
            max_gap_s: 300,
            max_nearest_s: 60,
            force: false,
            dry_run: false,
            allow_fallback: true,
            preserve_mtime: true,
            concurrency: 0, // 0 = use rayon's default thread pool
            show_progress: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GeotagItem {
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<FileKind>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<WriteEngine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utc_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_mode: Option<MatchMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delta_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GeotagError {
    pub path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<FileKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine: Option<WriteEngine>,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GeotagReport {
    pub scanned: usize,
    pub skipped_existing_gps: usize,
    pub skipped_filtered: usize,
    pub skipped_no_time: usize,
    pub skipped_no_match: usize,
    pub tagged_tiff_append: usize,
    pub tagged_jpeg_app1: usize,
    pub tagged_exiftool: usize,
    pub failed: usize,
    pub tracks_used: usize,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<GeotagItem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<GeotagError>,
}

struct MatchedPhoto {
    meta: PhotoMeta,
    location: MatchedLocation,
    gps: GpsWriteData,
}

enum NativeOutcome {
    Tagged(WriteEngine),
    NeedsFallback,
    Failed(String),
}

fn engine_for_kind(kind: FileKind) -> WriteEngine {
    match kind {
        FileKind::TiffRaw => WriteEngine::TiffAppend,
        FileKind::Jpeg => WriteEngine::JpegApp1,
        FileKind::Other => WriteEngine::ExifToolFallback,
    }
}

fn collect_candidates(inputs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for input in inputs {
        let md = std::fs::metadata(input).map_err(|e| {
            CliError::Message(format!("Cannot access input {}: {e}", input.display()))
        })?;
        if md.is_dir() {
            for entry in WalkDir::new(input).follow_links(false) {
                let Ok(entry) = entry else { continue };
                if entry.file_type().is_file() && exif::is_candidate_photo_ext(entry.path()) {
                    out.push(entry.path().to_path_buf());
                }
            }
        } else if md.is_file() {
            let include = exif::is_candidate_photo_ext(input)
                || exif::detect_file_kind(input)
                    .map(|k| k != FileKind::Other)
                    .unwrap_or(true);
            if include {
                out.push(input.clone());
            }
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn build_pool(concurrency: usize) -> Result<Option<rayon::ThreadPool>> {
    if concurrency == 0 {
        return Ok(None);
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(concurrency)
        .build()
        .map_err(|e| CliError::Message(format!("Failed to build thread pool: {e}")))?;
    Ok(Some(pool))
}

/// Run the full geotag pipeline according to `opts`.
pub fn run_geotag(source: Option<&dyn TrackSource>, opts: &GeotagOptions) -> Result<GeotagReport> {
    let started = Instant::now();
    let mut report = GeotagReport::default();

    // Validate the filter expression before doing any I/O.
    let filter = match opts.filter_expr.as_deref() {
        Some(expr) if !expr.trim().is_empty() => Some(DateExpression::parse(expr)?),
        _ => None,
    };

    // Step 1: collect candidate photo files.
    let candidates = collect_candidates(&opts.inputs)?;
    report.scanned = candidates.len();
    if candidates.is_empty() {
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        return Ok(report);
    }

    let pool = build_pool(opts.concurrency)?;

    // Step 2: parallel header probe.
    let probe_results: Vec<Result<PhotoMeta>> = match &pool {
        Some(p) => p.install(|| {
            candidates
                .par_iter()
                .map(|path| exif::probe_photo(path, opts.fallback_tz_offset_sec))
                .collect()
        }),
        None => candidates
            .par_iter()
            .map(|path| exif::probe_photo(path, opts.fallback_tz_offset_sec))
            .collect(),
    };

    let mut metas: Vec<PhotoMeta> = Vec::with_capacity(candidates.len());
    for (res, path) in probe_results.into_iter().zip(candidates.iter()) {
        match res {
            Ok(meta) => metas.push(meta),
            Err(e) => {
                report.failed += 1;
                report.errors.push(GeotagError {
                    path: path.clone(),
                    kind: None,
                    engine: None,
                    message: e.to_string(),
                });
            }
        }
    }

    // Optional ExifTool batch probe for non-native (`Other`) formats.
    let mut session: Option<ExifToolSession> = None;
    let other_paths: Vec<PathBuf> = metas
        .iter()
        .filter(|m| m.kind == FileKind::Other && m.capture_utc_ms.is_none())
        .map(|m| m.path.clone())
        .collect();
    if opts.allow_fallback && !other_paths.is_empty() && ExifToolSession::is_available() {
        let mut sess = ExifToolSession::new()?;
        let probed = sess.probe_metadata(&other_paths, opts.fallback_tz_offset_sec)?;
        let probed_by_path: HashMap<PathBuf, PhotoMeta> =
            probed.into_iter().map(|m| (m.path.clone(), m)).collect();
        for m in metas.iter_mut() {
            if m.kind == FileKind::Other {
                if let Some(pm) = probed_by_path.get(&m.path) {
                    m.capture_utc_ms = pm.capture_utc_ms;
                    m.raw_datetime = pm.raw_datetime.clone();
                    m.offset_str = pm.offset_str.clone();
                    m.subsec = pm.subsec.clone();
                    m.has_gps = pm.has_gps;
                }
            }
        }
        session = Some(sess);
    }

    // Step 3: apply --filter (on time-offset-corrected EXIF capture time) and skip existing GPS.
    let offset_ms = (opts.time_offset_s * 1000.0).round() as i64;
    let mut eligible: Vec<PhotoMeta> = Vec::new();
    for meta in metas {
        let Some(capture_ms) = meta.capture_utc_ms else {
            report.skipped_no_time += 1;
            continue;
        };
        let tz_sec = meta
            .offset_str
            .as_deref()
            .and_then(exif::parse_offset_seconds)
            .unwrap_or(opts.fallback_tz_offset_sec);
        let corrected_ms = capture_ms + offset_ms;
        if let Some(expr) = &filter {
            if !expr.evaluate_utc_ms(corrected_ms, tz_sec) {
                report.skipped_filtered += 1;
                continue;
            }
        }
        if meta.has_gps && !opts.force {
            report.skipped_existing_gps += 1;
            continue;
        }
        eligible.push(meta);
    }

    // Step 4: load tracks from local GPX files, or fetch ranges from the track source.
    let target_times: Vec<i64> = eligible
        .iter()
        .map(|m| m.capture_utc_ms.unwrap_or(0) + offset_ms)
        .collect();

    let mut tracks: Vec<FetchedTrack> = Vec::new();
    if !opts.gpx_files.is_empty() {
        for path in &opts.gpx_files {
            let points = load_local_track_file(path)?;
            let title = path
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| path.display().to_string());
            let id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| title.clone());
            tracks.push(FetchedTrack { id, title, points });
        }
    } else if let Some(src) = source {
        if !target_times.is_empty() {
            let ranges =
                cluster_time_ranges(&target_times, DEFAULT_SPLIT_GAP_S, DEFAULT_RANGE_PAD_S);
            tracks = src.fetch_for_ranges(&ranges)?;
        }
    } else if !eligible.is_empty() {
        return Err(CliError::InvalidArgs(
            "geotag requires either --gpx files or a track source".to_string(),
        ));
    }
    report.tracks_used = tracks.len();
    let all_points: Vec<TrackPoint> = tracks.into_iter().flat_map(|track| track.points).collect();
    let timeline = TrackTimeline::from_points(all_points);

    // Step 5: match each photo against the timeline.
    let mut matched: Vec<MatchedPhoto> = Vec::new();
    for (meta, target_ms) in eligible.into_iter().zip(target_times) {
        match timeline.interpolate(target_ms, opts.max_gap_s, opts.max_nearest_s) {
            Some(location) => {
                let gps = GpsWriteData {
                    lat: location.lat,
                    lon: location.lon,
                    alt: location.alt,
                    utc_ms: target_ms,
                };
                matched.push(MatchedPhoto {
                    meta,
                    location,
                    gps,
                });
            }
            None => report.skipped_no_match += 1,
        }
    }

    // Step 6: dry-run or write.
    if opts.dry_run {
        for mp in &matched {
            report.items.push(GeotagItem {
                path: mp.meta.path.clone(),
                kind: Some(mp.meta.kind),
                status: "would_tag".to_string(),
                engine: Some(engine_for_kind(mp.meta.kind)),
                lat: Some(mp.gps.lat),
                lon: Some(mp.gps.lon),
                alt: mp.gps.alt,
                utc_ms: Some(mp.gps.utc_ms),
                match_mode: Some(mp.location.mode),
                delta_ms: Some(mp.location.delta_ms),
                error: None,
            });
        }
        report.elapsed_ms = started.elapsed().as_millis() as u64;
        return Ok(report);
    }

    let pb = if opts.show_progress && !matched.is_empty() {
        let bar = ProgressBar::new(matched.len() as u64);
        if let Ok(style) = ProgressStyle::with_template("{bar:40} {pos}/{len} {msg}") {
            bar.set_style(style);
        }
        bar.set_message("geotagging");
        Some(bar)
    } else {
        None
    };

    let mut native: Vec<MatchedPhoto> = Vec::new();
    let mut fallback_queue: Vec<MatchedPhoto> = Vec::new();
    for mp in matched {
        match mp.meta.kind {
            FileKind::TiffRaw | FileKind::Jpeg => native.push(mp),
            FileKind::Other => fallback_queue.push(mp),
        }
    }

    // Native TIFF/JPEG writes in parallel.
    let preserve_mtime = opts.preserve_mtime;
    let pb_ref = pb.as_ref();
    let run_native = || -> Vec<(MatchedPhoto, NativeOutcome)> {
        native
            .into_par_iter()
            .map(|mp| {
                let outcome = match mp.meta.kind {
                    FileKind::TiffRaw => {
                        match tiff::patch_tiff_file_append_only(
                            &mp.meta.path,
                            &mp.gps,
                            preserve_mtime,
                        ) {
                            Ok(()) => NativeOutcome::Tagged(WriteEngine::TiffAppend),
                            Err(e) => NativeOutcome::Failed(e.to_string()),
                        }
                    }
                    FileKind::Jpeg => {
                        match jpeg::patch_jpeg_file(&mp.meta.path, &mp.gps, preserve_mtime) {
                            Ok(true) => NativeOutcome::Tagged(WriteEngine::JpegApp1),
                            Ok(false) => NativeOutcome::NeedsFallback,
                            Err(e) => NativeOutcome::Failed(e.to_string()),
                        }
                    }
                    FileKind::Other => NativeOutcome::NeedsFallback,
                };
                if let Some(bar) = pb_ref {
                    bar.inc(1);
                }
                (mp, outcome)
            })
            .collect()
    };
    let native_results = match &pool {
        Some(p) => p.install(run_native),
        None => run_native(),
    };

    for (mp, outcome) in native_results {
        match outcome {
            NativeOutcome::Tagged(WriteEngine::TiffAppend) => report.tagged_tiff_append += 1,
            NativeOutcome::Tagged(WriteEngine::JpegApp1) => report.tagged_jpeg_app1 += 1,
            NativeOutcome::Tagged(_) => {}
            NativeOutcome::NeedsFallback => fallback_queue.push(mp),
            NativeOutcome::Failed(message) => {
                report.failed += 1;
                report.errors.push(GeotagError {
                    path: mp.meta.path.clone(),
                    kind: Some(mp.meta.kind),
                    engine: Some(engine_for_kind(mp.meta.kind)),
                    message,
                });
            }
        }
    }

    // Remaining fallback files sequentially through a single persistent ExifTool session.
    if !fallback_queue.is_empty() {
        if !opts.allow_fallback {
            let remaining: Vec<MatchedPhoto> = std::mem::take(&mut fallback_queue);
            for mp in remaining {
                report.failed += 1;
                report.errors.push(GeotagError {
                    path: mp.meta.path.clone(),
                    kind: Some(mp.meta.kind),
                    engine: Some(WriteEngine::ExifToolFallback),
                    message: "ExifTool fallback disabled (allow_fallback=false)".to_string(),
                });
                if let Some(bar) = &pb {
                    bar.inc(1);
                }
            }
        } else {
            if session.is_none() {
                if !ExifToolSession::is_available() {
                    let remaining: Vec<MatchedPhoto> = std::mem::take(&mut fallback_queue);
                    for mp in remaining {
                        report.failed += 1;
                        report.errors.push(GeotagError {
                            path: mp.meta.path.clone(),
                            kind: Some(mp.meta.kind),
                            engine: Some(WriteEngine::ExifToolFallback),
                            message: "exiftool is not available".to_string(),
                        });
                        if let Some(bar) = &pb {
                            bar.inc(1);
                        }
                    }
                } else {
                    match ExifToolSession::new() {
                        Ok(sess) => session = Some(sess),
                        Err(e) => {
                            let message = e.to_string();
                            let remaining: Vec<MatchedPhoto> = std::mem::take(&mut fallback_queue);
                            for mp in remaining {
                                report.failed += 1;
                                report.errors.push(GeotagError {
                                    path: mp.meta.path.clone(),
                                    kind: Some(mp.meta.kind),
                                    engine: Some(WriteEngine::ExifToolFallback),
                                    message: message.clone(),
                                });
                                if let Some(bar) = &pb {
                                    bar.inc(1);
                                }
                            }
                        }
                    }
                }
            }
            if let Some(sess) = session.as_mut() {
                for mp in fallback_queue.drain(..) {
                    match sess.write_gps(&mp.meta.path, &mp.gps, opts.preserve_mtime) {
                        Ok(()) => report.tagged_exiftool += 1,
                        Err(e) => {
                            report.failed += 1;
                            report.errors.push(GeotagError {
                                path: mp.meta.path.clone(),
                                kind: Some(mp.meta.kind),
                                engine: Some(WriteEngine::ExifToolFallback),
                                message: e.to_string(),
                            });
                        }
                    }
                    if let Some(bar) = &pb {
                        bar.inc(1);
                    }
                }
            }
        }
    }

    if let Some(bar) = pb {
        bar.finish_and_clear();
    }
    drop(session);
    report.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

/// Returns whether a path is one of the candidate photo extensions (re-exported helper).
pub fn is_candidate_photo(path: &Path) -> bool {
    exif::is_candidate_photo_ext(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::tiff::{build_synthetic_tiff, test_read_gps_info};
    use crate::exif::TestTempDir;
    use chrono::{TimeZone, Utc};
    use std::fs;
    use std::sync::Mutex;

    fn photo_meta_ms() -> i64 {
        Utc.with_ymd_and_hms(2025, 6, 15, 4, 30, 45)
            .unwrap()
            .timestamp_millis()
            + 243
    }

    fn write_track_gpx(dir: &Path, name: &str) -> PathBuf {
        // 10s span around the synthetic photo capture time (04:30:45.243Z).
        let gpx = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test">
  <trk><trkseg>
    <trkpt lat="30.0" lon="120.0"><ele>100.0</ele><time>2025-06-15T04:30:40.000Z</time></trkpt>
    <trkpt lat="31.0" lon="121.0"><ele>110.0</ele><time>2025-06-15T04:30:50.000Z</time></trkpt>
  </trkseg></trk>
</gpx>"#;
        let path = dir.join(name);
        fs::write(&path, gpx).unwrap();
        path
    }

    #[test]
    fn full_pipeline_tags_tiff_dry_run_and_real() {
        let dir = TestTempDir::new("geotag_pipeline");
        let photo_path = dir.path().join("IMG_0001.tif");
        let original = build_synthetic_tiff(false, false);
        fs::write(&photo_path, &original).unwrap();
        let gpx_path = write_track_gpx(dir.path(), "track.gpx");

        let opts = GeotagOptions {
            inputs: vec![dir.path().to_path_buf()],
            gpx_files: vec![gpx_path.clone()],
            dry_run: true,
            ..Default::default()
        };
        let report = run_geotag(None, &opts).unwrap();
        assert_eq!(report.scanned, 1);
        assert_eq!(report.failed, 0);
        assert_eq!(report.skipped_no_time, 0);
        assert_eq!(report.skipped_no_match, 0);
        assert_eq!(report.tagged_tiff_append, 0);
        assert_eq!(report.tracks_used, 1);
        assert_eq!(report.items.len(), 1);
        let item = &report.items[0];
        assert_eq!(item.path, photo_path);
        assert_eq!(item.engine, Some(WriteEngine::TiffAppend));
        assert_eq!(item.match_mode, Some(MatchMode::Interpolated));
        assert_eq!(item.delta_ms, Some(0));
        // 5.243s into a 10s span from (30,120,100) to (31,121,110).
        let t = 5.243 / 10.0;
        assert!((item.lat.unwrap() - (30.0 + t)).abs() < 1e-9);
        assert!((item.lon.unwrap() - (120.0 + t)).abs() < 1e-9);
        assert!((item.alt.unwrap() - (100.0 + 10.0 * t)).abs() < 1e-9);
        assert_eq!(item.utc_ms, Some(photo_meta_ms()));
        // Dry run did not touch the file.
        assert_eq!(fs::read(&photo_path).unwrap(), original);

        let opts_real = GeotagOptions {
            dry_run: false,
            ..opts.clone()
        };
        let report2 = run_geotag(None, &opts_real).unwrap();
        assert_eq!(report2.scanned, 1);
        assert_eq!(report2.tagged_tiff_append, 1);
        assert_eq!(report2.failed, 0);
        assert_eq!(report2.skipped_existing_gps, 0);
        assert!(report2.items.is_empty());

        let meta = exif::probe_photo(&photo_path, 0).unwrap();
        assert!(meta.has_gps);
        assert_eq!(meta.capture_utc_ms, Some(photo_meta_ms()));

        let patched = fs::read(&photo_path).unwrap();
        let info = test_read_gps_info(&patched).unwrap();
        let deg = info.lat_dms[0].0 as f64
            + info.lat_dms[1].0 as f64 / 60.0
            + info.lat_dms[2].0 as f64 / (3600.0 * info.lat_dms[2].1 as f64);
        assert!((deg - (30.0 + t)).abs() < 1e-4);

        // Without --force the now-GPS-tagged photo is skipped.
        let report3 = run_geotag(None, &opts_real).unwrap();
        assert_eq!(report3.scanned, 1);
        assert_eq!(report3.skipped_existing_gps, 1);
        assert_eq!(report3.tagged_tiff_append, 0);

        // With --force it gets re-tagged.
        let opts_force = GeotagOptions {
            force: true,
            ..opts_real
        };
        let report4 = run_geotag(None, &opts_force).unwrap();
        assert_eq!(report4.tagged_tiff_append, 1);
        assert_eq!(report4.failed, 0);
    }

    #[test]
    fn filter_and_missing_time_and_no_match_counts() {
        let dir = TestTempDir::new("geotag_filter");
        let photo_path = dir.path().join("IMG_0002.tif");
        fs::write(&photo_path, build_synthetic_tiff(false, false)).unwrap();
        // A file with no timestamp reaches skipped_no_time.
        let other_path = dir.path().join("empty.heic");
        fs::write(&other_path, b"not really an image").unwrap();
        let gpx_path = write_track_gpx(dir.path(), "track.gpx");

        let opts = GeotagOptions {
            inputs: vec![photo_path.clone()],
            gpx_files: vec![gpx_path.clone()],
            filter_expr: Some("date > 20300101".to_string()),
            dry_run: true,
            ..Default::default()
        };
        let report = run_geotag(None, &opts).unwrap();
        assert_eq!(report.scanned, 1);
        assert_eq!(report.skipped_filtered, 1);
        assert_eq!(report.items.len(), 0);

        let opts2 = GeotagOptions {
            inputs: vec![other_path.clone()],
            gpx_files: vec![gpx_path.clone()],
            allow_fallback: false,
            dry_run: true,
            ..Default::default()
        };
        let report2 = run_geotag(None, &opts2).unwrap();
        assert_eq!(report2.scanned, 1);
        assert_eq!(report2.skipped_no_time, 1);

        // Track far away in time -> skipped_no_match.
        let far_gpx = dir.path().join("far.gpx");
        fs::write(
            &far_gpx,
            r#"<gpx><trk><trkseg><trkpt lat="1" lon="2"><time>2020-01-01T00:00:00Z</time></trkpt></trkseg></trk></gpx>"#,
        )
        .unwrap();
        let opts3 = GeotagOptions {
            inputs: vec![photo_path],
            gpx_files: vec![far_gpx],
            dry_run: true,
            ..Default::default()
        };
        let report3 = run_geotag(None, &opts3).unwrap();
        assert_eq!(report3.skipped_no_match, 1);
    }

    struct StubSource {
        points: Vec<TrackPoint>,
        seen_ranges: Mutex<Vec<(i64, i64)>>,
    }

    impl TrackSource for StubSource {
        fn fetch_for_ranges(&self, ranges: &[(i64, i64)]) -> Result<Vec<FetchedTrack>> {
            *self.seen_ranges.lock().unwrap() = ranges.to_vec();
            Ok(vec![FetchedTrack {
                id: "stub-1".to_string(),
                title: "Stub Track".to_string(),
                points: self.points.clone(),
            }])
        }
    }

    #[test]
    fn uses_track_source_with_brief_photo_ranges() {
        let dir = TestTempDir::new("geotag_source");
        let photo_path = dir.path().join("IMG_0003.tif");
        fs::write(&photo_path, build_synthetic_tiff(false, false)).unwrap();
        let base = photo_meta_ms();
        let source = StubSource {
            points: vec![
                TrackPoint {
                    ts_ms: base - 5_000,
                    lat: 10.0,
                    lon: 20.0,
                    alt: Some(1.0),
                },
                TrackPoint {
                    ts_ms: base + 5_000,
                    lat: 11.0,
                    lon: 21.0,
                    alt: Some(2.0),
                },
            ],
            seen_ranges: Mutex::new(Vec::new()),
        };
        let opts = GeotagOptions {
            inputs: vec![photo_path],
            dry_run: true,
            ..Default::default()
        };
        let report = run_geotag(Some(&source), &opts).unwrap();
        assert_eq!(report.tracks_used, 1);
        assert_eq!(report.items.len(), 1);
        assert_eq!(report.items[0].match_mode, Some(MatchMode::Interpolated));
        // Range is padded around the photo timestamp and spans a single cluster.
        let ranges = source.seen_ranges.lock().unwrap().clone();
        assert_eq!(ranges.len(), 1);
        assert!(ranges[0].0 <= base / 1000 && ranges[0].1 >= base / 1000);
    }
}
