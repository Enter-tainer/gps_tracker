package moe.mgt.traceveil.ui.files

import moe.mgt.traceveil.core.track.GpsPoint
import moe.mgt.traceveil.core.track.StoredTrackRecord
import moe.mgt.traceveil.core.track.TrackCodec
import moe.mgt.traceveil.core.track.TrackStats
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.w3c.dom.Element
import java.io.File
import java.io.IOException
import java.nio.charset.StandardCharsets
import java.util.UUID
import javax.xml.parsers.DocumentBuilderFactory

// ---- 1. Pure export filename helpers ------------------------------------------------------------

class ExportNamesTest {
    private fun cjkBytes(s: String) = s.toByteArray(StandardCharsets.UTF_8).size

    @Test
    fun safeBasePreservesNormalTitlesUnicodeSpacesAndInnerDots() {
        assertEquals("2025-05-03_Shanghai", ExportNames.safeBase("2025-05-03_Shanghai"))
        assertEquals("Trip_ Day 1", ExportNames.safeBase("Trip: Day 1"))
        assertEquals("無題 · 上海 2025", ExportNames.safeBase("無題 · 上海 2025"))
        assertEquals("a.b final", ExportNames.safeBase("a.b final"))
        assertEquals("照片 (3)", ExportNames.safeBase("照片 (3)"))
        assertEquals("padded", ExportNames.safeBase("  padded  "))
        assertEquals("emoji 😀 trip", ExportNames.safeBase("emoji 😀 trip"))
    }

    @Test
    fun safeBaseReplacesPathSeparatorsControlsAndCrossPlatformInvalidChars() {
        assertEquals("a_b_c", ExportNames.safeBase("a/b\\c"))
        assertEquals("a_b_c_d_e_f_g_h", ExportNames.safeBase("a:b*c?d\"e<f>g|h"))
        assertEquals("tab_here_new_nul_del", ExportNames.safeBase("tab\there\nnew\u0000nul\u007Fdel"))
        // "../escape" -> ".._escape" -> leading dots trimmed, no separators remain.
        assertEquals("_escape", ExportNames.safeBase("../escape"))
        assertEquals("___", ExportNames.safeBase("///"))
        assertEquals("a_b", ExportNames.safeBase("a/b"))
        assertEquals("a_b", ExportNames.safeBase("a:b"))
    }

    @Test
    fun safeBaseFallbacksExamplesAndTrailingDots() {
        assertEquals("track", ExportNames.safeBase(""))
        assertEquals("track", ExportNames.safeBase("   "))
        assertEquals("track", ExportNames.safeBase("."))
        assertEquals("track", ExportNames.safeBase(".."))
        assertEquals("track", ExportNames.safeBase(" . . "))
        assertEquals("track", ExportNames.safeBase("... "))
        assertEquals("custom", ExportNames.safeBase("...", fallback = "custom"))
        assertEquals("name", ExportNames.safeBase("name..."))
        assertEquals("hidden", ExportNames.safeBase(".hidden"))
        assertEquals("_x", ExportNames.safeBase("..._x")) // leading dots trimmed, inner underscore kept
        val safe = ExportNames.safeBase("a\u0000b/c")
        assertFalse(safe.contains('/'))
        assertFalse(safe.contains('\u0000'))
    }

    @Test
    fun safeBaseGuardsWindowsReservedDeviceNames() {
        assertEquals("_CON", ExportNames.safeBase("CON"))
        assertEquals("_con", ExportNames.safeBase("con"))
        assertEquals("_nul.txt", ExportNames.safeBase("nul.txt"))
        assertEquals("_COM1", ExportNames.safeBase("COM1"))
        assertEquals("_LPT9", ExportNames.safeBase("LPT9"))
        assertEquals("COM10", ExportNames.safeBase("COM10"))
        assertEquals("console", ExportNames.safeBase("console"))
        assertEquals("AUX backup", ExportNames.safeBase("AUX backup"))
        assertEquals("_PRN.gpx", ExportNames.safeBase("PRN.gpx"))
    }

