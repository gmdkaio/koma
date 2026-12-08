package dev.koma.app.widget

import android.app.Activity
import android.content.Context
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import dev.koma.app.data.AuthManager
import dev.koma.app.data.DriveRepository
import dev.koma.app.data.FileBucket
import dev.koma.app.data.MediaExport
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/**
 * Translucent zero-UI trampoline reserved for actions that strictly require a foreground window:
 * 1) Reading the Android 10+ clipboard (Paste button on Throwaway widget).
 * 2) Launching the Android Share chooser without hitting Android 10+ Background Activity Launch limits.
 */
class WidgetActionActivity : Activity() {
    private var handled = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (intent?.action != ACTION_PASTE_CLIPBOARD) {
            dispatchShareAction()
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus && !handled && intent?.action == ACTION_PASTE_CLIPBOARD) {
            handled = true
            val text = MediaExport.readTextFromClipboard(this)
            val app = applicationContext
            finish()
            if (text.isNullOrBlank()) {
                showToast(app, "Clipboard has no text")
                return
            }
            appScope.launch {
                val auth = AuthManager(app)
                if (!auth.isSignedIn) {
                    showToast(app, "Sign in to koma first")
                    return@launch
                }
                val repo = DriveRepository(app, WidgetStore.widgetHttpClient(), auth)
                runCatching {
                    val cached = repo.loadCachedCatalog() ?: repo.syncCatalog()
                    val folderId = cached.throwawayFolderId
                        ?: repo.ensureSpecialFolder(cached.rootFolderId, FileBucket.THROWAWAY)
                    val added = repo.uploadTransferText(folderId, text.trim())
                    val latest = repo.loadCachedCatalog() ?: cached
                    val merged = (listOf(added) + latest.transferFiles)
                        .distinctBy { it.id }
                        .sortedByDescending { it.createdAtMillis }
                    repo.saveCachedCatalog(
                        latest.copy(
                            throwawayFolderId = folderId,
                            transferFiles = merged,
                        )
                    )
                }.onSuccess {
                    KomaWidgets.refreshThrowaway(app)
                    showToast(app, "Sent clipboard to Throwaway")
                }.onFailure { err ->
                    showToast(app, err.message ?: "Could not send clipboard")
                }
            }
        }
    }

    private fun dispatchShareAction() {
        if (handled) return
        handled = true
        val act = intent?.action
        val fileId = intent?.getStringExtra(EXTRA_FILE_ID)
        val app = applicationContext
        if (fileId.isNullOrBlank()) {
            finish()
            return
        }

        // Keep this foreground trampoline alive until startActivity(chooser) runs so Android 10+ BAL allows it.
        appScope.launch {
            val auth = AuthManager(app)
            if (!auth.isSignedIn) {
                showToast(app, "Sign in to koma first")
                finishOnMain()
                return@launch
            }
            val repo = DriveRepository(app, WidgetStore.widgetHttpClient(), auth)
            val cached = repo.loadCachedCatalog()
            val file = cached?.transferFiles?.firstOrNull { it.id == fileId }
            if (cached == null || file == null) {
                showToast(app, "Item no longer in Throwaway")
                KomaWidgets.refreshThrowaway(app)
                finishOnMain()
                return@launch
            }

            when (act) {
                ACTION_SHARE_TEXT -> {
                    runCatching { repo.downloadTransferText(file) }
                        .onSuccess { txt ->
                            mainHandler.post {
                                MediaExport.shareText(this@WidgetActionActivity, txt)
                                finish()
                            }
                        }
                        .onFailure { err ->
                            showToast(app, err.message ?: "Share failed")
                            finishOnMain()
                        }
                }
                ACTION_SHARE_FILE -> {
                    runCatching {
                        val local = repo.downloadTransferFile(file)
                        mainHandler.post {
                            MediaExport.shareTransferFile(this@WidgetActionActivity, file, local)
                            finish()
                        }
                        if (file.bucket == FileBucket.THROWAWAY) {
                            repo.deleteTransferFile(file.id)
                            val latest = repo.loadCachedCatalog() ?: cached
                            repo.saveCachedCatalog(
                                latest.copy(transferFiles = latest.transferFiles.filterNot { it.id == file.id })
                            )
                            KomaWidgets.refreshThrowaway(app)
                        }
                    }.onFailure { err ->
                        showToast(app, err.message ?: "Share failed")
                        finishOnMain()
                    }
                }
                else -> finishOnMain()
            }
        }
    }

    private fun finishOnMain() {
        mainHandler.post {
            if (!isFinishing) finish()
        }
    }

    companion object {
        const val ACTION_PASTE_CLIPBOARD = "dev.koma.app.widget.ACTION_PASTE_CLIPBOARD"
        const val ACTION_SHARE_TEXT = "dev.koma.app.widget.ACTION_SHARE_TEXT"
        const val ACTION_SHARE_FILE = "dev.koma.app.widget.ACTION_SHARE_FILE"
        const val EXTRA_FILE_ID = "koma.extra.action_file_id"
        const val EXTRA_SHARE_FILE = "koma.extra.action_share_file"

        private val appScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        private val mainHandler = Handler(Looper.getMainLooper())

        private fun showToast(context: Context, message: String) {
            mainHandler.post {
                Toast.makeText(context, message, Toast.LENGTH_SHORT).show()
            }
        }
    }
}
