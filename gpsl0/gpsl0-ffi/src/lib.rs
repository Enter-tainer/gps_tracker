// Raw pointers cross the C ABI in every export: the callers are C code, for
// which Rust's `unsafe` marker means nothing, and each entry point checks its
// pointer/length pairs before dereferencing. Marking the exports `unsafe` would
// not protect a Rust caller (this crate exposes no safe Rust API) and would
// only force unsafe blocks around internal calls.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use core::ffi::c_void;
use gpsl0_core::{decode, encode, inspect_header, DecodedTrack, EncodeOptions, Gpsl0Meta};
use std::collections::HashMap;
use traceveil_etl::fog::{decode_fog_pack, render_fog_tile_rgba, FogPack};
use traceveil_etl::mvt::render_region_mvt_tile_rgba;

#[no_mangle]
pub extern "C" fn gpsl0_free_result(ptr: *mut u8) {
    if ptr.is_null() {
        return;
    }
    unsafe {
        let len_bytes = core::slice::from_raw_parts(ptr, 4);
        let total =
            u32::from_le_bytes([len_bytes[0], len_bytes[1], len_bytes[2], len_bytes[3]]) as usize;
        if total >= 4 {
            drop(Vec::from_raw_parts(ptr, total, total));
        }
    }
}

fn make_result_buf(body_len: usize, fill: impl FnOnce(&mut [u8])) -> *mut u8 {
    let total = 4usize + body_len;
    let mut buf = vec![0u8; total];
    buf[0..4].copy_from_slice(&(total as u32).to_le_bytes());
    fill(&mut buf[4..]);
    let ptr = buf.as_mut_ptr();
    core::mem::forget(buf);
    ptr
}

fn make_error_buf(msg: &str) -> *mut u8 {
    let bytes = msg.as_bytes();
    make_result_buf(8 + bytes.len(), |body| {
        body[0..4].copy_from_slice(&1u32.to_le_bytes());
        body[4..8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        body[8..8 + bytes.len()].copy_from_slice(bytes);
    })
}

fn make_bytes_ok(bytes: &[u8]) -> *mut u8 {
    make_result_buf(8 + bytes.len(), |body| {
        write_u32(body, 0, 0);
        write_u32(body, 4, bytes.len() as u32);
        body[8..8 + bytes.len()].copy_from_slice(bytes);
    })
}

#[inline]
fn write_u32(out: &mut [u8], off: usize, v: u32) {
    out[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn write_i32_slice(out: &mut [u8], off: usize, src: &[i32]) {
    let mut p = off;
    for &v in src {
        out[p..p + 4].copy_from_slice(&v.to_le_bytes());
        p += 4;
    }
}

unsafe fn slice_i32<'a>(ptr: *const i32, len: usize) -> Result<&'a [i32], &'static str> {
    if len == 0 {
        Ok(&[])
    } else if ptr.is_null() {
        Err("null i32 pointer")
    } else {
        Ok(core::slice::from_raw_parts(ptr, len))
    }
}

unsafe fn slice_u8<'a>(ptr: *const u8, len: usize) -> Result<&'a [u8], &'static str> {
    if len == 0 {
        Ok(&[])
    } else if ptr.is_null() {
        Err("null u8 pointer")
    } else {
        Ok(core::slice::from_raw_parts(ptr, len))
    }
}

unsafe fn slice_u32<'a>(ptr: *const u32, len: usize) -> Result<&'a [u32], &'static str> {
    if len == 0 {
        Ok(&[])
    } else if ptr.is_null() {
        Err("null u32 pointer")
    } else {
        Ok(core::slice::from_raw_parts(ptr, len))
    }
}

