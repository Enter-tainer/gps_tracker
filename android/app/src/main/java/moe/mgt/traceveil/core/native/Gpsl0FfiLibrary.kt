package moe.mgt.traceveil.core.native

import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer

/**
 * JNA mapping of the C ABI declared in `ios/Bridging/gpsl0_ffi.h` and implemented by
 * `gpsl0/gpsl0-ffi/src/lib.rs` (exported as `libgpsl0_ffi.so` / `gpsl0_ffi.dll`).
 *
 * Conventions:
 * - `u32` parameters and return values travel as Java `Int` bit patterns. Values >= 2^31 such as
 *   tile keys or region ids keep their exact 32-bit pattern; convert with [Integer.toUnsignedLong].
 * - `const int32_t*` / `const uint32_t*` / `const float*` inputs are passed as primitive arrays;
 *   JNA copies them to a temporary native buffer for the duration of the call.
 * - Every function returning `uint8_t *` returns an owned Rust `Vec` whose first 4 bytes are the
 *   little-endian total length. The pointer MUST be released with [gpsl0_free_result] exactly once.
 * - `void *` handles returned by `tv_fog_handle_new` / `tv_region_state_new` are raw
 *   [Pointer]s owned by the caller and released with `tv_fog_handle_free` / `tv_region_state_free`.
 */
@Suppress("ktlint:standard:function-naming")
public interface Gpsl0FfiLibrary : Library {
    fun gpsl0_free_result(ptr: Pointer?)

    // --- gpsl0-core ---
    fun gpsl0_encode_v3(
        tPtr: IntArray?,
        latPtr: IntArray?,
        lonPtr: IntArray?,
        altPtr: IntArray?,
        nPoints: Int,
    ): Pointer?

    fun gpsl0_decode(
        bytesPtr: ByteArray?,
        bytesLen: Int,
    ): Pointer?

    fun gpsl0_inspect_header(
        bytesPtr: ByteArray?,
        bytesLen: Int,
    ): Pointer?

    // --- traceveil-etl: tracks, summary, fog ---
    fun tv_decode_gpz(
        bytesPtr: ByteArray?,
        bytesLen: Int,
    ): Pointer?

    fun tv_encode_gpz_v2(
        tPtr: IntArray?,
        latPtr: IntArray?,
        lonPtr: IntArray?,
        altPtr: IntArray?,
        nPoints: Int,
    ): Pointer?

    fun tv_compute_summary_json(
        tPtr: IntArray?,
        latPtr: IntArray?,
        lonPtr: IntArray?,
        altPtr: IntArray?,
        nPoints: Int,
    ): Pointer?

    fun tv_rasterize_track_fog(
        tPtr: IntArray?,
        latPtr: IntArray?,
        lonPtr: IntArray?,
        altPtr: IntArray?,
        nPoints: Int,
    ): Pointer?

    fun tv_merge_fog_pack(
        baseFogPtr: ByteArray?,
        baseFogLen: Int,
        trackTilesPtr: ByteArray?,
        trackTilesLen: Int,
        incVisit: Int,
    ): Pointer?

    fun tv_classify_mvt_tile(
        mvtPtr: ByteArray?,
        mvtLen: Int,
        keysPtr: IntArray?,
        keysLen: Int,
    ): Pointer?

    fun tv_classify_track_regions_json(
        reqPtr: ByteArray?,
        reqLen: Int,
        trackTilesPtr: ByteArray?,
        trackTilesLen: Int,
    ): Pointer?

    fun tv_rebuild_visited_regions_json(
        reqPtr: ByteArray?,
        reqLen: Int,
        fogPtr: ByteArray?,
        fogLen: Int,
    ): Pointer?

    // --- Stateful fog renderer handle ---
    fun tv_fog_handle_new(
        fogPtr: ByteArray?,
        fogLen: Int,
    ): Pointer?

    fun tv_fog_handle_free(handle: Pointer?)

    fun tv_fog_handle_stats_json(handle: Pointer?): Pointer?

    fun tv_fog_handle_render_tile(
        handle: Pointer?,
        z: Int,
        x: Int,
        y: Int,
        unusedFlag: Int,
        style: Int,
        opacity: Int,
    ): Pointer?