    @Test
    fun safeBaseTruncatesOnUtf8CodePointBoundaries() {
        val ascii = "a".repeat(500)
        val a = ExportNames.safeBase(ascii)
        assertEquals(160, a.length)
        assertEquals(160, cjkBytes(a))

        val cjk = ExportNames.safeBase("测".repeat(100))
        assertEquals(53, cjk.length) // 53 * 3 = 159 <= 160; 54th would be 162
        assertEquals(159, cjkBytes(cjk))

        val emoji = ExportNames.safeBase("😀".repeat(100))
        assertEquals(40, emoji.codePointCount(0, emoji.length)) // 40 * 4 = 160 bytes exactly
        assertEquals(160, cjkBytes(emoji))
        assertEquals(80, emoji.length)
        // No unpaired surrogate left at the truncation boundary.
        var i = 0
        while (i < emoji.length) {
            assertFalse(Character.isHighSurrogate(emoji[i]) && (i + 1 >= emoji.length || !Character.isLowSurrogate(emoji[i + 1])))
            i += Character.charCount(emoji.codePointAt(i))
        }

        // 159 ASCII + an emoji (4 bytes) must drop the emoji, not split it.
        val boundary = ExportNames.safeBase("a".repeat(159) + "😀")
        assertEquals(159, boundary.length)
        assertEquals("a".repeat(159), boundary)

        // Derived names stay within common 255-byte filename limits.
        val title = "😀".repeat(100)
        assertTrue(cjkBytes(ExportNames.gpxName(title)) <= 255)
        val raw = ExportNames.rawName(title, 1_710_000_000_999L, isGpsl0 = true, rawFilename = "raw.gpsl0")
        assertTrue(cjkBytes(raw) <= 255)
        assertEquals("gpsl0", raw.substringAfterLast('.'))
        assertTrue(raw.contains("_1710000000."))
    }

    @Test
    fun gpxNameAndRawNameFollowIosPatterns() {
        assertEquals("2025-05-03_Shanghai.gpx", ExportNames.gpxName("2025-05-03_Shanghai"))
        assertEquals("Trip_ Day 1.gpx", ExportNames.gpxName("Trip: Day 1"))
        assertEquals("track.gpx", ExportNames.gpxName(""))

        assertEquals(
            "Trip_ Day 1_1710000238.gpz",
            ExportNames.rawName(
                title = "Trip: Day 1",
                downloadedAtMillis = 1_710_000_238_999L,
                isGpsl0 = false,
                rawFilename = "raw.gpz",
            ),
        )
        assertEquals(
            "canonical_1700000000.gpsl0",
            ExportNames.rawName("canonical", 1_700_000_000_000L, isGpsl0 = true, rawFilename = "raw.gpsl0"),
        )
        // Sub-second millis are truncated to unix seconds; negative/zero clamp to 0.
        assertEquals("x_1.gpz", ExportNames.rawName("x", 1_999L, false, "raw.gpz"))
        assertEquals("x_0.gpz", ExportNames.rawName("x", 0L, false, "raw.gpz"))
        assertEquals("x_0.gpz", ExportNames.rawName("x", -5_000L, false, "raw.gpz"))
        // Reserved title sanitised before appending suffix.
        assertEquals("_CON_100.gpz", ExportNames.rawName("CON", 100_000L, false, "raw.gpz"))
        assertEquals("_CON.gpx", ExportNames.gpxName("CON"))
    }

    @Test
    fun rawExtensionIsDerivedFromRecordTypeAndSanitised() {
        assertEquals("gpsl0", ExportNames.rawExtension(isGpsl0 = true, rawFilename = "raw.gpz"))
        assertEquals("gpsl0", ExportNames.rawExtension(isGpsl0 = true, rawFilename = "raw.dat"))
        assertEquals("gpsl0", ExportNames.rawExtension(isGpsl0 = true, rawFilename = "raw"))

        assertEquals("gpz", ExportNames.rawExtension(isGpsl0 = false, rawFilename = "raw.gpz"))
        assertEquals("gpz", ExportNames.rawExtension(false, "raw.GPZ"))
        assertEquals("dat", ExportNames.rawExtension(false, "raw.dat"))
        assertEquals("123", ExportNames.rawExtension(false, "raw.123"))
        assertEquals("gpx2", ExportNames.rawExtension(false, "raw.gpx2"))

        // Non-GPSL0 data mislabelled with a gpsl0 style filename must not be shared as .gpsl0.
        assertEquals("gpz", ExportNames.rawExtension(isGpsl0 = false, rawFilename = "raw.gpsl0"))
        // Unsupported / unsafe / too-long extensions fall back to gpz.
        assertEquals("gpz", ExportNames.rawExtension(false, "raw.bad-ext"))
        assertEquals("gpz", ExportNames.rawExtension(false, "raw.a.b"))
        assertEquals("gpz", ExportNames.rawExtension(false, "raw.verylongextension12345"))
        assertEquals("gpz", ExportNames.rawExtension(false, "raw"))
        assertEquals("gpz", ExportNames.rawExtension(false, "raw."))
        assertEquals("gpz", ExportNames.rawExtension(false, "raw.\u0000evil"))
    }

