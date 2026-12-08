package dev.koma.app.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.widget.RemoteViews
import android.widget.Toast
import dev.koma.app.R
import dev.koma.app.data.AuthManager
import dev.koma.app.data.DriveRepository
import dev.koma.app.data.FileBucket
import dev.koma.app.data.MediaExport
import dev.koma.app.data.formatBytes
import dev.koma.app.data.formatRelativeAge
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

class ThrowawayWidgetProvider : AppWidgetProvider() {
    override fun onUpdate(context: Context, appWidgetManager: AppWidgetManager, appWidgetIds: IntArray) {
        val pending = goAsync()
        scope.launch {
            try {
                updateWidgets(context.applicationContext, appWidgetManager, appWidgetIds, forceSync = false)
            } finally {
                pending.finish()
            }
        }
    }

    override fun onAppWidgetOptionsChanged(
        context: Context,
        appWidgetManager: AppWidgetManager,
        appWidgetId: Int,
        newOptions: Bundle,
    ) {
        val pending = goAsync()
        scope.launch {
            try {
                updateWidgets(context.applicationContext, appWidgetManager, intArrayOf(appWidgetId), forceSync = false)
            } finally {
                pending.finish()
            }
        }
    }

    override fun onReceive(context: Context, intent: Intent) {
        super.onReceive(context, intent)
        val app = context.applicationContext
        when (intent.action) {
            ACTION_REFRESH -> {
                val pending = goAsync()
                scope.launch {
                    try {
                        val mgr = AppWidgetManager.getInstance(app)
                        val ids = mgr.getAppWidgetIds(ComponentName(app, ThrowawayWidgetProvider::class.java))
                        updateWidgets(app, mgr, ids, forceSync = true)
                    } finally {
                        pending.finish()
                    }
                }
            }
            ACTION_COPY -> {
                val fileId = intent.getStringExtra(EXTRA_FILE_ID) ?: return
                val pending = goAsync()
                scope.launch {
                    try {
                        val auth = AuthManager(app)
                        if (!auth.isSignedIn) {
                            showToast(app, "Sign in to koma first")
                            return@launch
                        }
                        val repo = DriveRepository(app, WidgetStore.widgetHttpClient(), auth)
                        val file = repo.loadCachedCatalog()?.transferFiles?.firstOrNull { it.id == fileId }
                        if (file == null) {
                            showToast(app, "Item no longer in Throwaway")
                            KomaWidgets.refreshThrowaway(app)
                            return@launch
                        }
                        runCatching { repo.downloadTransferText(file) }
                            .onSuccess { txt ->
                                mainHandler.post {
                                    MediaExport.copyTextToClipboard(app, txt)
                                    Toast.makeText(app, "Copied to clipboard", Toast.LENGTH_SHORT).show()
                                }
                            }
                            .onFailure { err ->
                                showToast(app, err.message ?: "Copy failed")
                            }
                    } finally {
                        pending.finish()
                    }
                }
            }
            ACTION_SAVE -> {
                val fileId = intent.getStringExtra(EXTRA_FILE_ID) ?: return
                val pending = goAsync()
                scope.launch {
                    try {
                        val auth = AuthManager(app)
                        if (!auth.isSignedIn) {
                            showToast(app, "Sign in to koma first")
                            return@launch
                        }
                        val repo = DriveRepository(app, WidgetStore.widgetHttpClient(), auth)
                        val cached = repo.loadCachedCatalog() ?: return@launch
                        val file = cached.transferFiles.firstOrNull { it.id == fileId }
                        if (file == null) {
                            showToast(app, "Item no longer in Throwaway")
                            KomaWidgets.refreshThrowaway(app)
                            return@launch
                        }
                        runCatching {
                            val local = repo.downloadTransferFile(file)
                            val ok = MediaExport.saveFileToDownloads(app, file, local)
                            if (!ok) error("Could not save to Downloads/koma")
                            if (file.bucket == FileBucket.THROWAWAY) {
                                repo.deleteTransferFile(file.id)
                                val latest = repo.loadCachedCatalog() ?: cached
                                repo.saveCachedCatalog(
                                    latest.copy(transferFiles = latest.transferFiles.filterNot { it.id == file.id })
                                )
                            }
                        }.onSuccess {
                            val mgr = AppWidgetManager.getInstance(app)
                            val ids = mgr.getAppWidgetIds(ComponentName(app, ThrowawayWidgetProvider::class.java))
                            updateWidgets(app, mgr, ids, forceSync = false)
                            showToast(app, "Saved ${file.filename} & cleared")
                        }.onFailure { err ->
                            showToast(app, err.message ?: "Download failed")
                        }
                    } finally {
                        pending.finish()
                    }
                }
            }
            ACTION_DELETE -> {
                val fileId = intent.getStringExtra(EXTRA_FILE_ID) ?: return
                val pending = goAsync()
                scope.launch {
                    try {
                        val auth = AuthManager(app)
                        val repo = DriveRepository(app, WidgetStore.widgetHttpClient(), auth)
                        runCatching { repo.deleteTransferFile(fileId) }
                        val latest = repo.loadCachedCatalog()
                        if (latest != null) {
                            repo.saveCachedCatalog(
                                latest.copy(transferFiles = latest.transferFiles.filterNot { it.id == fileId })
                            )
                        }
                        val mgr = AppWidgetManager.getInstance(app)
                        val ids = mgr.getAppWidgetIds(ComponentName(app, ThrowawayWidgetProvider::class.java))
                        updateWidgets(app, mgr, ids, forceSync = false)
                    } finally {
                        pending.finish()
                    }
                }
            }
        }
    }

