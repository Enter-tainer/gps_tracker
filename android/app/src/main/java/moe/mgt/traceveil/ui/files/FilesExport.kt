package moe.mgt.traceveil.ui.files

import android.app.Activity
import android.content.ClipData
import android.content.Context
import android.content.Intent
import androidx.core.content.FileProvider
import java.io.File

/**
 * Shares a local track file through the system chooser using a [FileProvider] URI.
 *
 * The provider authority is `${context.packageName}.fileprovider`
 * (`moe.mgt.traceveil.fileprovider`) and must expose `filesDir/tracks/` in `res/xml/file_paths.xml`.
 * All failures are thrown to the caller so the screen can surface an inline error banner.
 */
internal object TrackShare {
    const val MIME_GPX = "application/gpx+xml"
    const val MIME_RAW = "application/octet-stream"

    fun shareGpx(context: Context, file: File, title: String) {
        share(
            context = context,
            file = file,
            mimeType = MIME_GPX,
            chooserTitle = "导出 / 分享 GPX",
            subject = "$title · GPX",
        )
    }

    fun shareRaw(context: Context, file: File, title: String) {
        share(
            context = context,
            file = file,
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
        val send = Intent(Intent.ACTION_SEND).apply {
            type = mimeType
            putExtra(Intent.EXTRA_STREAM, uri)
            putExtra(Intent.EXTRA_SUBJECT, subject)
            clipData = ClipData.newUri(context.contentResolver, file.name, uri)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        val chooser = Intent.createChooser(send, chooserTitle).apply {
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        if (context !is Activity) {
            chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        context.startActivity(chooser)
    }
}