    @Test
    fun recordHelpersUseDisplayTitleAndDownloadedAt() {
        val rec =
            record(
                title = "dir/Trip: Day 1.gpz",
                downloadedAt = 1_710_000_238_999L,
                isGpsl0 = false,
                rawFilename = "raw.gpz",
            )
        assertEquals("dir/Trip: Day 1", rec.displayTitle)
        assertEquals("dir_Trip_ Day 1.gpx", ExportNames.gpxName(rec))
        assertEquals("dir_Trip_ Day 1_1710000238.gpz", ExportNames.rawName(rec))

        val gpsl0 = record("無題.gpsl0", 1_700_000_000_500L, isGpsl0 = true, rawFilename = "raw.gpsl0")
        assertEquals("無題.gpx", ExportNames.gpxName(gpsl0))
        assertEquals("無題_1700000000.gpsl0", ExportNames.rawName(gpsl0))
    }

    private fun record(
        title: String,
        downloadedAt: Long,
        isGpsl0: Boolean,
        rawFilename: String,
    ) = StoredTrackRecord(
        id = UUID.fromString("12345678-1234-5678-9abc-def012345678"),
        sourceName = title,
        rawFilename = rawFilename,
        gpxFilename = "track.gpx",
        downloadedAt = downloadedAt,
        rawByteCount = 10,
        isCompressedSource = isGpsl0,
        stats = TrackStats(1, 0.0, 0L, 0.0, null, null),
        previewCoords = emptyList(),
    )
}

// ---- 2. Staging/collision/pruning -----------------------------------------------------------------

class ExportStagingTest {
    @get:Rule
    val temp = TemporaryFolder()

    private fun record(
        title: String,
        downloadedAt: Long,
        isGpsl0: Boolean = false,
        rawFilename: String = "raw.gpz",
    ) = StoredTrackRecord(
        id = UUID.fromString("12345678-1234-5678-9abc-def012345678"),
        sourceName = "$title.gpz",
        rawFilename = rawFilename,
        gpxFilename = "track.gpx",
        downloadedAt = downloadedAt,
        rawByteCount = 100,
        isCompressedSource = isGpsl0,
        stats = TrackStats(1, 0.0, 0L, 0.0, null, null),
        previewCoords = emptyList(),
    )

    private fun samplePoints() =
        listOf(
            GpsPoint(1_714_723_200L, 312_304_000, 1_214_737_000, 150),
            GpsPoint(1_714_723_202L, 312_304_800, 1_214_737_600, 155),
        )

    private fun writeGpx(
        folder: File,
        name: String,
        title: String,
        points: List<GpsPoint> = samplePoints(),
    ): File = File(folder, name).also { it.writeBytes(TrackCodec.toGpxString(points, title).toByteArray(StandardCharsets.UTF_8)) }

    private fun stagedFiles(cacheDir: File): List<File> =
        ExportStaging.stagingDir(cacheDir).listFiles()?.filter { it.isFile } ?: emptyList()

