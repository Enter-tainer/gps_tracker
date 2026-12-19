package moe.mgt.traceveil.ui.files

import java.io.File
import java.io.FileOutputStream

/**
 * Tiny bounded disk cache for raster basemap tiles, stored under `cacheDir/minimap-tiles/`.
 * Pure `java.io` so eviction and atomic writes can be unit-tested on the JVM.
 */
internal object MiniMapDiskCache {
    const val DEFAULT_MAX_BYTES: Long = 24L * 1024 * 1024
    const val DEFAULT_MAX_AGE_MILLIS: Long = 21L * 24 * 60 * 60 * 1000

    /** `root/<zoom>/<x>/<y>.png`, matching the usual XYZ tile ordering. */
    fun tileFile(root: File, zoom: Int, x: Int, y: Int): File =
        File(File(File(root, zoom.toString()), x.toString()), "$y.png")

    /** Writes [bytes] to a sibling temp file and renames it over [target]; best-effort. */
    fun writeAtomically(target: File, bytes: ByteArray): Boolean {
        val parent = target.parentFile ?: return false
        try {
            if (!parent.isDirectory && !parent.mkdirs() && !parent.isDirectory) return false
            val tmp = File(parent, ".${target.name}.${System.nanoTime()}.tmp")
            try {
                FileOutputStream(tmp).use { out ->
                    out.write(bytes)
                    out.flush()
                }
                if (tmp.renameTo(target)) return true
                // Windows/odd filesystems: replace explicitly.
                if (target.exists()) target.delete()
                return tmp.renameTo(target).also { ok -> if (!ok) tmp.delete() }
            } catch (_: Exception) {
                tmp.delete()
                return false
            }
        } catch (_: Exception) {
            return false
        }
    }

    /**
     * Drops tiles older than [maxAgeMillis], then the least-recently-used tiles until the
     * remaining bytes fit within [maxBytes]. Returns the number of files removed.
     */
    fun trim(
        root: File,
        maxBytes: Long = DEFAULT_MAX_BYTES,
        maxAgeMillis: Long = DEFAULT_MAX_AGE_MILLIS,
        now: Long = System.currentTimeMillis(),
    ): Int {
        if (!root.isDirectory) return 0
        val files = try {
            root.walkTopDown().filter { it.isFile && it.name.endsWith(".png") }.toList()
        } catch (_: Exception) {
            return 0
        }
        if (files.isEmpty()) return 0
        var removed = 0
        val survivors = ArrayList<File>(files.size)
        for (file in files) {
            val age = now - file.lastModified()
            if (age > maxAgeMillis) {
                if (file.delete()) removed++
            } else {
                survivors.add(file)
            }
        }
        var total = 0L
        for (file in survivors) total += file.length()
        if (total > maxBytes) {
            survivors.sortBy { it.lastModified() }
            for (file in survivors) {
                if (total <= maxBytes) break
                val len = file.length()
                if (file.delete()) {
                    total -= len
                    removed++
                }
            }
        }
        // Best-effort cleanup of now-empty zoom/x directories.
        try {
            root.walkBottomUp()
                .filter { it != root && it.isDirectory && it.list()?.isEmpty() == true }
                .forEach { it.delete() }
        } catch (_: Exception) {
            // Ignore cleanup failures.
        }
        return removed
    }
}