fn pack_meta_and_track(meta: &Gpsl0Meta, track: Option<&DecodedTrack>) -> *mut u8 {
    let n_blocks = meta.block_index.len();
    let out_points = track.map_or(0usize, |tr| tr.t.len());
    let body_len = 4 + 52 + n_blocks * 24 + out_points * 16;
    make_result_buf(body_len, |body| {
        write_u32(body, 0, 0);
        write_u32(body, 4, meta.version as u32);
        let mut flags_mode: u32 = 0;
        if meta.tier0 {
            flags_mode |= 1;
        }
        if meta.has_alt {
            flags_mode |= 2;
        }
        if meta.alt_damped {
            flags_mode |= 4;
        }
        flags_mode |= (meta.coord_mode as u32) << 8;
        write_u32(body, 8, flags_mode);
        write_u32(body, 12, meta.coord_quantum);
        write_u32(body, 16, meta.alt_quantum);
        write_u32(body, 20, meta.n_points);
        write_u32(body, 24, meta.block_points);
        write_u32(body, 28, meta.sync_blocks);
        write_u32(body, 32, meta.n_blocks);
        write_u32(body, 36, meta.model_id);
        write_u32(body, 40, meta.header_crc32);
        write_u32(body, 44, meta.index_crc32);
        write_u32(body, 48, meta.byte_length as u32);
        write_u32(body, 52, out_points as u32);

        let mut off = 56;
        for b in &meta.block_index {
            write_u32(body, off, b.start_ts);
            write_u32(body, off + 4, b.end_ts);
            write_u32(body, off + 8, b.point_count);
            write_u32(body, off + 12, b.byte_offset);
            write_u32(body, off + 16, b.byte_length);
            write_u32(body, off + 20, b.crc32);
            off += 24;
        }
        if let Some(tr) = track {
            write_i32_slice(body, off, &tr.t);
            off += out_points * 4;
            write_i32_slice(body, off, &tr.lat);
            off += out_points * 4;
            write_i32_slice(body, off, &tr.lon);
            off += out_points * 4;
            write_i32_slice(body, off, &tr.alt);
        }
    })
}

#[no_mangle]
pub extern "C" fn gpsl0_encode_v3(
    t_ptr: *const i32,
    lat_ptr: *const i32,
    lon_ptr: *const i32,
    alt_ptr: *const i32,
    n_points: u32,
) -> *mut u8 {
    let n = n_points as usize;
    let (t, lat, lon, alt) = match unsafe {
        (
            slice_i32(t_ptr, n),
            slice_i32(lat_ptr, n),
            slice_i32(lon_ptr, n),
            slice_i32(alt_ptr, n),
        )
    } {
        (Ok(t), Ok(lat), Ok(lon), Ok(alt)) => (t, lat, lon, alt),
        _ => return make_error_buf("GPSL0: null input pointer"),
    };
    let opts = EncodeOptions::default();
    match encode(t, lat, lon, alt, &opts) {
        Ok(bytes) => make_bytes_ok(&bytes),
        Err(e) => make_error_buf(&e.to_string()),
    }
}

#[no_mangle]
pub extern "C" fn gpsl0_decode(bytes_ptr: *const u8, bytes_len: u32) -> *mut u8 {
    let bytes = match unsafe { slice_u8(bytes_ptr, bytes_len as usize) } {
        Ok(b) => b,
        Err(e) => return make_error_buf(e),
    };
    match decode(bytes) {
        Ok(tr) => pack_meta_and_track(&tr.meta, Some(&tr)),
        Err(e) => make_error_buf(&e.to_string()),
    }
}

#[no_mangle]
pub extern "C" fn gpsl0_inspect_header(bytes_ptr: *const u8, bytes_len: u32) -> *mut u8 {
    let bytes = match unsafe { slice_u8(bytes_ptr, bytes_len as usize) } {
        Ok(b) => b,
        Err(e) => return make_error_buf(e),
    };
    match inspect_header(bytes) {
        Ok(meta) => pack_meta_and_track(&meta, None),
        Err(e) => make_error_buf(&e.to_string()),
    }
}

// MARK: - Traceveil Shared ETL Exports (`traceveil-etl`)

#[no_mangle]
pub extern "C" fn tv_decode_gpz(bytes_ptr: *const u8, bytes_len: u32) -> *mut u8 {
    let bytes = match unsafe { slice_u8(bytes_ptr, bytes_len as usize) } {
        Ok(b) => b,
        Err(e) => return make_error_buf(e),
    };
    let pts = traceveil_etl::track::decode_gpz(bytes);
    let n = pts.len();
    make_result_buf(8 + n * 16, |body| {
        write_u32(body, 0, 0);
        write_u32(body, 4, n as u32);
        let mut off = 8;
        for p in &pts {
            body[off..off + 4].copy_from_slice(&(p.timestamp as i32).to_le_bytes());
            off += 4;
        }
        for p in &pts {
            body[off..off + 4].copy_from_slice(&p.lat_1e7.to_le_bytes());
            off += 4;
        }
        for p in &pts {
            body[off..off + 4].copy_from_slice(&p.lon_1e7.to_le_bytes());
            off += 4;
        }
        for p in &pts {
            body[off..off + 4].copy_from_slice(&p.alt_1e1.to_le_bytes());
            off += 4;
        }
    })
}