    @Test
    fun stageGpxCopiesValidGpxWithTitleBasedNameAndLeavesSourceUntouched() {
        val cache = temp.newFolder("cache")
        val srcDir = temp.newFolder("tracks")
        val source = writeGpx(srcDir, "track.gpx", "Trip: Day 1")
        val sourceBytes = source.readBytes()

        val staged = ExportStaging.stageGpx(cache, source, "Trip: Day 1", nowMs = 1_700_000_000_000L)

        assertEquals(File(cache, "shared").canonicalFile, staged.parentFile!!.canonicalFile)
        assertEquals("Trip_ Day 1.gpx", staged.name)
        assertTrue(staged.isFile)
        assertTrue(staged.readBytes().contentEquals(sourceBytes))
        assertTrue(source.isFile)
        assertTrue(source.readBytes().contentEquals(sourceBytes))
        assertEquals(listOf("Trip_ Day 1.gpx"), stagedFiles(cache).map { it.name })
        assertTrue(stagedFiles(cache).none { it.name.endsWith(".tmp") })

        // Staged copy is well-formed GPX 1.1 with the expected track content.
        val text = staged.readText(StandardCharsets.UTF_8)
        assertTrue(text.startsWith("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"no\" ?>"))
        val doc = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(staged)
        val root = doc.documentElement
        assertEquals("gpx", root.tagName)
        assertEquals("1.1", root.getAttribute("version"))
        assertEquals("Traceveil Android", root.getAttribute("creator"))
        assertEquals(2, doc.getElementsByTagName("trkpt").length)
        assertTrue(text.contains("<name>Trip: Day 1</name>"))
        assertTrue(text.contains("<time>2024-05-03T08:00:00Z</time>"))
    }

    @Test
    fun stageRawPreservesExactBytesAndUsesIosStyleRecordName() {
        val cache = temp.newFolder("cacheRaw")
        val srcDir = temp.newFolder("srcRaw")
        val rawBytes = ByteArray(256) { ((it * 37 + 11) and 0xFF).toByte() }
        val source = File(srcDir, "raw.gpz").also { it.writeBytes(rawBytes) }

        val rec = record("Trip: Day 1", downloadedAt = 1_710_000_238_999L)
        val staged = ExportStaging.stageRaw(cache, source, rec, nowMs = 1_700_000_000_000L)

        assertEquals("Trip_ Day 1_1710000238.gpz", staged.name)
        assertTrue(staged.readBytes().contentEquals(rawBytes))
        assertTrue(source.readBytes().contentEquals(rawBytes))
        assertEquals("Trip: Day 1", rec.displayTitle)

        val cacheGpsl0 = temp.newFolder("cacheGpsl0")
        val gpsl0Bytes = byteArrayOf(0x47, 0x50, 0x53, 0x4C, 0x30, 0x00, 0x01, 0xFF.toByte())
        val gpsl0Source = File(srcDir, "raw.gpsl0").also { it.writeBytes(gpsl0Bytes) }
        val gpsl0Rec = record("canonical", downloadedAt = 1_700_000_000_999L, isGpsl0 = true, rawFilename = "raw.gpsl0")
        val stagedGpsl0 = ExportStaging.stageRaw(cacheGpsl0, gpsl0Source, gpsl0Rec, nowMs = 1_700_000_000_000L)
        assertEquals("canonical_1700000000.gpsl0", stagedGpsl0.name)
        assertTrue(stagedGpsl0.readBytes().contentEquals(gpsl0Bytes))

        // Mislabelled non-GPSL0 store file is exported as .gpz, never .gpsl0.
        val mislabelled = record("odd", downloadedAt = 100_000L, isGpsl0 = false, rawFilename = "raw.gpsl0")
        val oddSource = File(srcDir, "raw.gpsl0").also { it.writeBytes(rawBytes) }
        val oddStaged = ExportStaging.stageRaw(cache, oddSource, mislabelled, nowMs = 1_700_000_000_000L)
        assertEquals("odd_100.gpz", oddStaged.name)
        assertTrue(oddStaged.readBytes().contentEquals(rawBytes))

        // Source filename extension is not trusted over the record's type.
        val custom = record("custom", downloadedAt = 200_000L, isGpsl0 = false, rawFilename = "raw.dat")
        val datSource = File(srcDir, "raw.dat").also { it.writeBytes(rawBytes) }
        assertEquals("custom_200.dat", ExportStaging.stageRaw(cache, datSource, custom).name)
    }

