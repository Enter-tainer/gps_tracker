package moe.mgt.traceveil.ui.files

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob

/**
 * Scope for Files actions that must survive the screen leaving composition — a BLE download,
 * device file deletion, cloud ingestion, GPX export or cache deletion started from the 「同步」
 * tab should keep running if the user peeks at another tab. Mirrors the unstructured
 * `Task { … }` calls in iOS `FilesView` (unlike SwiftUI's view-bound `.task`).
 *
 * Only lightweight banner/row state of the calling composition is updated from here; the real
 * state lives in the app-level [moe.mgt.traceveil.AppContainer] stores and BLE manager. Directory
 * listings stay on the composition scope because they are cheap and re-run when the tab returns.
 */
internal object FilesOperations {
    val scope: CoroutineScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
}
