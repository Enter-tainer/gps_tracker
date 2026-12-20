package moe.mgt.traceveil.core.etl

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import moe.mgt.traceveil.core.cloud.CloudEtl
import moe.mgt.traceveil.core.cloud.CloudEtlException
import moe.mgt.traceveil.core.cloud.CloudVisitedRegion
import moe.mgt.traceveil.core.native.RustEtlBridge
import moe.mgt.traceveil.core.native.RustEtlException
import moe.mgt.traceveil.core.track.GpsPoint
import moe.mgt.traceveil.core.track.TrackCodec
import moe.mgt.traceveil.core.cloud.RustTrackSummary as CloudRustTrackSummary
import moe.mgt.traceveil.core.cloud.TrackRegionClassificationResult as CloudTrackRegionClassificationResult
import moe.mgt.traceveil.core.native.RustTrackSummary as NativeRustTrackSummary

/**
 * Adapter implementing the cloud layer's [CloudEtl] port (`core/cloud/CloudContracts.kt`) on top
 * of [RustEtlBridge]. `CloudSyncStore` receives this via constructor injection so it never has to
 * know about JNA, `gpsl0_ffi` or the native DTO shapes.
 *
 * Semantics match `ios/Traceveil/Core/RustEtlBridge.swift`:
 * - [decodeTrack]: empty input -> empty list; GPSL0 errors are fatal and surface as
 *   [CloudEtlException]; GPZ decoding is prefix-tolerant (invalid trailing blocks are ignored) and
 *   returns whatever prefix Rust decoded.
 * - Every bridge failure ([RustEtlException] / [LinkageError]) is translated into
 *   [CloudEtlException] so `CloudSyncStore` can report it uniformly.
 * - Heavy JNA calls run on [dispatcher] (`Dispatchers.Default`) and block only that worker.
 */
class RustCloudEtlAdapter(
    private val bridge: RustEtlBridge = RustEtlBridge,
    private val dispatcher: CoroutineDispatcher = Dispatchers.Default,
) : CloudEtl {
    override suspend fun decodeTrack(bytes: ByteArray): List<GpsPoint> =
        withContext(dispatcher) {
            if (bytes.isEmpty()) return@withContext emptyList()
            try {
                if (TrackCodec.isGpsl0(bytes)) bridge.decodeGpsl0Points(bytes) else bridge.decodeGpz(bytes)
            } catch (e: RustEtlException) {
                throw CloudEtlException(e.message ?: "Rust GPSL0 解码失败", e)
            } catch (e: LinkageError) {
                throw CloudEtlException("原生库不可用: ${e.message}", e)
            }
        }

    override suspend fun encodeGpsl0V3(points: List<GpsPoint>): ByteArray =
        withContext(dispatcher) {
            try {
                bridge.encodeGpsl0V3(points)
            } catch (e: RustEtlException) {
                throw CloudEtlException(e.message ?: "Rust GPSL0 编码失败", e)
            } catch (e: LinkageError) {
                throw CloudEtlException("原生库不可用: ${e.message}", e)
            }
        }

    override suspend fun computeSummary(points: List<GpsPoint>): CloudRustTrackSummary =
        withContext(dispatcher) {
            val s: NativeRustTrackSummary =
                try {
                    bridge.computeSummary(points)
                } catch (e: RustEtlException) {
                    throw CloudEtlException(e.message ?: "Rust 统计计算失败", e)
                } catch (e: LinkageError) {
                    throw CloudEtlException("原生库不可用: ${e.message}", e)
                }
            CloudRustTrackSummary(
                pointCount = s.pointCount,
                distanceM = s.distanceM,
                durationS = s.durationS,
                elevGainM = s.elevGainM,
                minEle = s.minEle,
                maxEle = s.maxEle,
                startTime = s.startTime,
                endTime = s.endTime,
                minLat = s.minLat,
                maxLat = s.maxLat,
                minLon = s.minLon,
                maxLon = s.maxLon,
                overviewCoords = s.overviewCoords,
            )
        }

    override suspend fun rasterizeTrackFogBin(points: List<GpsPoint>): ByteArray =
        withContext(dispatcher) {
            try {
                bridge.rasterizeTrackFogBin(points)
            } catch (e: RustEtlException) {
                throw CloudEtlException(e.message ?: "Rust 迷雾光栅化失败", e)
            } catch (e: LinkageError) {
                throw CloudEtlException("原生库不可用: ${e.message}", e)
            }
        }

    override suspend fun mergeFogPack(
        baseFog: ByteArray,
        trackTilesBin: ByteArray,
        incrementVisitCount: Boolean,
    ): ByteArray =
        withContext(dispatcher) {
            try {
                bridge.mergeFogPack(baseFog, trackTilesBin, incrementVisitCount)
            } catch (e: RustEtlException) {
                throw CloudEtlException(e.message ?: "Rust 迷雾合并失败", e)
            } catch (e: LinkageError) {
                throw CloudEtlException("原生库不可用: ${e.message}", e)
            }
        }

    override suspend fun classifyMvtTile(
        mvtData: ByteArray,
        z15Keys: LongArray,
    ): List<Pair<Long, Long>> =
        withContext(dispatcher) {
            try {
                bridge.classifyMvtTile(mvtData, z15Keys).map { it.tileKey to it.rid }
            } catch (e: RustEtlException) {
                throw CloudEtlException(e.message ?: "Rust MVT 区域分类失败", e)
            } catch (e: LinkageError) {
                throw CloudEtlException("原生库不可用: ${e.message}", e)
            }
        }

    override suspend fun classifyTrackRegions(
        reqJson: ByteArray,
        trackTilesBin: ByteArray,
    ): CloudTrackRegionClassificationResult =
        withContext(dispatcher) {
            val out: ByteArray =
                try {
                    bridge.classifyTrackRegionsRaw(reqJson, trackTilesBin)
                } catch (e: RustEtlException) {
                    throw CloudEtlException(e.message ?: "Rust 行政区归类失败", e)
                } catch (e: LinkageError) {
                    throw CloudEtlException("原生库不可用: ${e.message}", e)
                }
            try {
                val parsed =
                    EtlJson.lenient.decodeFromString(
                        TrackRegionClassificationResult.serializer(),
                        out.toString(Charsets.UTF_8),
                    )
                CloudTrackRegionClassificationResult(
                    trackRegions = parsed.trackRegions,
                    visitedRegions = parsed.visitedRegions.map(VisitedRegion::toCloudVisitedRegion),
                )
            } catch (e: Exception) {
                throw CloudEtlException("行政区归类结果解析失败: ${e.message}", e)
            }
        }

    override suspend fun rebuildVisitedRegionsRaw(
        reqJson: ByteArray,
        fogBytes: ByteArray,
    ): ByteArray =
        withContext(dispatcher) {
            try {
                bridge.rebuildVisitedRegionsRaw(reqJson, fogBytes)
            } catch (e: RustEtlException) {
                throw CloudEtlException(e.message ?: "Rust 行政区全量重刷失败", e)
            } catch (e: LinkageError) {
                throw CloudEtlException("原生库不可用: ${e.message}", e)
            }
        }
}

/** Convenience: converts cloud region DTOs back into the ETL model. */
fun List<CloudVisitedRegion>.toEtlVisitedRegions(): List<VisitedRegion> = map { it.toEtlVisitedRegion() }