    @Test
    fun sameNameIdenticalContentReusesFileAndDifferentContentGetsSuffix() {
        val cache = temp.newFolder("collide")
        val srcDir = temp.newFolder("src")
        val gpxA = writeGpx(srcDir, "a.gpx", "Dup")
        val gpxB =
            writeGpx(
                srcDir,
                "b.gpx",
                "Dup",
                listOf(GpsPoint(1_714_723_300L, 312_304_000, 1_214_737_000, 150)),
            )

        val t = 1_700_000_000_000L
        val first = ExportStaging.stageGpx(cache, gpxA, "Dup", nowMs = t)
        assertEquals("Dup.gpx", first.name)
        val bytesA = gpxA.readBytes()

        // Same content + same desired name: reuse the existing file (no _2 duplicate).
        val again = ExportStaging.stageGpx(cache, gpxA, "Dup", nowMs = t + 5_000)
        assertEquals("Dup.gpx", again.name)
        assertEquals(1, stagedFiles(cache).size)
        assertTrue(again.readBytes().contentEquals(bytesA))

        // Different content: keep the first copy and pick _2, then _3, reusing _2 for same content.
        val second = ExportStaging.stageGpx(cache, gpxB, "Dup", nowMs = t + 6_000)
        assertEquals("Dup_2.gpx", second.name)
        val bytesB = gpxB.readBytes()
        assertTrue(second.readBytes().contentEquals(bytesB))
        val firstBytes = first.readBytes()
        assertTrue("original staged export must not be overwritten", firstBytes.contentEquals(bytesA))
        assertFalse(firstBytes.contentEquals(bytesB))

        val third = writeGpx(srcDir, "c.gpx", "Dup", samplePoints().take(1))
        val thirdStaged = ExportStaging.stageGpx(cache, third, "Dup", nowMs = t + 7_000)
        assertEquals("Dup_3.gpx", thirdStaged.name)

        val secondAgain = ExportStaging.stageGpx(cache, gpxB, "Dup", nowMs = t + 8_000)
        assertEquals("Dup_2.gpx", secondAgain.name)
        assertEquals(listOf("Dup.gpx", "Dup_2.gpx", "Dup_3.gpx"), stagedFiles(cache).map { it.name }.sorted())

        // Raw exports with same title + same second but different bytes also avoid clobbering.
        val cacheRaw = temp.newFolder("collideRaw")
        val rawA = File(srcDir, "raw1.gpz").also { it.writeBytes(byteArrayOf(1, 2, 3, 4)) }
        val rawB = File(srcDir, "raw2.gpz").also { it.writeBytes(byteArrayOf(5, 6, 7)) }
        val rec = record("Song", downloadedAt = 100_000L)
        val rawFirst = ExportStaging.stageRaw(cacheRaw, rawA, rec, nowMs = t)
        val rawSecond = ExportStaging.stageRaw(cacheRaw, rawB, rec, nowMs = t + 1)
        assertEquals("Song_100.gpz", rawFirst.name)
        assertEquals("Song_100_2.gpz", rawSecond.name)
        assertTrue(rawFirst.readBytes().contentEquals(byteArrayOf(1, 2, 3, 4)))
        assertTrue(rawSecond.readBytes().contentEquals(byteArrayOf(5, 6, 7)))

        // Sanitisation collisions ("a/b" and "a:b" both become "a_b") get _2.
        val cacheSanitized = temp.newFolder("collideSanitized")
        val otherA = File(srcDir, "other1.gpz").also { it.writeBytes(byteArrayOf(9, 9)) }
        val otherB = File(srcDir, "other2.gpz").also { it.writeBytes(byteArrayOf(8, 8)) }
        val s1 = ExportStaging.stageRaw(cacheSanitized, otherA, record("a/b", 100_000L), nowMs = t)
        val s2 = ExportStaging.stageRaw(cacheSanitized, otherB, record("a:b", 100_000L), nowMs = t)
        assertEquals("a_b_100.gpz", s1.name)
        assertEquals("a_b_100_2.gpz", s2.name)
    }

    @Test
    fun existingDirectoryOrNonRegularEntryIsNeverReplaced() {
        val cache = temp.newFolder("dirCollision")
        val shared = File(cache, "shared").also { it.mkdirs() }
        val blocker = File(shared, "Dir.gpx").also { it.mkdirs() }
        assertTrue(blocker.isDirectory)
        val src = writeGpx(temp.newFolder("src"), "x.gpx", "Dir")

        val staged = ExportStaging.stageGpx(cache, src, "Dir", nowMs = 1_700_000_000_000L)
        assertEquals("Dir_2.gpx", staged.name)
        assertTrue(blocker.isDirectory)
        assertTrue(staged.isFile)
    }

