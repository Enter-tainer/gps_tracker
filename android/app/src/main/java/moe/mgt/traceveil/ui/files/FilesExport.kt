package moe.mgt.traceveil.ui.files

import android.app.Activity
import android.content.ClipData
import android.content.Context
import android.content.Intent
import androidx.core.content.FileProvider
import moe.mgt.traceveil.core.track.StoredTrackRecord
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.LinkOption
import java.nio.file.StandardCopyOption
import java.util.Locale

/**
 * Pure file-naming helpers for exported/shared track copies.
 *
 * iOS `LocalTrackStore.swift` names its stored/shared files from the track title: the GPX is
 * `<safeBase>.gpx` and the raw file is `<safeBase>_<unixSeconds>.<ext>` (`safeBase` replaces `/`
 * with `_`). Android keeps the original per-track files as internal `track.gpx` / `raw.*`, so the
 * export staging step derives user-facing names here instead.
 */
internal object ExportNames {
    const val FALLBACK_BASE = "track"

    /** Hard UTF-8 byte budget for the title-derived base (leaves room for `_<stamp>.<ext>` within 255 B). */
    const val MAX_BASE_UTF8_BYTES = 160

    const val MAX_EXT_LENGTH = 16

    private const val EXTRA_INVALID_CHARS = ":\"*?<>|"
    private val WINDOWS_RESERVED = Regex("^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])$", RegexOption.IGNORE_CASE)

    /**
     * Converts a display title into a safe filename base:
     * - path separators (`/`, `\`), control characters and the remaining cross-platform invalid
     *   set (`: " * ? < > |`) become `_`;
     * - leading/trailing whitespace and dots are trimmed (prevents hidden files and trailing-dot
     *   names that are rejected by Windows/SMB share targets); `.` / `..` / empty → [fallback];
     * - Windows reserved device names (`CON`, `NUL`, `COM1`, ... even with an extension) get a
     *   `_` prefix;
     * - the result is truncated on Unicode code-point boundaries to [MAX_BASE_UTF8_BYTES].
     * Unicode letters, spaces and inner dots are preserved.
     */
    fun safeBase(
        title: String,
        fallback: String = FALLBACK_BASE,
    ): String {
        val replaced = StringBuilder(title.length)
        for (ch in title) {
            replaced.append(
                when {
                    ch == '/' || ch == '\\' -> '_'
                    ch.code < 0x20 || ch.code == 0x7F -> '_'
                    EXTRA_INVALID_CHARS.indexOf(ch) >= 0 -> '_'
                    else -> ch
                },
            )
        }
        var base = trimBase(replaced.toString())
        if (base.isEmpty() || base == "." || base == "..") return fallback
        base = truncateUtf8(base, MAX_BASE_UTF8_BYTES)
        base = trimBase(base)
        if (base.isEmpty() || base == "." || base == "..") return fallback
        val reservedStem = base.substringBefore('.').trimEnd()
        if (WINDOWS_RESERVED.matches(reservedStem)) {
            base = truncateUtf8("_$base", MAX_BASE_UTF8_BYTES)
            base = trimBase(base)
        }
        return base.ifEmpty { fallback }
    }

    private fun trimBase(s: String): String = s.trim { it.isWhitespace() || it == '.' }

    /** GPX export copy name: `<safeBase>.gpx` (no timestamp, matching iOS `gpxFilename`). */
    fun gpxName(title: String): String = "${safeBase(title)}.gpx"

    /**
     * Extension for a raw export copy. GPSL0 content always exports as `gpsl0`; otherwise the
     * extension recorded in [rawFilename] (`raw.<ext>`) is used when it is a 1..16 char ASCII
     * alphanumeric extension other than `gpsl0`, falling back to `gpz`.
     */
    fun rawExtension(
        isGpsl0: Boolean,
        rawFilename: String,
    ): String {
        if (isGpsl0) return "gpsl0"
        val dot = rawFilename.indexOf('.')
        val candidate =
            if (dot >= 0 && dot < rawFilename.length - 1) {
                rawFilename.substring(dot + 1).lowercase(Locale.ROOT)
            } else {
                ""
            }
        val valid =
            candidate.length in 1..MAX_EXT_LENGTH &&
                candidate.all { it in 'a'..'z' || it in '0'..'9' } &&
                candidate != "gpsl0"
        return if (valid) candidate else "gpz"
    }

