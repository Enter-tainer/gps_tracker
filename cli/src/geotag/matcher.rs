//! Time clustering and subsecond-accurate track interpolation.

use serde::Serialize;

use crate::geotag::gpx::TrackPoint;

/// Cluster photo timestamps into non-overlapping Unix-second ranges `[start_s, end_s]`.
///
/// Consecutive timestamps more than `split_gap_s` apart start a new cluster; each cluster
/// range is padded by `pad_s` on both sides and overlapping padded ranges are merged.
pub fn cluster_time_ranges(timestamps_ms: &[i64], split_gap_s: i64, pad_s: i64) -> Vec<(i64, i64)> {
    if timestamps_ms.is_empty() {
        return Vec::new();
    }
    let mut ts = timestamps_ms.to_vec();
    ts.sort_unstable();

    let gap_ms = split_gap_s.saturating_mul(1000);
    let mut raw: Vec<(i64, i64)> = Vec::new();
    let mut start_ms = ts[0];
    let mut end_ms = ts[0];
    for &t in &ts[1..] {
        if t - end_ms > gap_ms {
            raw.push((start_ms, end_ms));
            start_ms = t;
            end_ms = t;
        } else {
            end_ms = t;
        }
    }
    raw.push((start_ms, end_ms));

    let mut out: Vec<(i64, i64)> = Vec::with_capacity(raw.len());
    for (s_ms, e_ms) in raw {
        let s = s_ms.div_euclid(1000) - pad_s;
        let e_floor = e_ms.div_euclid(1000);
        let e_ceil = e_floor + if e_ms.rem_euclid(1000) > 0 { 1 } else { 0 };
        let e = e_ceil + pad_s;
        if let Some(last) = out.last_mut() {
            if s <= last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        out.push((s, e));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum MatchMode {
    Exact,
    Interpolated,
    Nearest,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchedLocation {
    pub lat: f64,
    pub lon: f64,
    pub alt: Option<f64>,
    pub mode: MatchMode,
    /// Absolute offset in milliseconds from the matched track time (0 for exact/interpolated).
    pub delta_ms: i64,
}

pub struct TrackTimeline {
    points: Vec<TrackPoint>,
}

impl TrackTimeline {
    /// Sort track points by timestamp and drop duplicate timestamps (keeping the first).
    pub fn from_points(mut points: Vec<TrackPoint>) -> Self {
        points.sort_by_key(|p| p.ts_ms);
        let mut deduped: Vec<TrackPoint> = Vec::with_capacity(points.len());
        for p in points {
            if deduped
                .last()
                .map(|last| last.ts_ms != p.ts_ms)
                .unwrap_or(true)
            {
                deduped.push(p);
            }
        }
        Self { points: deduped }
    }

    pub fn points(&self) -> &[TrackPoint] {
        &self.points
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    /// Locate/interpolate the track position for `target_ms`.
    ///
    /// - exact timestamp -> `Exact`, `delta_ms = 0`
    /// - bracketed within `max_gap_s` -> linear interpolation (`Interpolated`, `delta_ms = 0`)
    /// - otherwise nearest point if within `max_nearest_s` -> `Nearest`, else `None`
    pub fn interpolate(
        &self,
        target_ms: i64,
        max_gap_s: i64,
        max_nearest_s: i64,
    ) -> Option<MatchedLocation> {
        if self.points.is_empty() {
            return None;
        }
        let idx = self.points.partition_point(|p| p.ts_ms < target_ms);
        if idx < self.points.len() && self.points[idx].ts_ms == target_ms {
            let p = self.points[idx];
            return Some(MatchedLocation {
                lat: p.lat,
                lon: p.lon,
                alt: p.alt,
                mode: MatchMode::Exact,
                delta_ms: 0,
            });
        }

        let left = if idx > 0 {
            Some(&self.points[idx - 1])
        } else {
            None
        };
        let right = if idx < self.points.len() {
            Some(&self.points[idx])
        } else {
            None
        };

        if let (Some(l), Some(r)) = (left, right) {
            let span = r.ts_ms - l.ts_ms;
            if span > 0 && span <= max_gap_s.saturating_mul(1000) {
                let t = (target_ms - l.ts_ms) as f64 / span as f64;
                let lat = l.lat + (r.lat - l.lat) * t;
                let lon = l.lon + (r.lon - l.lon) * t;
                let alt = match (l.alt, r.alt) {
                    (Some(la), Some(ra)) => Some(la + (ra - la) * t),
                    _ => None,
                };
                return Some(MatchedLocation {
                    lat,
                    lon,
                    alt,
                    mode: MatchMode::Interpolated,
                    delta_ms: 0,
                });
            }
        }

        let candidate = match (left, right) {
            (Some(l), Some(r)) => {
                let dl = (target_ms - l.ts_ms).abs();
                let dr = (target_ms - r.ts_ms).abs();
                if dl <= dr {
                    l
                } else {
                    r
                }
            }
            (Some(l), None) => l,
            (None, Some(r)) => r,
            (None, None) => return None,
        };
        let delta_ms = (target_ms - candidate.ts_ms).abs();
        if delta_ms <= max_nearest_s.saturating_mul(1000) {
            Some(MatchedLocation {
                lat: candidate.lat,
                lon: candidate.lon,
                alt: candidate.alt,
                mode: MatchMode::Nearest,
                delta_ms,
            })
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(ts_ms: i64, lat: f64, lon: f64, alt: Option<f64>) -> TrackPoint {
        TrackPoint {
            ts_ms,
            lat,
            lon,
            alt,
        }
    }

    #[test]
    fn clusters_split_pad_and_merge_non_overlapping() {
        let ts = [0i64, 3_600_000, 36_000_000, 36_000_000 + 30_000];
        let ranges = cluster_time_ranges(&ts, 21_600, 60);
        assert_eq!(ranges, vec![(-60, 3660), (35_940, 36_090)]);

        // Unsorted input and single point.
        assert_eq!(cluster_time_ranges(&[5000], 21_600, 10), vec![(-5, 15)]);
        assert_eq!(
            cluster_time_ranges(&[], 21_600, 10),
            Vec::<(i64, i64)>::new()
        );

        // Fractional second end rounds up.
        let ranges = cluster_time_ranges(&[1_500], 21_600, 0);
        assert_eq!(ranges, vec![(1, 2)]);

        // Padded ranges that touch/overlap are merged into one non-overlapping interval.
        let gap_ms = 7 * 3600 * 1000i64;
        let merged = cluster_time_ranges(&[0, gap_ms], 21_600, 13_000);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].0, -13_000);
        assert_eq!(merged[0].1, 7 * 3600 + 13_000);
    }

    #[test]
    fn exact_match_and_sort_dedup() {
        let timeline = TrackTimeline::from_points(vec![
            pt(20_000, 20.0, 120.0, Some(20.0)),
            pt(10_000, 10.0, 110.0, Some(10.0)),
            pt(10_000, 99.0, 99.0, None),
        ]);
        assert_eq!(timeline.len(), 2);
        assert_eq!(timeline.points()[0].ts_ms, 10_000);
        assert_eq!(timeline.points()[0].lat, 10.0);

        let m = timeline.interpolate(10_000, 300, 60).unwrap();
        assert_eq!(m.mode, MatchMode::Exact);
        assert_eq!(m.delta_ms, 0);
        assert_eq!(m.lat, 10.0);
        assert_eq!(m.lon, 110.0);
        assert_eq!(m.alt, Some(10.0));
    }

    #[test]
    fn subsecond_linear_interpolation() {
        let timeline = TrackTimeline::from_points(vec![
            pt(10_000, 10.0, 20.0, Some(100.0)),
            pt(10_500, 11.0, 22.0, Some(110.0)),
        ]);
        // 125 ms into a 500 ms span -> t = 0.25
        let m = timeline.interpolate(10_125, 300, 60).unwrap();
        assert_eq!(m.mode, MatchMode::Interpolated);
        assert_eq!(m.delta_ms, 0);
        assert!((m.lat - 10.25).abs() < 1e-12);
        assert!((m.lon - 20.5).abs() < 1e-12);
        assert!((m.alt.unwrap() - 102.5).abs() < 1e-12);

        // Altitude requires both sides to have a value.
        let no_alt = TrackTimeline::from_points(vec![
            pt(10_000, 10.0, 20.0, Some(100.0)),
            pt(10_500, 11.0, 22.0, None),
        ]);
        let m2 = no_alt.interpolate(10_250, 300, 60).unwrap();
        assert_eq!(m2.mode, MatchMode::Interpolated);
        assert_eq!(m2.alt, None);
    }

    #[test]
    fn falls_back_to_nearest_when_gap_exceeded() {
        let timeline = TrackTimeline::from_points(vec![
            pt(10_000, 10.0, 20.0, Some(100.0)),
            pt(20_000, 11.0, 21.0, Some(110.0)),
        ]);
        // Gap is 10s > max_gap 5s -> no interpolation.
        let m = timeline.interpolate(11_000, 5, 2).unwrap();
        assert_eq!(m.mode, MatchMode::Nearest);
        assert_eq!(m.delta_ms, 1000);
        assert_eq!(m.lat, 10.0);
        assert_eq!(m.alt, Some(100.0));

        let m_right = timeline.interpolate(19_000, 5, 2).unwrap();
        assert_eq!(m_right.mode, MatchMode::Nearest);
        assert_eq!(m_right.delta_ms, 1000);
        assert_eq!(m_right.lat, 11.0);

        // Outside the track's time range: nearest endpoint accepted/rejected by threshold.
        let edge = timeline.interpolate(22_500, 5, 3).unwrap();
        assert_eq!(edge.mode, MatchMode::Nearest);
        assert_eq!(edge.delta_ms, 2500);
        assert!(timeline.interpolate(22_500, 5, 2).is_none());

        // max_nearest == 0 rejects non-exact matches.
        assert!(timeline.interpolate(11_000, 5, 0).is_none());
        assert!(timeline.interpolate(11_000, 15, 0).is_some()); // interpolated ok
    }

    #[test]
    fn empty_timeline_returns_none() {
        let timeline = TrackTimeline::from_points(Vec::new());
        assert!(timeline.interpolate(1000, 300, 60).is_none());
    }
}