    @Test
    fun pruneBoundsByCountAndDeletesOldestExports() {
        val cache = temp.newFolder("pruneCount")
        val src = writeGpx(temp.newFolder("srcPrune"), "x.gpx", "t")
        val base = 1_700_000_000_000L
        for (i in 0 until 30) {
            val staged = ExportStaging.stageGpx(cache, src, "t%02d".format(i), nowMs = base + i * 1_000L)
            assertEquals("t%02d.gpx".format(i), staged.name)
            val files = stagedFiles(cache)
            assertTrue(
                "count must stay bounded at ${ExportStaging.MAX_STAGED_FILES}, got ${files.size}",
                files.size <= ExportStaging.MAX_STAGED_FILES,
            )
        }
        val names = stagedFiles(cache).map { it.name }.sorted()
        assertEquals(ExportStaging.MAX_STAGED_FILES, names.size)
        assertEquals((6 until 30).map { "t%02d.gpx".format(it) }, names)
        assertFalse(File(cache, "shared/t00.gpx").exists())

        // Custom smaller bound: only the newest maxFiles remain (including the just-staged target).
        val cacheSmall = temp.newFolder("pruneSmall")
        for (i in 0 until 8) {
            ExportStaging.stageCopy(
                ExportStaging.stagingDir(cacheSmall),
                src,
                ExportNames.gpxName("s$i"),
                nowMs = base + i * 1_000L,
                maxFiles = 5,
            )
        }
        assertEquals(listOf("s3.gpx", "s4.gpx", "s5.gpx", "s6.gpx", "s7.gpx"), stagedFiles(cacheSmall).map { it.name }.sorted())
    }

    @Test
    fun pruneDeletesByAgeKeepsExactBoundaryAndCleansStaleTempsButNotDirs() {
        val cache = temp.newFolder("pruneAge")
        val shared = ExportStaging.stagingDir(cache).also { it.mkdirs() }
        val src = writeGpx(temp.newFolder("srcAge"), "x.gpx", "t")
        val boundNow = 1_700_000_000_000L
        val maxAge = ExportStaging.MAX_STAGED_AGE_MS

        ExportStaging.stageGpx(cache, src, "old", nowMs = boundNow - maxAge - 1_000L)
        ExportStaging.stageGpx(cache, src, "border", nowMs = boundNow - maxAge)
        val leftoverTmp = File(shared, ".abandoned.gpx.123.tmp").also { it.writeText("partial") }
        assertTrue(leftoverTmp.setLastModified(boundNow - maxAge - 1L))
        val keepDir = File(shared, "keepdir").also { it.mkdirs() }
        File(shared, "keepdir/file.txt").writeText("x")

        val newest = ExportStaging.stageGpx(cache, src, "new", nowMs = boundNow)
        val remaining = stagedFiles(cache).map { it.name }.sorted()
        assertEquals(listOf("border.gpx", "new.gpx"), remaining)
        assertFalse(File(shared, "old.gpx").exists())
        assertFalse(leftoverTmp.exists())
        assertTrue(newest.isFile)
        // prune never touches directories.
        assertTrue(keepDir.isDirectory)
        assertTrue(File(keepDir, "file.txt").isFile)
    }

    @Test
    fun pruneExcludeIsProtectedAndReturnsDeletedCount() {
        val dir = temp.newFolder("pruneDirect")
        val old = File(dir, "keep.gpx").also { it.writeText("old") }
        old.setLastModified(1_000_000L)
        val other1 = File(dir, "a.gpx").also { it.writeText("a") }.also { it.setLastModified(3_000_000L) }
        val other2 = File(dir, "b.gpx").also { it.writeText("b") }.also { it.setLastModified(2_000_000L) }

        // With maxFiles = 1 and one excluded file, the budget for non-excluded files is 0.
        val deleted = ExportStaging.prune(dir, nowMs = 4_000_000L, exclude = old, maxFiles = 1, maxAgeMs = 10_000_000L)
        assertEquals(2, deleted)
        assertTrue(old.isFile)
        assertFalse(other1.exists())
        assertFalse(other2.exists())
        // Idempotent on an already-pruned directory.
        assertEquals(0, ExportStaging.prune(dir, nowMs = 4_000_000L, exclude = old, maxFiles = 1, maxAgeMs = 10_000_000L))
    }