    /** Raw export copy name: `<safeBase>_<unixSeconds>.<ext>` (iOS `rawFilename` pattern). */
    fun rawName(
        title: String,
        downloadedAtMillis: Long,
        isGpsl0: Boolean,
        rawFilename: String,
    ): String {
        val stampSeconds = if (downloadedAtMillis < 0L) 0L else downloadedAtMillis / 1000L
        return "${safeBase(title)}_$stampSeconds.${rawExtension(isGpsl0, rawFilename)}"
    }

    fun gpxName(record: StoredTrackRecord): String = gpxName(record.displayTitle)

    fun rawName(record: StoredTrackRecord): String =
        rawName(record.displayTitle, record.downloadedAt, record.isCompressedSource, record.rawFilename)

    private fun truncateUtf8(
        s: String,
        maxBytes: Int,
    ): String {
        if (s.toByteArray(Charsets.UTF_8).size <= maxBytes) return s
        val out = StringBuilder(s.length)
        var used = 0
        var i = 0
        while (i < s.length) {
            val cp = s.codePointAt(i)
            val piece = String(Character.toChars(cp))
            val bytes = piece.toByteArray(Charsets.UTF_8).size
            if (used + bytes > maxBytes) break
            out.append(piece)
            used += bytes
            i += Character.charCount(cp)
        }
        return out.toString()
    }
}

/**
 * Stages copies of local track files under `cacheDir/shared/` for sharing through [FileProvider].
 *
 * Why copies instead of sharing the internal track files directly:
 * - internal files are named `track.gpx` / `raw.*`, which loses the user's track title in share
 *   targets; staged copies carry the iOS-style title-derived names from [ExportNames];
 * - `cacheDir/shared/` is already exposed by `res/xml/file_paths.xml` (`shared_cache`) and is
 *   excluded from Auto Backup by Android automatically;
 * - writes are atomic (temp + fsync + rename) so a share target never observes a partial file;
 * - collisions with an existing staged file of the same name are resolved by reusing the name for
 *   identical content and appending `_2`, `_3`, ... before the extension for different content
 *   (no silent overwrite of a previously shared file);
 * - cleanup is bounded: after each stage at most [MAX_STAGED_FILES] files remain and files older
 *   than [MAX_STAGED_AGE_MS] are deleted (the just-staged file is always kept).
 */
internal object ExportStaging {
    const val SHARED_DIR_NAME = "shared"
    const val MAX_STAGED_FILES = 24
    const val MAX_STAGED_AGE_MS = 24L * 60L * 60L * 1000L
    private const val MAX_COLLISION_ATTEMPTS = 1000

    fun stagingDir(cacheDir: File): File = File(cacheDir, SHARED_DIR_NAME)

    fun stageGpx(
        cacheDir: File,
        sourceGpx: File,
        title: String,
        nowMs: Long = System.currentTimeMillis(),
    ): File = stageCopy(stagingDir(cacheDir), sourceGpx, ExportNames.gpxName(title), nowMs)

    fun stageRaw(
        cacheDir: File,
        sourceRaw: File,
        record: StoredTrackRecord,
        nowMs: Long = System.currentTimeMillis(),
    ): File = stageCopy(stagingDir(cacheDir), sourceRaw, ExportNames.rawName(record), nowMs)

    fun stageRaw(
        cacheDir: File,
        sourceRaw: File,
        title: String,
        downloadedAtMillis: Long,
        isGpsl0: Boolean,
        rawFilename: String,
        nowMs: Long = System.currentTimeMillis(),
    ): File =
        stageCopy(
            stagingDir(cacheDir),
            sourceRaw,
            ExportNames.rawName(title, downloadedAtMillis, isGpsl0, rawFilename),
            nowMs,
        )

    /**
     * Copies [sourceFile]'s bytes into [sharedDir] under [desiredName] (or a collision suffix),
     * then prunes old/excess staged files. Returns the staged file. IO failures throw [IOException].
     */
    @Synchronized
    @JvmOverloads
    fun stageCopy(
        sharedDir: File,
        sourceFile: File,
        desiredName: String,
        nowMs: Long = System.currentTimeMillis(),
        maxFiles: Int = MAX_STAGED_FILES,
        maxAgeMs: Long = MAX_STAGED_AGE_MS,
    ): File {
        require(maxFiles >= 1) { "maxFiles 必须 >= 1" }
        require(maxAgeMs >= 0L) { "maxAgeMs 必须 >= 0" }
        require(
            desiredName.isNotEmpty() && desiredName != "." && desiredName != ".." &&
                !desiredName.contains('/') && !desiredName.contains('\\') && !desiredName.contains('\u0000'),
        ) { "非法导出文件名: $desiredName" }
        if (!sourceFile.isFile) throw IOException("文件不存在: ${sourceFile.name}")
        val bytes = sourceFile.readBytes()

        if (sharedDir.exists() && !sharedDir.isDirectory) {
            throw IOException("导出目录不可用: ${sharedDir.absolutePath}")
        }
        if (!sharedDir.isDirectory && !sharedDir.mkdirs() && !sharedDir.isDirectory) {
            throw IOException("无法创建导出目录: ${sharedDir.absolutePath}")
        }

        val (name, reuseExisting) = chooseTargetName(sharedDir, desiredName, bytes)
        val target = File(sharedDir, name)
        if (!reuseExisting) {
            writeAtomic(target, bytes)
        }
        // Best-effort mtime refresh so pruning treats the just-shared export as newest.
        runCatching { target.setLastModified(nowMs) }
        prune(sharedDir, nowMs, exclude = target, maxFiles = maxFiles, maxAgeMs = maxAgeMs)
        return target
    }