#[no_mangle]
pub extern "C" fn tv_encode_gpz_v2(
    t_ptr: *const i32,
    lat_ptr: *const i32,
    lon_ptr: *const i32,
    alt_ptr: *const i32,
    n_points: u32,
) -> *mut u8 {
    let n = n_points as usize;
    let (t, lat, lon, alt) = match unsafe {
        (
            slice_i32(t_ptr, n),
            slice_i32(lat_ptr, n),
            slice_i32(lon_ptr, n),
            slice_i32(alt_ptr, n),
        )
    } {
        (Ok(t), Ok(lat), Ok(lon), Ok(alt)) => (t, lat, lon, alt),
        _ => return make_error_buf("tv_encode_gpz_v2: null input pointer"),
    };
    let pts = traceveil_etl::bridge::points_from_soa(t, lat, lon, alt);
    let encoded = traceveil_etl::track::encode_gpz_v2(&pts);
    make_bytes_ok(&encoded)
}

#[no_mangle]
pub extern "C" fn tv_compute_summary_json(
    t_ptr: *const i32,
    lat_ptr: *const i32,
    lon_ptr: *const i32,
    alt_ptr: *const i32,
    n_points: u32,
) -> *mut u8 {
    let n = n_points as usize;
    let (t, lat, lon, alt) = match unsafe {
        (
            slice_i32(t_ptr, n),
            slice_i32(lat_ptr, n),
            slice_i32(lon_ptr, n),
            slice_i32(alt_ptr, n),
        )
    } {
        (Ok(t), Ok(lat), Ok(lon), Ok(alt)) => (t, lat, lon, alt),
        _ => return make_error_buf("tv_compute_summary_json: null input pointer"),
    };
    match traceveil_etl::bridge::compute_summary_json(t, lat, lon, alt) {
        Ok(json) => make_bytes_ok(&json),
        Err(e) => make_error_buf(&e),
    }
}

#[no_mangle]
pub extern "C" fn tv_rasterize_track_fog(
    t_ptr: *const i32,
    lat_ptr: *const i32,
    lon_ptr: *const i32,
    alt_ptr: *const i32,
    n_points: u32,
) -> *mut u8 {
    let n = n_points as usize;
    let (t, lat, lon, alt) = match unsafe {
        (
            slice_i32(t_ptr, n),
            slice_i32(lat_ptr, n),
            slice_i32(lon_ptr, n),
            slice_i32(alt_ptr, n),
        )
    } {
        (Ok(t), Ok(lat), Ok(lon), Ok(alt)) => (t, lat, lon, alt),
        _ => return make_error_buf("tv_rasterize_track_fog: null input pointer"),
    };
    let bin = traceveil_etl::bridge::rasterize_track_fog_bin(t, lat, lon, alt);
    make_bytes_ok(&bin)
}

#[no_mangle]
pub extern "C" fn tv_merge_fog_pack(
    base_fog_ptr: *const u8,
    base_fog_len: u32,
    track_tiles_ptr: *const u8,
    track_tiles_len: u32,
    inc_visit: u32,
) -> *mut u8 {
    let (base, tiles) = match unsafe {
        (
            slice_u8(base_fog_ptr, base_fog_len as usize),
            slice_u8(track_tiles_ptr, track_tiles_len as usize),
        )
    } {
        (Ok(b), Ok(t)) => (b, t),
        _ => return make_error_buf("tv_merge_fog_pack: null pointer"),
    };
    match traceveil_etl::bridge::merge_fog_pack_bin(base, tiles, inc_visit != 0) {
        Ok(out) => make_bytes_ok(&out),
        Err(e) => make_error_buf(&e),
    }
}

#[no_mangle]
pub extern "C" fn tv_classify_mvt_tile(
    mvt_ptr: *const u8,
    mvt_len: u32,
    keys_ptr: *const u32,
    keys_len: u32,
) -> *mut u8 {
    let (mvt, keys) = match unsafe {
        (
            slice_u8(mvt_ptr, mvt_len as usize),
            slice_u32(keys_ptr, keys_len as usize),
        )
    } {
        (Ok(m), Ok(k)) => (m, k),
        _ => return make_error_buf("tv_classify_mvt_tile: null pointer"),
    };
    let bin = traceveil_etl::bridge::classify_mvt_tile_bin(mvt, keys);
    make_bytes_ok(&bin)
}