    @Test
    fun stageRejectsInvalidInputsAndDirectoryBlockedPath() {
        val cache = temp.newFolder("errors")
        val shared = ExportStaging.stagingDir(cache).also { it.mkdirs() }
        val src = writeGpx(temp.newFolder("srcErr"), "x.gpx", "t")

        // Invalid desired names are rejected before any file is created.
        for (bad in listOf("", ".", "..", "../evil.gpx", "a/b.gpx", "a\\b.gpx", "bad\u0000.gpx")) {
            assertThrows(IllegalArgumentException::class.java) {
                ExportStaging.stageCopy(shared, src, bad, nowMs = 1_700_000_000_000L)
            }
        }
        assertTrue(stagedFiles(cache).isEmpty())

        // Missing source -> IOException, nothing staged.
        val missing = File(temp.root, "missing.gpx")
        val ex =
            assertThrows(IOException::class.java) {
                ExportStaging.stageCopy(shared, missing, "ok.gpx", nowMs = 1_700_000_000_000L)
            }
        assertTrue(ex.message!!.contains("文件不存在"))
        assertTrue(stagedFiles(cache).isEmpty())

        // shared path occupied by a regular file -> IOException, blocker untouched.
        val cache2 = temp.newFolder("blocked")
        val blocker = File(cache2, "shared").also { it.writeText("not a directory") }
        assertThrows(IOException::class.java) {
            ExportStaging.stageCopy(blocker, src, "ok.gpx", nowMs = 1_700_000_000_000L)
        }
        assertTrue(blocker.isFile)
        assertEquals("not a directory", blocker.readText())

        // Bounds must be valid.
        assertThrows(IllegalArgumentException::class.java) {
            ExportStaging.stageCopy(shared, src, "ok.gpx", maxFiles = 0)
        }
        assertThrows(IllegalArgumentException::class.java) {
            ExportStaging.stageCopy(shared, src, "ok.gpx", maxAgeMs = -1L)
        }
        assertNull(shared.listFiles()?.firstOrNull { it.name.startsWith(".") && it.name.endsWith(".tmp") })
    }

    @Test
    fun repeatedStagingLeavesNoTempFilesAndKeepsSourceBytesStable() {
        val cache = temp.newFolder("repeat")
        val srcDir = temp.newFolder("srcRepeat")
        val source = File(srcDir, "raw.gpz").also { it.writeBytes(ByteArray(4096) { (it and 0xFF).toByte() }) }
        val rec = record("repeat", downloadedAt = 1_700_000_000_000L)
        var last: File? = null
        for (i in 0 until 40) {
            last = ExportStaging.stageRaw(cache, source, rec, nowMs = 1_700_000_000_000L + i * 10L)
        }
        assertNotNull(last)
        val staged = requireNotNull(last)
        assertTrue(staged.isFile)
        assertTrue(staged.readBytes().contentEquals(source.readBytes()))
        val all = ExportStaging.stagingDir(cache).listFiles()!!
        assertTrue(all.none { it.name.endsWith(".tmp") })
        assertEquals(1, all.count { it.isFile }) // identical content reuses the same name
    }
}

// ---- 3. Backup / FileProvider policy XML -----------------------------------------------------------

class ExportBackupPolicyTest {
    private fun projectFile(relative: String): File {
        var dir = File(System.getProperty("user.dir") ?: ".").absoluteFile
        val candidates = listOf(relative, "android/app/$relative", "app/$relative")
        repeat(8) {
            for (candidate in candidates) {
                val f = File(dir, candidate)
                if (f.isFile) return f
            }
            dir = dir.parentFile ?: return@repeat
        }
        throw AssertionError("Cannot locate project file '$relative' from user.dir=${System.getProperty("user.dir")}")
    }

    private fun parseXml(relative: String): Element {
        val factory = DocumentBuilderFactory.newInstance()
        factory.isNamespaceAware = false
        return factory.newDocumentBuilder().parse(projectFile(relative)).documentElement
    }

    private fun children(
        root: Element,
        tag: String,
    ): List<Element> {
        val nodes = root.getElementsByTagName(tag)
        return (0 until nodes.length).map { nodes.item(it) as Element }
    }

    private fun pairs(children: List<Element>): Set<Pair<String, String>> =
        children.map { it.getAttribute("domain") to it.getAttribute("path") }.toSet()

    private val expectedExclusions =
        setOf(
            "sharedpref" to "traceveil_cloud.xml",
            "file" to "CloudCache",
            "file" to "epo",
        )