    /**
     * Picks the staged file name for [desiredName]:
     * - absent → `(desiredName, false)`;
     * - existing regular file with identical [bytes] → `(desiredName, true)` (reuse, no rewrite);
     * - otherwise appends `_2`, `_3`, ... before the extension until a free/identical name is
     *   found. Existing directories and symlinks are skipped (never overwritten).
     * Returns `(name, reuseExisting)`.
     */
    internal fun chooseTargetName(
        sharedDir: File,
        desiredName: String,
        bytes: ByteArray,
    ): Pair<String, Boolean> {
        val dot = desiredName.lastIndexOf('.')
        val stem = if (dot > 0) desiredName.substring(0, dot) else desiredName
        val ext = if (dot > 0) desiredName.substring(dot) else ""
        for (n in 1..MAX_COLLISION_ATTEMPTS) {
            val candidate = if (n == 1) desiredName else "${stem}_$n$ext"
            val file = File(sharedDir, candidate)
            val path = file.toPath()
            if (Files.isRegularFile(path, LinkOption.NOFOLLOW_LINKS)) {
                if (sameContent(file, bytes)) return candidate to true
                continue
            }
            if (file.exists() || Files.exists(path, LinkOption.NOFOLLOW_LINKS)) {
                // Directory or symlink: never replace it.
                continue
            }
            return candidate to false
        }
        return "${stem}_${System.nanoTime()}$ext" to false
    }

    /**
     * Bounds staged exports: keeps at most [maxFiles] regular files (including [exclude], the file
     * just staged) and deletes anything older than [maxAgeMs]. [exclude] is never deleted.
     * Directories and symlinks are left untouched. Returns the number of deleted files.
     */
    @JvmStatic
    @JvmOverloads
    fun prune(
        sharedDir: File,
        nowMs: Long,
        exclude: File? = null,
        maxFiles: Int = MAX_STAGED_FILES,
        maxAgeMs: Long = MAX_STAGED_AGE_MS,
    ): Int {
        val entries = sharedDir.listFiles() ?: return 0
        val regularFiles = entries.filter { it.isFile && !isSymlink(it) }
        val excludePresent = exclude != null && regularFiles.any { sameFile(it, exclude) }
        val keepBudget = (maxFiles - if (excludePresent) 1 else 0).coerceAtLeast(0)
        val others =
            regularFiles
                .filter { exclude == null || !sameFile(it, exclude) }
                .sortedWith(compareByDescending<File> { it.lastModified() }.thenByDescending { it.name })
        var kept = 0
        var deleted = 0
        for (file in others) {
            val age = nowMs - file.lastModified()
            val tooOld = age > maxAgeMs
            if (tooOld || kept >= keepBudget) {
                if (runCatching { file.delete() }.getOrDefault(false)) deleted += 1
            } else {
                kept += 1
            }
        }
        return deleted
    }

    private fun sameFile(
        a: File,
        b: File,
    ): Boolean =
        try {
            a.canonicalFile == b.canonicalFile
        } catch (_: IOException) {
            a.absoluteFile == b.absoluteFile
        }

    private fun isSymlink(file: File): Boolean =
        try {
            Files.isSymbolicLink(file.toPath())
        } catch (_: Exception) {
            false
        }

    private fun sameContent(
        file: File,
        bytes: ByteArray,
    ): Boolean =
        try {
            file.length() == bytes.size.toLong() && file.readBytes().contentEquals(bytes)
        } catch (_: IOException) {
            false
        }

