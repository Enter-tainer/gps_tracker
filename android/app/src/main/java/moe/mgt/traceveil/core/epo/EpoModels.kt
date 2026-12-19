package moe.mgt.traceveil.core.epo

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json

enum class EpoProfile(
    val raw: String,
    val profileCode: Int,
    val title: String,
    val subtitle: String,
) {
    THREE_DAY("3d", 1, "3 天精简 (快速)", "体积小，蓝牙推送约 5-10 秒"),
    FOURTEEN_DAY("14d", 0, "长周期 (~9天)", "四星座共享芯片空间：GPS/GLO 约 9 天 · GAL 7 天 · BDS 3 天"),
    ;

    companion object {
        fun fromRaw(raw: String?): EpoProfile = entries.firstOrNull { it.raw == raw } ?: THREE_DAY
    }
}

@Serializable
data class EpoManifestSource(
    val name: String,
    val url: String? = null,
    val etag: String? = null,
    val offset: Int = 0,
    val bytes: Int = 0,
    val records: Int = 0,
    val sha256: String? = null,
)

@Serializable
data class EpoManifest(
    @SerialName("generatedAt") val generatedAt: String = "",
    val bytes: Int = 0,
    val records: Int = 0,
    val files: Int = 0,
    val validUntil: String? = null,
    val sources: List<EpoManifestSource> = emptyList(),
)

data class CachedEpoBundle(
    val data: ByteArray,
    val manifest: EpoManifest,
    val fetchedAt: Long,
) {
    override fun equals(other: Any?): Boolean = this === other

    override fun hashCode(): Int = System.identityHashCode(this)
}

data class PreparedEpoUpload(
    val profile: EpoProfile,
    val rawPayload: ByteArray,
    val recordCount: Int,
    val setsBySystem: Map<String, Int>,
    val manifest: EpoManifest,
    val refUtcSec: Long,
    val refLat: Double?,
    val refLon: Double?,
    val refAltM: Double?,
)

data class EpoSelection(
    val payload: ByteArray,
    val recordCount: Int,
    val setsBySystem: Map<String, Int>,
)

val EpoJson: Json =
    Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
    }
