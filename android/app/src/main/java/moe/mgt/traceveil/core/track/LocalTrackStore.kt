package moe.mgt.traceveil.core.track

import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.KSerializer
import kotlinx.serialization.Serializable
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.descriptors.nullable
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import moe.mgt.traceveil.core.cloud.CloudStoredRecord
import moe.mgt.traceveil.core.cloud.CloudTrackMetadata
import moe.mgt.traceveil.core.cloud.CloudTrackStore
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.Locale
import java.util.UUID
import kotlin.math.floor
import kotlin.math.min
import kotlin.math.roundToLong

// ---------------------------------------------------------------------------------------------
// JSON compatibility with iOS `LocalTrackStore.swift` / `GpzCodec.swift`
// ---------------------------------------------------------------------------------------------

/** Seconds between Unix epoch (1970-01-01T00:00:00Z) and Apple reference date (2001-01-01T00:00:00Z). */
private const val APPLE_EPOCH_OFFSET_SECONDS: Double = 978_307_200.0

/**
 * Encodes epoch milliseconds as a Foundation `Date` JSON value: seconds since 2001-01-01T00:00:00Z
 * as a JSON Double (Swift `JSONEncoder`'s default `.deferredToDate` strategy). Decoding accepts
 * any JSON number and converts back to epoch milliseconds rounded to the nearest millisecond.
 */
object AppleDateEpochMillisSerializer : KSerializer<Long> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor(
            "moe.mgt.traceveil.core.track.AppleDateEpochMillis",
            PrimitiveKind.DOUBLE,
        )

    override fun serialize(
        encoder: Encoder,
        value: Long,
    ) {
        encoder.encodeDouble(value / 1000.0 - APPLE_EPOCH_OFFSET_SECONDS)
    }

    override fun deserialize(decoder: Decoder): Long {
        val secondsSince2001 = decoder.decodeDouble()
        return ((secondsSince2001 + APPLE_EPOCH_OFFSET_SECONDS) * 1000.0).roundToLong()
    }
}

/** Nullable counterpart of [AppleDateEpochMillisSerializer] (omitted from JSON when null). */
@OptIn(ExperimentalSerializationApi::class)
object NullableAppleDateEpochMillisSerializer : KSerializer<Long?> {
    private val delegate = AppleDateEpochMillisSerializer
    override val descriptor: SerialDescriptor = delegate.descriptor.nullable

    override fun serialize(
        encoder: Encoder,
        value: Long?,
    ) {
        if (value == null) encoder.encodeNull() else delegate.serialize(encoder, value)
    }

    override fun deserialize(decoder: Decoder): Long? {
        if (decoder.decodeNotNullMark()) return delegate.deserialize(decoder)
        decoder.decodeNull()
        return null
    }
}

/** Encodes [UUID] as Foundation's uppercase hyphenated string (`UUID.uuidString`). */
object UppercaseUuidSerializer : KSerializer<UUID> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("moe.mgt.traceveil.core.track.UppercaseUuid", PrimitiveKind.STRING)

    override fun serialize(
        encoder: Encoder,
        value: UUID,
    ) {
        encoder.encodeString(value.toString().uppercase(Locale.US))
    }

    override fun deserialize(decoder: Decoder): UUID = UUID.fromString(decoder.decodeString())
}

/**
 * JSON configuration for `meta.json` (and legacy iOS `index.json`):
 * - key names are the Swift property names (same as [StoredTrackRecord]);
 * - nullable fields without defaults are omitted when null (`explicitNulls = false`,
 *   `encodeDefaults = false`), matching Swift's synthesized `encodeIfPresent`;
 * - during decoding missing nullable fields are treated as null, so iOS `index.json` entries
 *   lacking `gpxFilename`, `uploadedTrackId`, `uploadedAt`, or `TrackStats.startTimestamp`
 *   / `endTimestamp` decode cleanly.
 */
@OptIn(ExperimentalSerializationApi::class)
val localTrackJson: Json =
    Json {
        ignoreUnknownKeys = true
        encodeDefaults = false
        explicitNulls = false
        prettyPrint = false
    }

// ---------------------------------------------------------------------------------------------
// Models (field names mirror iOS StoredTrackRecord / PreviewCoord / TrackStats)
// ---------------------------------------------------------------------------------------------