#[no_mangle]
pub extern "C" fn tv_classify_track_regions_json(
    req_ptr: *const u8,
    req_len: u32,
    track_tiles_ptr: *const u8,
    track_tiles_len: u32,
) -> *mut u8 {
    let (req, tiles) = match unsafe {
        (
            slice_u8(req_ptr, req_len as usize),
            slice_u8(track_tiles_ptr, track_tiles_len as usize),
        )
    } {
        (Ok(r), Ok(t)) => (r, t),
        _ => return make_error_buf("tv_classify_track_regions_json: null pointer"),
    };
    match traceveil_etl::bridge::classify_track_regions_json(req, tiles) {
        Ok(out) => make_bytes_ok(&out),
        Err(e) => make_error_buf(&e),
    }
}

#[no_mangle]
pub extern "C" fn tv_rebuild_visited_regions_json(
    req_ptr: *const u8,
    req_len: u32,
    fog_ptr: *const u8,
    fog_len: u32,
) -> *mut u8 {
    let (req, fog) = match unsafe {
        (
            slice_u8(req_ptr, req_len as usize),
            slice_u8(fog_ptr, fog_len as usize),
        )
    } {
        (Ok(r), Ok(f)) => (r, f),
        _ => return make_error_buf("tv_rebuild_visited_regions_json: null pointer"),
    };
    match traceveil_etl::bridge::rebuild_visited_regions_json(req, fog) {
        Ok(out) => make_bytes_ok(&out),
        Err(e) => make_error_buf(&e),
    }
}

// MARK: - Stateful Fog Renderer Handle (120 Hz MKTileOverlay support on iOS)

#[no_mangle]
pub extern "C" fn tv_fog_handle_new(fog_ptr: *const u8, fog_len: u32) -> *mut c_void {
    let pack = match unsafe { slice_u8(fog_ptr, fog_len as usize) } {
        Ok(bytes) if !bytes.is_empty() => {
            decode_fog_pack(bytes).unwrap_or_else(|_| FogPack::empty())
        }
        _ => FogPack::empty(),
    };
    Box::into_raw(Box::new(pack)) as *mut c_void
}

#[no_mangle]
pub extern "C" fn tv_fog_handle_free(handle: *mut c_void) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle as *mut FogPack));
        }
    }
}

#[no_mangle]
pub extern "C" fn tv_fog_handle_stats_json(handle: *const c_void) -> *mut u8 {
    if handle.is_null() {
        return make_error_buf("null fog handle");
    }
    let pack = unsafe { &*(handle as *const FogPack) };
    match traceveil_etl::bridge::fog_stats_json(pack) {
        Ok(out) => make_bytes_ok(&out),
        Err(e) => make_error_buf(&e),
    }
}

#[no_mangle]
pub extern "C" fn tv_fog_handle_render_tile(
    handle: *const c_void,
    z: u32,
    x: u32,
    y: u32,
    use_gcj02: u32,
    style: u32,
    opacity: u32,
) -> *mut u8 {
    if handle.is_null() {
        return make_error_buf("null fog handle");
    }
    let pack = unsafe { &*(handle as *const FogPack) };
    let rgba = render_fog_tile_rgba(
        pack,
        z,
        x,
        y,
        use_gcj02 != 0,
        style as u8,
        opacity.min(255) as u8,
    );
    make_bytes_ok(&rgba)
}

// MARK: - Stateful Region Choropleth Renderer Handle (MVT l0/l1/l2/l3 -> RGBA for iOS MKTileOverlay)

struct RegionRenderState {
    heats: HashMap<u32, f32>,
}

/// Create an immutable region-heat lookup table from parallel `[rid: u32]` and `[heat: f32]` arrays.
#[no_mangle]
pub extern "C" fn tv_region_state_new(
    rids_ptr: *const u32,
    heats_ptr: *const f32,
    count: u32,
) -> *mut c_void {
    let n = count as usize;
    let mut heats = HashMap::with_capacity(n);
    if n > 0 && !rids_ptr.is_null() && !heats_ptr.is_null() {
        let rids = unsafe { std::slice::from_raw_parts(rids_ptr, n) };
        let hvals = unsafe { std::slice::from_raw_parts(heats_ptr, n) };
        for i in 0..n {
            heats.insert(rids[i], hvals[i]);
        }
    }
    Box::into_raw(Box::new(RegionRenderState { heats })) as *mut c_void
}

#[no_mangle]
pub extern "C" fn tv_region_state_free(handle: *mut c_void) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle as *mut RegionRenderState));
        }
    }
}