    @Test
    fun manifestKeepsBackupEnabledAndWiresBothRuleFiles() {
        val app = parseXml("src/main/AndroidManifest.xml")
        val appEl = app.getElementsByTagName("application").item(0) as Element
        assertEquals("true", appEl.getAttribute("android:allowBackup"))
        assertEquals("@xml/backup_rules", appEl.getAttribute("android:fullBackupContent"))
        assertEquals("@xml/data_extraction_rules", appEl.getAttribute("android:dataExtractionRules"))
        // An explicit allowBackup=false or missing rule reference would silently fall back to
        // backing up everything (API <= 30) — guard both.
        assertFalse(appEl.getAttribute("android:allowBackup").equals("false", ignoreCase = true))
    }

    @Test
    fun legacyFullBackupRulesExcludeCredentialsAndRegenerableCachesOnly() {
        val root = parseXml("src/main/res/xml/backup_rules.xml")
        assertEquals("full-backup-content", root.tagName)
        val excludes = pairs(children(root, "exclude"))
        assertEquals(expectedExclusions, excludes)
        // No allowlist: user-owned local tracks and settings stay backed up by default.
        assertTrue(children(root, "include").isEmpty())
        // Specifically ensure user data is not excluded.
        assertTrue(
            excludes.none { (domain, path) ->
                (domain == "file" && (path.startsWith("tracks") || path == ".")) ||
                    (domain == "sharedpref" && (path.startsWith("traceveil_settings") || path.startsWith("traceveil_ble")))
            },
        )
    }

    @Test
    fun api31PlusRulesExcludeCredentialsAndCachesFromBackupAndDeviceTransfer() {
        val root = parseXml("src/main/res/xml/data_extraction_rules.xml")
        assertEquals("data-extraction-rules", root.tagName)
        for (sectionName in listOf("cloud-backup", "device-transfer")) {
            val section = root.getElementsByTagName(sectionName).item(0) as? Element
            assertNotNull("missing <$sectionName> section", section)
            assertEquals("$sectionName excludes", expectedExclusions, pairs(children(section!!, "exclude")))
            assertTrue("$sectionName must not allowlist away local tracks", children(section, "include").isEmpty())
        }
    }

    @Test
    fun fileProviderExposesSharedExportDirectoryAndLocalTracks() {
        val root = parseXml("src/main/res/xml/file_paths.xml")
        assertEquals("paths", root.tagName)
        val cachePaths =
            children(root, "cache-path").associate {
                it.getAttribute("name") to it.getAttribute("path")
            }
        assertEquals("shared/", cachePaths["shared_cache"])
        val filesPaths =
            children(root, "files-path").associate {
                it.getAttribute("name") to it.getAttribute("path")
            }
        assertEquals("tracks/", filesPaths["tracks"])
        // Staged export dir must match the exported provider path.
        assertEquals(ExportStaging.SHARED_DIR_NAME, cachePaths["shared_cache"]!!.trimEnd('/'))
    }

    @Test
    fun ruleNamesMatchTheActualStorageNamesInSource() {
        // Guards against a rename of prefs/cache dirs silently making the XML excludes no-ops.
        val cloudSync = projectFile("src/main/java/moe/mgt/traceveil/core/cloud/CloudSyncStore.kt").readText()
        assertTrue(cloudSync.contains("CACHE_DIR_NAME = \"CloudCache\""))
        val auth = projectFile("src/main/java/moe/mgt/traceveil/core/cloud/CloudAuthManager.kt").readText()
        assertTrue(auth.contains("CLOUD_PREFS = \"traceveil_cloud\""))
        assertTrue(auth.contains("getSharedPreferences(CLOUD_PREFS"))
        val epo = projectFile("src/main/java/moe/mgt/traceveil/core/epo/EpoCacheManager.kt").readText()
        assertTrue(epo.contains("File(context.applicationContext.filesDir, \"epo\")"))
        val store = projectFile("src/main/java/moe/mgt/traceveil/core/track/LocalTrackStore.kt").readText()
        assertTrue(store.contains("TRACKS_DIR_NAME = \"tracks\""))
        // Kept prefs (not excluded): settings + BLE device prefs.
        val settings = projectFile("src/main/java/moe/mgt/traceveil/ui/AppSettings.kt").readText()
        assertTrue(settings.contains("getSharedPreferences(\"traceveil_settings\""))
    }
}