    companion object {
        const val ACTION_REFRESH = "dev.koma.app.widget.THROWAWAY_REFRESH"
        const val ACTION_COPY = "dev.koma.app.widget.THROWAWAY_COPY"
        const val ACTION_SAVE = "dev.koma.app.widget.THROWAWAY_SAVE"
        const val ACTION_DELETE = "dev.koma.app.widget.THROWAWAY_DELETE"
        const val EXTRA_FILE_ID = "koma.extra.throwaway_file_id"

        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
        private val mainHandler = Handler(Looper.getMainLooper())

        private val rowIds = intArrayOf(R.id.row_0, R.id.row_1, R.id.row_2)
        private val badgeIds = intArrayOf(R.id.row_badge_0, R.id.row_badge_1, R.id.row_badge_2)
        private val titleIds = intArrayOf(R.id.row_title_0, R.id.row_title_1, R.id.row_title_2)
        private val subIds = intArrayOf(R.id.row_sub_0, R.id.row_sub_1, R.id.row_sub_2)
        private val primaryBtnIds = intArrayOf(R.id.row_primary_btn_0, R.id.row_primary_btn_1, R.id.row_primary_btn_2)
        private val shareBtnIds = intArrayOf(R.id.row_share_btn_0, R.id.row_share_btn_1, R.id.row_share_btn_2)
        private val deleteBtnIds = intArrayOf(R.id.row_delete_btn_0, R.id.row_delete_btn_1, R.id.row_delete_btn_2)

        private fun showToast(context: Context, message: String) {
            mainHandler.post {
                Toast.makeText(context, message, Toast.LENGTH_SHORT).show()
            }
        }

        private fun broadcastIntent(
            context: Context,
            requestCode: Int,
            action: String,
            fileId: String? = null,
        ): PendingIntent {
            val intent = Intent(context, ThrowawayWidgetProvider::class.java).apply {
                this.action = action
                data = Uri.parse("koma://broadcast/throwaway/$action/$requestCode")
                if (fileId != null) putExtra(EXTRA_FILE_ID, fileId)
            }
            return PendingIntent.getBroadcast(
                context,
                requestCode,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
        }

        fun renderAll(context: Context, manager: AppWidgetManager, ids: IntArray) {
            scope.launch {
                updateWidgets(context.applicationContext, manager, ids, forceSync = false)
            }
        }

        private suspend fun updateWidgets(
            context: Context,
            manager: AppWidgetManager,
            ids: IntArray,
            forceSync: Boolean,
        ) {
            if (ids.isEmpty()) return
            val auth = AuthManager(context)
            val http = WidgetStore.widgetHttpClient()
            val repo = DriveRepository(context, http, auth)

            var catalog = repo.loadCachedCatalog()
            if (forceSync && auth.isSignedIn) {
                val rootId = catalog?.rootFolderId
                if (rootId != null) {
                    runCatching { repo.syncTransfersOnly(rootId) }.onSuccess { (throwId, filesId, transfers) ->
                        val latest = repo.loadCachedCatalog() ?: catalog!!
                        val next = latest.copy(
                            throwawayFolderId = throwId,
                            filesFolderId = filesId,
                            transferFiles = transfers,
                        )
                        repo.saveCachedCatalog(next)
                        catalog = next
                    }
                } else {
                    catalog = runCatching { repo.syncCatalog() }.getOrNull() ?: catalog
                }
            }

            val nowMillis = System.currentTimeMillis()
            val style = WidgetStore.styleFor(auth.loadTheme())
            val items = catalog?.transferFiles.orEmpty()
                .filter { it.bucket == FileBucket.THROWAWAY && !it.isExpiredText(nowMillis) }
                .sortedByDescending { it.createdAtMillis }

            for (widgetId in ids) {
                val options = manager.getAppWidgetOptions(widgetId)
                val isTall = WidgetStore.widgetHeightDp(context, options) >= 200
                val layoutId = if (isTall) R.layout.widget_throwaway_full else R.layout.widget_throwaway_compact
                val maxRows = if (isTall) 3 else 1

                val views = RemoteViews(context.packageName, layoutId)
                views.setInt(R.id.widget_root, "setBackgroundResource", style.bgDrawable)
                views.setInt(R.id.widget_send_icon, "setColorFilter", style.fg)
                views.setTextColor(R.id.widget_title, style.fg)
                views.setTextColor(R.id.widget_count, style.muted)
                views.setTextViewText(R.id.widget_count, if (items.isNotEmpty()) "${items.size}" else "")

                views.setInt(R.id.widget_paste_pill, "setBackgroundResource", style.accentPillDrawable)
                views.setInt(R.id.widget_paste_icon, "setColorFilter", style.accentFg)
                views.setTextColor(R.id.widget_paste_label, style.accentFg)

                views.setInt(R.id.widget_btn_add, "setBackgroundResource", style.iconBtnDrawable)
                views.setInt(R.id.widget_btn_add, "setColorFilter", style.fg)
                views.setInt(R.id.widget_btn_refresh, "setBackgroundResource", style.iconBtnDrawable)
                views.setInt(R.id.widget_btn_refresh, "setColorFilter", style.fg)
                views.setTextColor(R.id.widget_empty, style.muted)
                if (isTall) {
                    views.setTextColor(R.id.widget_footer, style.muted)
                }

                views.setOnClickPendingIntent(
                    R.id.widget_header,
                    WidgetStore.openAppPendingIntent(context, "throwaway", widgetId * 53 + 1, "throwaway"),
                )
                views.setOnClickPendingIntent(
                    R.id.widget_paste_pill,
                    WidgetStore.actionActivityPendingIntent(
                        context = context,
                        requestCode = widgetId * 53 + 2,
                        action = WidgetActionActivity.ACTION_PASTE_CLIPBOARD,
                    ),
                )
                views.setOnClickPendingIntent(
                    R.id.widget_btn_add,
                    WidgetStore.openAppPendingIntent(
                        context = context,
                        providerKey = "throwaway",
                        requestCode = widgetId * 53 + 3,
                        tab = "throwaway",
                        pickUpload = true,
                    ),
                )
                views.setOnClickPendingIntent(
                    R.id.widget_btn_refresh,
                    broadcastIntent(context, widgetId * 53 + 4, ACTION_REFRESH),
                )

                if (items.isEmpty()) {
                    views.setViewVisibility(R.id.widget_empty, View.VISIBLE)
                    if (isTall) {
                        views.setViewVisibility(R.id.widget_rows_container, View.GONE)
                    } else {
                        views.setViewVisibility(R.id.row_0, View.GONE)
                    }
                    views.setTextViewText(
                        R.id.widget_empty,
                        if (auth.isSignedIn) "Tap Paste for clipboard text, or + for a file" else "Open koma to sign in",
                    )
                    views.setOnClickPendingIntent(
                        R.id.widget_empty,
                        WidgetStore.openAppPendingIntent(context, "throwaway", widgetId * 53 + 5, "throwaway"),
                    )
                } else {
                    views.setViewVisibility(R.id.widget_empty, View.GONE)
                    if (isTall) {
                        views.setViewVisibility(R.id.widget_rows_container, View.VISIBLE)
                    }

                    for (i in 0 until maxRows) {
                        val item = items.getOrNull(i)
                        if (item == null) {
                            views.setViewVisibility(rowIds[i], View.GONE)
                            continue
                        }
                        views.setViewVisibility(rowIds[i], View.VISIBLE)
                        views.setInt(rowIds[i], "setBackgroundResource", style.rowDrawable)
                        views.setInt(badgeIds[i], "setBackgroundResource", style.badgeDrawable)
                        views.setTextColor(badgeIds[i], style.fg)
                        views.setTextViewText(badgeIds[i], item.extBadge)
                        views.setTextColor(titleIds[i], style.fg)
                        views.setTextColor(subIds[i], style.muted)

                        val isText = item.isTextSnippet
                        views.setTextViewText(titleIds[i], if (isText) item.previewText else item.filename)

                        val age = formatRelativeAge(item.createdAtMillis, nowMillis)
                        val sub = if (isText) {
                            val left = if (item.isUrlSnippet) {
                                "Link"
                            } else {
                                val chars = item.inlineText?.length
                                if (chars != null) "$chars chars" else formatBytes(item.sizeBytes)
                            }
                            listOfNotNull(left, age.takeIf { it.isNotEmpty() }).joinToString(" · ")
                        } else {
                            listOfNotNull(formatBytes(item.sizeBytes), age.takeIf { it.isNotEmpty() })
                                .joinToString(" · ")
                        }
                        views.setTextViewText(subIds[i], sub)

                        views.setImageViewResource(
                            primaryBtnIds[i],
                            if (isText) R.drawable.ic_widget_copy else R.drawable.ic_widget_download,
                        )
                        views.setInt(primaryBtnIds[i], "setColorFilter", style.fg)
                        views.setInt(shareBtnIds[i], "setColorFilter", style.fg)
                        views.setInt(deleteBtnIds[i], "setColorFilter", style.danger)

                        val baseRc = widgetId * 53 + 10 + i * 4
                        if (isText) {
                            views.setOnClickPendingIntent(
                                primaryBtnIds[i],
                                broadcastIntent(context, baseRc, ACTION_COPY, item.id),
                            )
                            views.setOnClickPendingIntent(
                                shareBtnIds[i],
                                WidgetStore.actionActivityPendingIntent(
                                    context = context,
                                    requestCode = baseRc + 1,
                                    action = WidgetActionActivity.ACTION_SHARE_TEXT,
                                    fileId = item.id,
                                ),
                            )
                        } else {
                            views.setOnClickPendingIntent(
                                primaryBtnIds[i],
                                broadcastIntent(context, baseRc, ACTION_SAVE, item.id),
                            )
                            views.setOnClickPendingIntent(
                                shareBtnIds[i],
                                WidgetStore.actionActivityPendingIntent(
                                    context = context,
                                    requestCode = baseRc + 1,
                                    action = WidgetActionActivity.ACTION_SHARE_FILE,
                                    fileId = item.id,
                                    shareFile = true,
                                ),
                            )
                        }

                        views.setOnClickPendingIntent(
                            deleteBtnIds[i],
                            broadcastIntent(context, baseRc + 2, ACTION_DELETE, item.id),
                        )

                        views.setOnClickPendingIntent(
                            rowIds[i],
                            if (isText) {
                                broadcastIntent(context, baseRc + 3, ACTION_COPY, item.id)
                            } else {
                                WidgetStore.openAppPendingIntent(context, "throwaway", baseRc + 3, "throwaway")
                            },
                        )
                    }
                }

                manager.updateAppWidget(widgetId, views)
            }
        }
    }
}