/// Render an MVT administrative region tile (`layer_id`: 0=l0, 1=l1, 2=l2, 3=l3) to premultiplied RGBA.
#[no_mangle]
pub extern "C" fn tv_render_region_mvt_tile(
    state_handle: *const c_void,
    mvt_ptr: *const u8,
    mvt_len: u32,
    layer_id: u32,
    tile_z: u32,
    tile_x: u32,
    tile_y: u32,
    mvt_z: u32,
    mvt_x: u32,
    mvt_y: u32,
    use_gcj02: u32,
    shroud_alpha: u32,
    selected_rid: u32,
    out_size: u32,
) -> *mut u8 {
    if state_handle.is_null() {
        return make_error_buf("null region state handle");
    }
    let state = unsafe { &*(state_handle as *const RegionRenderState) };
    let mvt_bytes = if mvt_len == 0 || mvt_ptr.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(mvt_ptr, mvt_len as usize) }
    };
    let layer_name = match layer_id {
        0 => "l0",
        1 => "l1",
        2 => "l2",
        _ => "l3",
    };
    let rgba = render_region_mvt_tile_rgba(
        &state.heats,
        mvt_bytes,
        layer_name,
        tile_z,
        tile_x,
        tile_y,
        mvt_z,
        mvt_x,
        mvt_y,
        use_gcj02 != 0,
        shroud_alpha.min(255) as u8,
        selected_rid,
        out_size as usize,
    );
    make_bytes_ok(&rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take_ok_bytes(ptr: *mut u8) -> Vec<u8> {
        assert!(!ptr.is_null(), "FFI returned null pointer");
        let out = unsafe {
            let total = u32::from_le_bytes(*ptr.cast::<[u8; 4]>()) as usize;
            let buf = core::slice::from_raw_parts(ptr, total);
            let status = u32::from_le_bytes(buf[4..8].try_into().unwrap());
            let payload_len = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
            assert_eq!(
                status,
                0,
                "FFI returned error: {}",
                core::str::from_utf8(&buf[12..12 + payload_len]).unwrap_or("<non-utf8>")
            );
            buf[12..12 + payload_len].to_vec()
        };
        gpsl0_free_result(ptr);
        out
    }

    #[test]
    fn gpsl0_encode_v3_matches_core_default_byte_for_byte() {
        // Realistic GNSS track with 0.1 m altitude resolution (non-multiples of 10):
        // QuantumSpec::Auto would pick alt_quantum=1 (0.1 m), inflating the stream,
        // whereas gpsl0-core EncodeOptions::default() uses alt_quantum=Fixed(10) (1 m).
        let n = 200usize;
        let t: Vec<i32> = (0..n).map(|i| 1_710_000_000 + (i as i32) * 2).collect();
        let lat: Vec<i32> = (0..n)
            .map(|i| 312_304_000 + (i as i32) * 800 + ((i * 3) as i32 % 7) * 10)
            .collect();
        let lon: Vec<i32> = (0..n)
            .map(|i| 1_214_737_000 + (i as i32) * 600 - ((i * 5) as i32 % 11) * 10)
            .collect();
        let alt: Vec<i32> = (0..n)
            .map(|i| 150 + (i as i32) * 3 + ((i * 7) as i32 % 9) - 4)
            .collect();

        let core_bytes = encode(&t, &lat, &lon, &alt, &EncodeOptions::default()).unwrap();
        let ffi_ptr = gpsl0_encode_v3(
            t.as_ptr(),
            lat.as_ptr(),
            lon.as_ptr(),
            alt.as_ptr(),
            n as u32,
        );
        let ffi_bytes = take_ok_bytes(ffi_ptr);

        let core_meta = inspect_header(&core_bytes).unwrap();
        let ffi_meta = inspect_header(&ffi_bytes).unwrap();

        assert_eq!(
            ffi_meta.alt_quantum,
            core_meta.alt_quantum,
            "alt_quantum mismatch: ffi={} ({} B) vs core={} ({} B, delta={:+} B / {:+.1}%)",
            ffi_meta.alt_quantum,
            ffi_bytes.len(),
            core_meta.alt_quantum,
            core_bytes.len(),
            ffi_bytes.len() as isize - core_bytes.len() as isize,
            (ffi_bytes.len() as f64 - core_bytes.len() as f64) * 100.0 / core_bytes.len() as f64
        );
        assert_eq!(ffi_meta.alt_quantum, 10);
        assert_eq!(
            ffi_bytes,
            core_bytes,
            "encoded bytes differ: ffi={} B vs core={} B",
            ffi_bytes.len(),
            core_bytes.len()
        );
    }
}