    /** Atomic write: temp file in the target directory + fsync + rename over [target]. */
    private fun writeAtomic(
        target: File,
        bytes: ByteArray,
    ) {
        val parent = target.parentFile ?: throw IOException("目标文件没有父目录: ${target.path}")
        val tmp = File(parent, ".${target.name}.${System.nanoTime()}.tmp")
        try {
            FileOutputStream(tmp).use { out ->
                out.write(bytes)
                out.flush()
                out.fd.sync()
            }
            try {
                Files.move(
                    tmp.toPath(),
                    target.toPath(),
                    StandardCopyOption.ATOMIC_MOVE,
                    StandardCopyOption.REPLACE_EXISTING,
                )
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(tmp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING)
            }
        } finally {
            if (tmp.exists()) runCatching { tmp.delete() }
        }
    }
}

/**
 * Shares a local track file through the system chooser using a [FileProvider] URI.
 *
 * Files are first staged as title-named copies under `cacheDir/shared/` (see [ExportStaging]);
 * the provider authority is `${context.packageName}.fileprovider`
 * (`moe.mgt.traceveil.fileprovider`) and `res/xml/file_paths.xml` exposes `cache-path shared/`.
 * All failures are thrown to the caller so the screen can surface an inline error banner.
 */
internal object TrackShare {
    const val MIME_GPX = "application/gpx+xml"
    const val MIME_RAW = "application/octet-stream"

    /** Stages and shares [sourceGpx] as `<displayTitle>.gpx` for [record]. */
    fun shareGpx(
        context: Context,
        record: StoredTrackRecord,
        sourceGpx: File,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        val staged = ExportStaging.stageGpx(context.cacheDir, sourceGpx, record.displayTitle, nowMs)
        share(
            context = context,
            file = staged,
            mimeType = MIME_GPX,
            chooserTitle = "导出 / 分享 GPX",
            subject = "${record.displayTitle} · GPX",
        )
    }

    /** Stages and shares [file] as `<safeBase(title)>.gpx`. */
    fun shareGpx(
        context: Context,
        file: File,
        title: String,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        val staged = ExportStaging.stageGpx(context.cacheDir, file, title, nowMs)
        share(
            context = context,
            file = staged,
            mimeType = MIME_GPX,
            chooserTitle = "导出 / 分享 GPX",
            subject = "$title · GPX",
        )
    }

    /**
     * Stages and shares [sourceRaw] as `<displayTitle>_<downloadedAt unix seconds>.<ext>` for
     * [record], preserving the original raw bytes and using the record's actual GPSL0/GPZ type.
     */
    fun shareRaw(
        context: Context,
        record: StoredTrackRecord,
        sourceRaw: File,
        nowMs: Long = System.currentTimeMillis(),
    ) {
        val staged = ExportStaging.stageRaw(context.cacheDir, sourceRaw, record, nowMs)
        share(
            context = context,
            file = staged,
            mimeType = MIME_RAW,
            chooserTitle = "导出原始文件",
            subject = "${record.displayTitle} · 原始轨迹",
        )
    }

    /** Fallback overload for callers without a record; derives the extension from [file]'s name. */
    fun shareRaw(
        context: Context,
        file: File,
        title: String,
        downloadedAtMillis: Long = file.lastModified(),
        nowMs: Long = System.currentTimeMillis(),
    ) {
        val staged =
            ExportStaging.stageRaw(
                cacheDir = context.cacheDir,
                sourceRaw = file,
                title = title,
                downloadedAtMillis = downloadedAtMillis,
                isGpsl0 = file.name.endsWith(".gpsl0", ignoreCase = true),
                rawFilename = file.name,
                nowMs = nowMs,
            )
        share(
            context = context,
            file = staged,
            mimeType = MIME_RAW,
            chooserTitle = "导出原始文件",
            subject = "$title · 原始轨迹",
        )
    }

    private fun share(
        context: Context,
        file: File,
        mimeType: String,
        chooserTitle: String,
        subject: String,
    ) {
        if (!file.isFile) throw IllegalStateException("文件不存在: ${file.name}")
        val authority = "${context.packageName}.fileprovider"
        val uri = FileProvider.getUriForFile(context, authority, file)
        val send =
            Intent(Intent.ACTION_SEND).apply {
                type = mimeType
                putExtra(Intent.EXTRA_STREAM, uri)
                putExtra(Intent.EXTRA_SUBJECT, subject)
                clipData = ClipData.newUri(context.contentResolver, file.name, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        val chooser =
            Intent.createChooser(send, chooserTitle).apply {
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        if (context !is Activity) {
            chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(chooser)
    }
}