/**
 * One offline track saved in `filesDir/tracks/<uuid>/`. JSON keys and value shapes match iOS
 * `StoredTrackRecord` (`LocalTrackStore.swift:10-30`) so `meta.json` is interchangeable with an
 * iOS `index.json` entry:
 * - `id`: uppercase UUID string;
 * - `downloadedAt` / `uploadedAt`: Foundation `Date` seconds since 2001-01-01 in JSON, exposed
 *   here as epoch milliseconds ([Long]);
 * - `gpxFilename`, `uploadedTrackId`, `uploadedAt` omitted when null;
 * - `stats`: [TrackStats] with `startTimestamp` / `endTimestamp` omitted when null.
 */
@Serializable
data class StoredTrackRecord(
    @Serializable(with = UppercaseUuidSerializer::class)
    val id: UUID,
    val sourceName: String,
    /** File name inside the record directory, e.g. `raw.gpz` / `raw.gpsl0` / `raw.<sourceExt>`. */
    val rawFilename: String,
    /** `track.gpx` when GPX was generated, null when the track had no points. */
    val gpxFilename: String? = null,
    @Serializable(with = AppleDateEpochMillisSerializer::class)
    val downloadedAt: Long,
    val rawByteCount: Int,
    /** True when the raw source is GPSL0 (name kept for iOS JSON compatibility). */
    val isCompressedSource: Boolean,
    val stats: TrackStats,
    val previewCoords: List<PreviewCoord>,
    val uploadedTrackId: String? = null,
    @Serializable(with = NullableAppleDateEpochMillisSerializer::class)
    val uploadedAt: Long? = null,
) {
    /** iOS `displayTitle`: `sourceName` with its path extension removed. */
    val displayTitle: String get() = titleWithoutExtension(sourceName)

    /** iOS `isUploaded`: true once a cloud track id was assigned. */
    val isUploaded: Boolean get() = uploadedTrackId != null
}

/**
 * Minimal cloud metadata needed for [LocalTrackStore.reconcileWithCloudTracks] (iOS takes
 * `CloudTrackMetadata`; this decouples the store from the full network DTO).
 *
 * @property id cloud track id, matched against the sanitised [StoredTrackRecord.displayTitle]
 * @property sourceFile iOS `source_file`, matched against [StoredTrackRecord.sourceName]
 * @property createdAt cloud `created_at` in epoch seconds; `-1` means "unknown, use now" for the
 *   local `uploadedAt` timestamp.
 */
data class CloudTrackMatch(
    val id: String,
    val sourceFile: String? = null,
    val createdAt: Long = -1L,
)

/** `NSString.deletingPathExtension` for the last path component. */
fun titleWithoutExtension(name: String): String {
    val slash = maxOf(name.lastIndexOf('/'), name.lastIndexOf('\\'))
    val dot = name.lastIndexOf('.')
    return if (dot > slash + 1) name.substring(0, dot) else name
}

/** iOS `replacingOccurrences(of: "[^a-zA-Z0-9_.-]", with: "_", options: .regularExpression)`. */
private val CLOUD_ID_DISALLOWED = Regex("[^a-zA-Z0-9_.-]")

internal fun sanitizeCloudTrackId(title: String): String = CLOUD_ID_DISALLOWED.replace(title, "_")

// ---------------------------------------------------------------------------------------------
// LocalTrackStore
// ---------------------------------------------------------------------------------------------

/**
 * Offline track library, Android counterpart of `ios/Traceveil/Core/LocalTrackStore.swift`.
 *
 * Layout under `filesDir` (no storage permissions required):
 * ```
 * tracks/
 *   <uuid>/
 *     raw.gpz | raw.gpsl0 | raw.<sourceExt>   original downloaded bytes
 *     track.gpx                               GPX 1.1 export (only when the track has points)
 *     meta.json                               StoredTrackRecord JSON (keys identical to iOS)
 * ```
 * The directory is scanned on construction and on [refresh]; [tracks] is a [StateFlow] sorted by
 * `downloadedAt` descending. Mutations run on [ioDispatcher] for `suspend` APIs, are guarded by a
 * single lock so the cloud adapter's synchronous calls are race-free, write files atomically
 * (temp file + rename) and publish the result through [tracks].
 *
 * Preview downsampling uses `maxCount = 160` ([DEFAULT_PREVIEW_MAX_COUNT]), matching iOS
 * `LocalTrackStore.downsamplePreview(_:maxCount:)` (`LocalTrackStore.swift:108`).
 */
