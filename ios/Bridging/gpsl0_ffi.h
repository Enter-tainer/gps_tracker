#ifndef GPSL0_FFI_H
#define GPSL0_FFI_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/// Release a result buffer returned by any `gpsl0_*` or `tv_*` function.
void gpsl0_free_result(uint8_t *ptr);

/// Encode SoA track points to GPSL0 v3 (version 2, model 22).
uint8_t *gpsl0_encode_v3(
    const int32_t *t_ptr,
    const int32_t *lat_ptr,
    const int32_t *lon_ptr,
    const int32_t *alt_ptr,
    uint32_t n_points
);

/// Decode a GPSL0 v1/v3 binary buffer into `[total_len:u32][status:u32][meta][blocks][t][lat][lon][alt]`.
uint8_t *gpsl0_decode(const uint8_t *bytes_ptr, uint32_t bytes_len);

/// Inspect only the GPSL0 header + block index without decoding points.
uint8_t *gpsl0_inspect_header(const uint8_t *bytes_ptr, uint32_t bytes_len);

/// Decode GPZ V1/V2 binary into `[total_len:u32][status=0][n:u32][t*n][lat*n][lon*n][alt*n]`.
uint8_t *tv_decode_gpz(const uint8_t *bytes_ptr, uint32_t bytes_len);

/// Encode SoA points to GPZ V2 binary.
uint8_t *tv_encode_gpz_v2(
    const int32_t *t_ptr,
    const int32_t *lat_ptr,
    const int32_t *lon_ptr,
    const int32_t *alt_ptr,
    uint32_t n_points
);

/// Compute track statistics + RDP-simplified overview_coords as UTF-8 JSON.
uint8_t *tv_compute_summary_json(
    const int32_t *t_ptr,
    const int32_t *lat_ptr,
    const int32_t *lon_ptr,
    const int32_t *alt_ptr,
    uint32_t n_points
);

/// Rasterize SoA track points to Z15/Z21 TrackTiles binary format.
uint8_t *tv_rasterize_track_fog(
    const int32_t *t_ptr,
    const int32_t *lat_ptr,
    const int32_t *lon_ptr,
    const int32_t *alt_ptr,
    uint32_t n_points
);

/// Merge TrackTiles binary into an FGP1 fog pack (pass empty base_fog for new pack).
uint8_t *tv_merge_fog_pack(
    const uint8_t *base_fog_ptr,
    uint32_t base_fog_len,
    const uint8_t *track_tiles_ptr,
    uint32_t track_tiles_len,
    uint32_t inc_visit
);

/// Classify Z15 tile keys against a single Z10 MVT (`l3`) vector tile.
uint8_t *tv_classify_mvt_tile(
    const uint8_t *mvt_ptr,
    uint32_t mvt_len,
    const uint32_t *keys_ptr,
    uint32_t keys_len
);

/// Incremental region classification for an uploaded track (UTF-8 JSON response).
uint8_t *tv_classify_track_regions_json(
    const uint8_t *req_ptr,
    uint32_t req_len,
    const uint8_t *track_tiles_ptr,
    uint32_t track_tiles_len
);

/// Full visited-regions rebuild (UTF-8 JSON response).
uint8_t *tv_rebuild_visited_regions_json(
    const uint8_t *req_ptr,
    uint32_t req_len,
    const uint8_t *fog_ptr,
    uint32_t fog_len
);

/// Stateful in-memory FGP1 handle for fast 256x256 MKTileOverlay rendering.
void *tv_fog_handle_new(const uint8_t *fog_ptr, uint32_t fog_len);
void tv_fog_handle_free(void *handle);
uint8_t *tv_fog_handle_stats_json(const void *handle);
uint8_t *tv_fog_handle_render_tile(
    const void *handle,
    uint32_t z,
    uint32_t x,
    uint32_t y,
    uint32_t use_gcj02,
    uint32_t style,
    uint32_t opacity
);

/// Stateful immutable region-heat lookup table for MVT choropleth rendering.
void *tv_region_state_new(
    const uint32_t *rids_ptr,
    const float *heats_ptr,
    uint32_t count
);
void tv_region_state_free(void *handle);

/// Render an MVT region tile (`layer_id`: 0=l0, 1=l1, 2=l2, 3=l3) to premultiplied RGBA.
uint8_t *tv_render_region_mvt_tile(
    const void *state_handle,
    const uint8_t *mvt_ptr,
    uint32_t mvt_len,
    uint32_t layer_id,
    uint32_t tile_z,
    uint32_t tile_x,
    uint32_t tile_y,
    uint32_t mvt_z,
    uint32_t mvt_x,
    uint32_t mvt_y,
    uint32_t use_gcj02,
    uint32_t shroud_alpha,
    uint32_t selected_rid,
    uint32_t out_size
);

#ifdef __cplusplus
}
#endif

#endif /* GPSL0_FFI_H */