    // --- Stateful region choropleth renderer handle ---
    fun tv_region_state_new(
        ridsPtr: IntArray?,
        heatsPtr: FloatArray?,
        count: Int,
    ): Pointer?

    fun tv_region_state_free(handle: Pointer?)

    fun tv_render_region_mvt_tile(
        stateHandle: Pointer?,
        mvtPtr: ByteArray?,
        mvtLen: Int,
        layerId: Int,
        tileZ: Int,
        tileX: Int,
        tileY: Int,
        mvtZ: Int,
        mvtX: Int,
        mvtY: Int,
        unusedFlag: Int,
        shroudAlpha: Int,
        selectedRid: Int,
        outSize: Int,
    ): Pointer?
}

/**
 * Loads the native library lazily so that a missing ABI/library produces a readable
 * [NativeLibraryException] at the first FFI call instead of crashing a class initializer.
 *
 * Library resolution order:
 * 1. JVM system property [LIBRARY_PROPERTY] (`-Dtraceveil.native.lib=/abs/path/to/gpsl0_ffi.dll`)
 * 2. Environment variable [LIBRARY_ENV] (handy for spawned unit-test workers)
 * 3. Default `gpsl0_ffi`: on Android JNA resolves the APK-packaged
 *    `lib/<abi>/libgpsl0_ffi.so`; on a desktop JVM it resolves `gpsl0_ffi.dll` / `.so` / `.dylib`
 *    from `jna.library.path` / `java.library.path` / `PATH`.
 *
 * Test hook: [JNA_BOOT_PATH_ENV] is copied into `jna.boot.library.path` before JNA initialises,
 * so a desktop JVM test can point at a directory holding `jnidispatch.dll` without extra JVM flags.
 */
object NativeFfi {
    const val LIBRARY_NAME = "gpsl0_ffi"
    const val LIBRARY_PROPERTY = "traceveil.native.lib"
    const val LIBRARY_ENV = "TRACEVEIL_NATIVE_LIB"
    const val JNA_BOOT_PATH_ENV = "TRACEVEIL_JNA_BOOT_PATH"

    @Volatile
    private var loaded: Gpsl0FfiLibrary? = null

    @Volatile
    private var loadFailure: NativeLibraryException? = null

    val library: Gpsl0FfiLibrary
        get() {
            loaded?.let { return it }
            loadFailure?.let { throw it }
            synchronized(this) {
                loaded?.let { return it }
                loadFailure?.let { throw it }
                return try {
                    load().also { loaded = it }
                } catch (e: NativeLibraryException) {
                    loadFailure = e
                    throw e
                }
            }
        }

    /** True when the platform FFI library has been (or can be) loaded. Never throws. */
    fun isAvailable(): Boolean =
        try {
            library
            true
        } catch (_: Throwable) {
            false
        }

    /** Returns the resolution failure of a previous load attempt, if any. */
    fun loadFailureOrNull(): NativeLibraryException? = loadFailure

    private fun load(): Gpsl0FfiLibrary {
        val spec =
            System.getProperty(LIBRARY_PROPERTY)?.trim()?.takeIf { it.isNotEmpty() }
                ?: System.getenv(LIBRARY_ENV)?.trim()?.takeIf { it.isNotEmpty() }
                ?: LIBRARY_NAME
        try {
            // Must run before JNA's Native class static initialiser looks up jnidispatch.
            if (System.getProperty("jna.boot.library.path").isNullOrBlank()) {
                System.getenv(JNA_BOOT_PATH_ENV)?.trim()?.takeIf { it.isNotEmpty() }?.let {
                    System.setProperty("jna.boot.library.path", it)
                }
            }
            return Native.load(spec, Gpsl0FfiLibrary::class.java)
        } catch (t: Throwable) {
            throw NativeLibraryException(
                "无法加载原生库 $spec (JNA): ${t.javaClass.simpleName}: ${t.message ?: "no message"}. " +
                    "Android 需确认 APK 打包了对应 ABI 的 libgpsl0_ffi.so（当前仅 arm64-v8a）；" +
                    "JVM 测试可用 -D$LIBRARY_PROPERTY=<gpsl0_ffi.dll 绝对路径> 指定宿主库。",
                t,
            )
        }
    }
}