class LocalTrackStore
    @JvmOverloads
    constructor(
        filesDir: File,
        private val ioDispatcher: CoroutineDispatcher = Dispatchers.IO,
    ) {
        private val tracksDir: File = File(filesDir, TRACKS_DIR_NAME)
        private val stateLock = Any()
        private val _tracks = MutableStateFlow<List<StoredTrackRecord>>(emptyList())

        /** All local records, newest first. Updated on the IO thread and observed by the UI. */
        val tracks: StateFlow<List<StoredTrackRecord>> = _tracks.asStateFlow()

        /** `filesDir/tracks`. */
        val tracksDirectory: File get() = tracksDir

        init {
            synchronized(stateLock) {
                try {
                    if (!tracksDir.exists()) tracksDir.mkdirs()
                } catch (_: SecurityException) {
                    // Scanning below simply yields an empty list.
                }
                _tracks.value = scanFromDiskLocked()
            }
        }

        // ---- Scanning / refresh -------------------------------------------------------------------

        private fun scanFromDiskLocked(): List<StoredTrackRecord> {
            if (!tracksDir.isDirectory) return emptyList()
            val dirs = tracksDir.listFiles { f -> f.isDirectory } ?: return emptyList()
            val out = ArrayList<StoredTrackRecord>(dirs.size)
            for (dir in dirs) {
                val meta = File(dir, META_FILENAME)
                if (!meta.isFile) continue
                try {
                    val rec = localTrackJson.decodeFromString(StoredTrackRecord.serializer(), meta.readText(Charsets.UTF_8))
                    if (!dir.name.equals(rec.id.toString(), ignoreCase = true)) continue
                    out.add(rec)
                } catch (_: Throwable) {
                    // Corrupt meta.json: skip the directory, keep the raw data for manual recovery.
                }
            }
            out.sortWith(compareByDescending<StoredTrackRecord> { it.downloadedAt }.thenBy { it.id.toString() })
            return out
        }

        /** Re-scan `tracks/` on the IO dispatcher and publish the result. */
        suspend fun refresh(): List<StoredTrackRecord> =
            withContext(ioDispatcher) {
                synchronized(stateLock) {
                    val scanned = scanFromDiskLocked()
                    _tracks.value = scanned
                    scanned
                }
            }

        /** Blocking variant of [refresh] (used during startup before a scope is available). */
        fun refreshBlocking(): List<StoredTrackRecord> =
            synchronized(stateLock) {
                val scanned = scanFromDiskLocked()
                _tracks.value = scanned
                scanned
            }

        // ---- Paths --------------------------------------------------------------------------------

        /** Directory `<tracksDir>/<uuid>` owned by [record]. */
        fun directoryFor(record: StoredTrackRecord): File = File(tracksDir, record.id.toString().lowercase(Locale.US))

        /** Raw file of [record]; path exists only when the track was fully saved. */
        fun rawFile(record: StoredTrackRecord): File {
            val dir = directoryFor(record)
            return safeChild(dir, record.rawFilename)
                ?: throw IllegalArgumentException("非法 rawFilename: ${record.rawFilename}")
        }

        /** GPX file of [record] (null when `gpxFilename` is null), mirroring iOS `gpxURL(for:)`. */
        fun gpxFile(record: StoredTrackRecord): File? {
            val name = record.gpxFilename ?: return null
            return safeChild(directoryFor(record), name)
        }

        /**
         * Resolve the GPX file that belongs to a raw track file: the sibling `track.gpx` when present,
         * otherwise the single `.gpx` file next to it, else null.
         */
        fun gpxFile(rawFile: File): File? {
            val parent = rawFile.parentFile ?: return null
            val canonical = File(parent, GPX_FILENAME)
            if (canonical.isFile) return canonical
            return parent.listFiles { f -> f.isFile && f.name.endsWith(".gpx", ignoreCase = true) }?.singleOrNull()
        }

        /** Reads the raw bytes of [record] synchronously; call from a background thread. */
        @Throws(IOException::class)
        fun readRawBytes(record: StoredTrackRecord): ByteArray {
            val file = rawFile(record)
            if (!file.isFile) throw IOException("原始轨迹文件不存在: ${file.absolutePath}")
            return file.readBytes()
        }

        /** iOS `loadFullPoints(for:)`: decode the full raw track on demand; [] on any read/decode error. */
        suspend fun loadFullPoints(record: StoredTrackRecord): List<GpsPoint> =
            withContext(ioDispatcher) {
                try {
                    val bytes = readRawBytes(record)
                    TrackCodec.decodeTrack(bytes)
                } catch (_: Exception) {
                    emptyList()
                }
            }

        // ---- Save ---------------------------------------------------------------------------------

        /**
         * Save a downloaded track (GPZ or GPSL0), mirroring `LocalTrackStore.saveDownloaded`:
         * decode, compute stats, downsample the preview (`maxCount = 96`), write raw + GPX + meta,
         * insert at the top of [tracks] and return the new record.
         *
         * The decode happens before any directory is created, so an unsupported/corrupt input throws
         * [TrackCodecException] without leaving partial files behind. IO failures throw [IOException].
         */
        @Throws(TrackCodecException::class, IOException::class)
        suspend fun saveDownloaded(
            sourceName: String,
            rawData: ByteArray,
        ): StoredTrackRecord =
            withContext(ioDispatcher) {
                synchronized(stateLock) { saveDownloadedLocked(sourceName, rawData) }
            }

        @Throws(TrackCodecException::class, IOException::class)
        private fun saveDownloadedLocked(
            sourceName: String,
            rawData: ByteArray,
        ): StoredTrackRecord {
            // Decode/stat before touching the filesystem (TrackCodecException propagates untouched).
            val points = TrackCodec.decodeTrack(rawData)
            val stats = TrackCodec.computeStats(points)
            val safeBase = titleWithoutExtension(sourceName).replace("/", "_")
            val isGpsl0 = TrackCodec.isGpsl0(rawData)
            val rawExt = rawExtensionFor(sourceName, isGpsl0)
            val rawFilename = "raw.$rawExt"
            val gpxFilename = if (points.isNotEmpty()) GPX_FILENAME else null
            val gpxBytes: ByteArray? =
                if (points.isNotEmpty()) {
                    TrackCodec.toGpxString(points, safeBase).toByteArray(Charsets.UTF_8)
                } else {
                    null
                }
            val preview = downsamplePreview(points, DEFAULT_PREVIEW_MAX_COUNT)
            val now = System.currentTimeMillis()
            val id = UUID.randomUUID()
            val record =
                StoredTrackRecord(
                    id = id,
                    sourceName = sourceName,
                    rawFilename = rawFilename,
                    gpxFilename = gpxFilename,
                    downloadedAt = now,
                    rawByteCount = rawData.size,
                    isCompressedSource = isGpsl0,
                    stats = stats,
                    previewCoords = preview,
                    uploadedTrackId = null,
                    uploadedAt = null,
                )

            val dir = File(tracksDir, id.toString())
            var dirCreated = false
            try {
                if (!tracksDir.exists() && !tracksDir.mkdirs() && !tracksDir.isDirectory) {
                    throw IOException("无法创建轨迹目录: ${tracksDir.absolutePath}")
                }
                if (!dir.mkdirs() && !dir.isDirectory) {
                    throw IOException("无法创建轨迹目录: ${dir.absolutePath}")
                }
                dirCreated = true
                writeAtomic(File(dir, rawFilename), rawData)
                if (gpxFilename != null && gpxBytes != null) {
                    writeAtomic(File(dir, gpxFilename), gpxBytes)
                }
                writeAtomic(File(dir, META_FILENAME), encodeRecord(record))
            } catch (t: Throwable) {
                if (dirCreated) runCatching { dir.deleteRecursively() }
                when (t) {
                    is TrackCodecException -> throw t
                    is IOException -> throw t
                    else -> throw IOException("保存轨迹失败: ${t.message}", t)
                }
            }

            _tracks.value = (listOf(record) + _tracks.value).sortedByDescending { it.downloadedAt }
            return record
        }

        // ---- Delete / mark uploaded ---------------------------------------------------------------

        /** Delete a record's directory (raw + GPX + meta) and remove it from [tracks]. */
        suspend fun delete(record: StoredTrackRecord): Boolean = deleteById(record.id)

        /** Delete by id; returns true when the id was present in [tracks]. */
        suspend fun deleteById(id: UUID): Boolean =
            withContext(ioDispatcher) {
                synchronized(stateLock) { deleteLocked(id) }
            }

        private fun deleteLocked(id: UUID): Boolean {
            val current = _tracks.value
            val existed = current.any { it.id == id }
            val dirs = tracksDir.listFiles { f -> f.isDirectory && f.name.equals(id.toString(), ignoreCase = true) }
            if (dirs != null) {
                for (d in dirs) {
                    if (isUnderTracksDir(d)) runCatching { d.deleteRecursively() }
                }
            }
            val next = current.filter { it.id != id }
            if (next.size != current.size) _tracks.value = next
            return existed
        }

        /**
         * Mark a local record as uploaded to the cloud (`uploadedTrackId` + `uploadedAt = now`),
         * rewrite its `meta.json` and publish the updated list. Returns the updated record or null
         * when [recordId] is unknown.
         */
        suspend fun markUploaded(
            recordId: UUID,
            cloudTrackId: String,
            uploadedAt: Long = System.currentTimeMillis(),
        ): StoredTrackRecord? =
            withContext(ioDispatcher) {
                synchronized(stateLock) { markUploadedLocked(recordId, cloudTrackId, uploadedAt) }
            }

        internal fun markUploadedLocked(
            recordId: UUID,
            cloudTrackId: String,
            uploadedAt: Long,
        ): StoredTrackRecord? {
            val current = _tracks.value
            val idx = current.indexOfFirst { it.id == recordId }
            if (idx < 0) return null
            val updated = current[idx].copy(uploadedTrackId = cloudTrackId, uploadedAt = uploadedAt)
            val next = current.toMutableList().also { it[idx] = updated }
            _tracks.value = next
            writeMetaQuietly(updated)
            return updated
        }

        // ---- Cloud reconciliation -----------------------------------------------------------------

        /**
         * iOS-exact reconciliation against cloud track metadata: for every local record without
         * `uploadedTrackId`, compute `candidateId = displayTitle` with every character outside
         * `[a-zA-Z0-9_.-]` replaced by `_`, then match `byId[candidateId]` (first track with that id)
         * or `bySource[sourceName]` (first track with that `source_file`, i.e. the newest `/api/bootstrap`
         * entry). On a hit sets `uploadedTrackId` and `uploadedAt = createdAt * 1000` (or now when
         * `createdAt < 0`), persists changed metas and returns the number of updated records.
         */
        suspend fun reconcileWithCloudTracks(cloudTracks: List<CloudTrackMatch>): Int =
            withContext(ioDispatcher) {
                synchronized(stateLock) { reconcileLocked(cloudTracks) }
            }

        /**
         * Reconcile against `/api/bootstrap` track metadata (`CloudTrackMetadata`), mapping
         * `id`, `source_file` and `created_at` into [CloudTrackMatch].
         */
        suspend fun reconcileWithCloudMetadata(cloudTracks: List<CloudTrackMetadata>): Int =
            withContext(ioDispatcher) { reconcileWithCloudMetadataBlocking(cloudTracks) }

        internal fun reconcileWithCloudMetadataBlocking(cloudTracks: List<CloudTrackMetadata>): Int =
            synchronized(stateLock) {
                reconcileLocked(
                    cloudTracks.map { CloudTrackMatch(id = it.id, sourceFile = it.sourceFile, createdAt = it.createdAt) },
                )
            }

        /** Convenience reconciliation when only the set of known cloud track ids is available. */
        suspend fun reconcileWithCloudIds(cloudIds: Set<String>): Int =
            reconcileWithCloudTracks(cloudIds.map { CloudTrackMatch(id = it, sourceFile = null, createdAt = -1L) })

        /**
         * Convenience reconciliation when only the set of cloud track titles is available: a local
         * record matches when its `displayTitle` is in [cloudTitles]; its `uploadedTrackId` is set to
         * the sanitised candidate id (`[a-zA-Z0-9_.-]` only, others become `_`).
         */
        suspend fun reconcileWithCloudTitles(cloudTitles: Set<String>): Int =
            reconcileWithCloudTracks(
                cloudTitles.map { CloudTrackMatch(id = sanitizeCloudTrackId(it), sourceFile = null, createdAt = -1L) },
            )

        private fun reconcileLocked(cloudTracks: List<CloudTrackMatch>): Int {
            if (cloudTracks.isEmpty()) return 0
            val byId = HashMap<String, CloudTrackMatch>()
            for (c in cloudTracks) byId.putIfAbsent(c.id, c)
            val bySource = HashMap<String, CloudTrackMatch>()
            for (c in cloudTracks) {
                val sf = c.sourceFile ?: continue
                bySource.putIfAbsent(sf, c)
            }
            val now = System.currentTimeMillis()
            val current = _tracks.value
            var changed = 0
            val next =
                current.map { rec ->
                    if (rec.uploadedTrackId != null) {
                        rec
                    } else {
                        val candidateId = sanitizeCloudTrackId(rec.displayTitle)
                        val match = byId[candidateId] ?: bySource[rec.sourceName]
                        if (match != null) {
                            changed++
                            rec.copy(
                                uploadedTrackId = match.id,
                                uploadedAt = if (match.createdAt >= 0L) match.createdAt * 1000L else now,
                            )
                        } else {
                            rec
                        }
                    }
                }
            if (changed > 0) {
                _tracks.value = next
                for (i in current.indices) {
                    val updated = next[i]
                    if (updated !== current[i]) writeMetaQuietly(updated)
                }
            }
            return changed
        }

        // ---- CloudTrackStore adapter --------------------------------------------------------------

        /** [CloudTrackStore] view over this store for injection into `CloudSyncStore`. */
        fun asCloudTrackStore(): CloudTrackStore = LocalTrackStoreCloudAdapter(this)

        // ---- Internal helpers ---------------------------------------------------------------------

        internal fun readRawBytesLocked(record: StoredTrackRecord): ByteArray = readRawBytes(record)

        private fun encodeRecord(record: StoredTrackRecord): ByteArray =
            localTrackJson.encodeToString(StoredTrackRecord.serializer(), record).toByteArray(Charsets.UTF_8)

        private fun writeMetaQuietly(record: StoredTrackRecord) {
            try {
                val dir = directoryFor(record)
                if (!dir.isDirectory && !dir.mkdirs() && !dir.isDirectory) return
                writeAtomic(File(dir, META_FILENAME), encodeRecord(record))
            } catch (_: Throwable) {
                // Best-effort persistence for markUploaded/reconcile, matching iOS `try? persistIndex()`.
            }
        }

        private fun isUnderTracksDir(dir: File): Boolean =
            try {
                val base = tracksDir.canonicalFile
                val target = dir.canonicalFile
                target.path == base.path || target.path.startsWith(base.path + File.separator)
            } catch (_: IOException) {
                false
            }

        companion object {
            const val TRACKS_DIR_NAME = "tracks"
            const val META_FILENAME = "meta.json"
            const val GPX_FILENAME = "track.gpx"

            /** Preview point cap; matches iOS `LocalTrackStore.swift:108` (`maxCount: 160`). */
            const val DEFAULT_PREVIEW_MAX_COUNT = 160

            /** Alias kept for source compatibility; identical to [DEFAULT_PREVIEW_MAX_COUNT]. */
            const val LEGACY_IOS_PREVIEW_MAX_COUNT = 160

            /**
             * Reserved names that would escape the record directory or break the layout; raw
             * filenames produced by this store are always `raw.<ext>`.
             */
            private fun safeChild(
                dir: File,
                name: String,
            ): File? {
                if (name.isEmpty() || name == "." || name == "..") return null
                if (name.contains('/') || name.contains('\\') || name.contains('\u0000')) return null
                return File(dir, name)
            }

            private fun rawExtensionFor(
                sourceName: String,
                isGpsl0: Boolean,
            ): String {
                if (isGpsl0) return "gpsl0"
                val slash = maxOf(sourceName.lastIndexOf('/'), sourceName.lastIndexOf('\\'))
                val dot = sourceName.lastIndexOf('.')
                val ext = if (dot > slash && dot < sourceName.length - 1) sourceName.substring(dot + 1) else ""
                val clean = ext.lowercase(Locale.US)
                return if (clean.isNotEmpty() && clean.length <= 16 && clean.all { it.isLetterOrDigit() }) clean else "gpz"
            }

            /** Atomic write: temp file in the same directory + fsync + rename over the target. */
            @Throws(IOException::class)
            internal fun writeAtomic(
                target: File,
                bytes: ByteArray,
            ) {
                val parent = target.parentFile ?: throw IOException("目标文件没有父目录: ${target.path}")
                if (!parent.isDirectory && !parent.mkdirs() && !parent.isDirectory) {
                    throw IOException("无法创建目录: ${parent.absolutePath}")
                }
                val tmp = File(parent, ".${target.name}.${System.nanoTime()}.tmp")
                try {
                    FileOutputStream(tmp).use { out ->
                        out.write(bytes)
                        out.flush()
                        out.fd.sync()
                    }
                    try {
                        Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
                    } catch (_: AtomicMoveNotSupportedException) {
                        Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING)
                    }
                } finally {
                    if (tmp.exists()) runCatching { tmp.delete() }
                }
            }

            /**
             * Downsamples [points] to at most [maxCount] preview coordinates, mirroring
             * `LocalTrackStore.downsamplePreview(_:maxCount:)`:
             * - empty -> `[]`; `count <= maxCount` -> all points;
             * - otherwise `step = (count - 1) / (maxCount - 1)` and index
             *   `min(count - 1, round(i * step))` (half-up, Swift `.rounded()`), for `i in 0 until maxCount`.
             */
            @JvmStatic
            @JvmOverloads
            fun downsamplePreview(
                points: List<GpsPoint>,
                maxCount: Int = DEFAULT_PREVIEW_MAX_COUNT,
            ): List<PreviewCoord> {
                if (points.isEmpty()) return emptyList()
                require(maxCount >= 1) { "maxCount 必须 >= 1" }
                if (maxCount == 1) return listOf(PreviewCoord(points[0].latitude, points[0].longitude))
                if (points.size <= maxCount) {
                    return points.map { PreviewCoord(it.latitude, it.longitude) }
                }
                val step = (points.size - 1).toDouble() / (maxCount - 1).toDouble()
                return (0 until maxCount).map { i ->
                    val idx = min(points.size - 1, floor(i * step + 0.5).toInt())
                    val p = points[idx]
                    PreviewCoord(p.latitude, p.longitude)
                }
            }
        }
    }

// ---------------------------------------------------------------------------------------------
// CloudTrackStore adapter (core/cloud/CloudContracts.kt)
// ---------------------------------------------------------------------------------------------

/** [CloudStoredRecord] view over a [StoredTrackRecord]; [id] is the iOS-style uppercase UUID. */
class StoredTrackCloudRecord(
    val record: StoredTrackRecord,
) : CloudStoredRecord {
    override val id: String get() = record.id.toString().uppercase(Locale.US)
    override val sourceName: String get() = record.sourceName
    override val uploadedTrackId: String? get() = record.uploadedTrackId
    override val isUploaded: Boolean get() = record.uploadedTrackId != null
}

/**
 * Adapts [LocalTrackStore] to the cloud layer's [CloudTrackStore] contract without conflicting
 * with the store's own `StateFlow` [LocalTrackStore.tracks] property. Obtain via
 * [LocalTrackStore.asCloudTrackStore].
 */
class LocalTrackStoreCloudAdapter(
    private val store: LocalTrackStore,
) : CloudTrackStore {
    override val tracks: List<CloudStoredRecord>
        get() = store.tracks.value.map { StoredTrackCloudRecord(it) }

    override fun readRawTrack(record: CloudStoredRecord): ByteArray {
        val rec =
            (record as? StoredTrackCloudRecord)?.record
                ?: store.tracks.value.firstOrNull { it.id.toString().equals(record.id, ignoreCase = true) }
                ?: throw IOException("未知的本地轨迹记录: ${record.id}")
        return store.readRawBytes(rec)
    }

    override fun markUploaded(
        recordId: String,
        cloudTrackId: String,
    ) {
        val uuid =
            try {
                UUID.fromString(recordId)
            } catch (_: IllegalArgumentException) {
                store.tracks.value
                    .firstOrNull { it.id.toString().equals(recordId, ignoreCase = true) }
                    ?.id
            } ?: return
        store.markUploadedLocked(uuid, cloudTrackId, System.currentTimeMillis())
    }

    override fun reconcileWithCloudTracks(cloudTracks: List<CloudTrackMetadata>) {
        store.reconcileWithCloudMetadataBlocking(cloudTracks)
    }
}

/** Convenience extension: `store.asCloudTrackStore()`. */
fun LocalTrackStore.toCloudTrackStore(): CloudTrackStore = LocalTrackStoreCloudAdapter(this)
