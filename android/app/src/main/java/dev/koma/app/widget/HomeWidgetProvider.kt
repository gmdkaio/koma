package dev.koma.app.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.view.View
import android.widget.RemoteViews
import dev.koma.app.R
import dev.koma.app.data.AuthManager
import dev.koma.app.data.DriveRepository
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch

class HomeWidgetProvider : AppWidgetProvider() {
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
        if (intent.action == ACTION_REFRESH) {
            val pending = goAsync()
            scope.launch {
                try {
                    val app = context.applicationContext
                    val mgr = AppWidgetManager.getInstance(app)
                    val ids = mgr.getAppWidgetIds(ComponentName(app, HomeWidgetProvider::class.java))
                    updateWidgets(app, mgr, ids, forceSync = true)
                    KomaWidgets.refreshThrowaway(app)
                    KomaWidgets.refreshGalleryFrames(app)
                } finally {
                    pending.finish()
                }
            }
        }
    }

    companion object {
        const val ACTION_REFRESH = "dev.koma.app.widget.HOME_REFRESH"
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        private val tileContainers = intArrayOf(
            R.id.tile_0, R.id.tile_1, R.id.tile_2,
            R.id.tile_3, R.id.tile_4, R.id.tile_5,
            R.id.tile_6, R.id.tile_7, R.id.tile_8,
        )
        private val tileImages = intArrayOf(
            R.id.tile_img_0, R.id.tile_img_1, R.id.tile_img_2,
            R.id.tile_img_3, R.id.tile_img_4, R.id.tile_img_5,
            R.id.tile_img_6, R.id.tile_img_7, R.id.tile_img_8,
        )
        private val tileTags = intArrayOf(
            R.id.tile_tag_0, R.id.tile_tag_1, R.id.tile_tag_2,
            R.id.tile_tag_3, R.id.tile_tag_4, R.id.tile_tag_5,
            R.id.tile_tag_6, R.id.tile_tag_7, R.id.tile_tag_8,
        )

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
            val catalog = if (forceSync && auth.isSignedIn) {
                runCatching { repo.syncCatalog() }.getOrNull() ?: repo.loadCachedCatalog()
            } else {
                repo.loadCachedCatalog()
            }
            val style = WidgetStore.styleFor(auth.loadTheme())
            val images = catalog?.images.orEmpty().sortedByDescending { it.createdAtMillis }

            for (widgetId in ids) {
                val options = manager.getAppWidgetOptions(widgetId)
                val isTall = WidgetStore.widgetHeightDp(context, options) >= 210
                val layoutId = if (isTall) R.layout.widget_home_grid else R.layout.widget_home_strip
                val maxTiles = if (isTall) 9 else 4
                val tilePx = if (isTall) 136 else 188
                val cornerPx = if (isTall) 10f else 12f

                val views = RemoteViews(context.packageName, layoutId)
                views.setInt(R.id.widget_root, "setBackgroundResource", style.bgDrawable)
                views.setTextColor(R.id.widget_title, style.fg)
                views.setTextColor(R.id.widget_count, style.muted)
                views.setTextViewText(R.id.widget_count, if (images.isNotEmpty()) "${images.size}" else "")
                views.setViewVisibility(R.id.widget_sync_dot, if (auth.isSignedIn) View.VISIBLE else View.GONE)
                views.setInt(R.id.widget_sync_dot, "setColorFilter", style.syncOk)
                views.setInt(R.id.widget_btn_add, "setColorFilter", style.muted)
                views.setInt(R.id.widget_btn_refresh, "setColorFilter", style.muted)
                views.setTextColor(R.id.widget_empty, style.muted)

                views.setOnClickPendingIntent(
                    R.id.widget_header,
                    WidgetStore.openAppPendingIntent(context, "home", widgetId * 31 + 1, "home"),
                )
                views.setOnClickPendingIntent(
                    R.id.widget_btn_add,
                    WidgetStore.openAppPendingIntent(context, "home", widgetId * 31 + 2, "home", pickUpload = true),
                )
                views.setOnClickPendingIntent(
                    R.id.widget_btn_refresh,
                    PendingIntent.getBroadcast(
                        context,
                        widgetId * 31 + 3,
                        Intent(context, HomeWidgetProvider::class.java).apply { action = ACTION_REFRESH },
                        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                    ),
                )

                if (images.isEmpty()) {
                    views.setViewVisibility(R.id.widget_empty, View.VISIBLE)
                    views.setViewVisibility(R.id.widget_grid_container, View.GONE)
                    views.setTextViewText(
                        R.id.widget_empty,
                        if (auth.isSignedIn) "No images synced yet" else "Open koma to sign in",
                    )
                    views.setOnClickPendingIntent(
                        R.id.widget_empty,
                        WidgetStore.openAppPendingIntent(context, "home", widgetId * 31 + 4, "home"),
                    )
                } else {
                    views.setViewVisibility(R.id.widget_empty, View.GONE)
                    views.setViewVisibility(R.id.widget_grid_container, View.VISIBLE)

                    val visible = images.take(maxTiles)
                    val bitmaps = coroutineScope {
                        visible.map { img ->
                            async {
                                WidgetStore.loadRoundedBitmap(
                                    context = context,
                                    image = img,
                                    targetW = tilePx,
                                    targetH = tilePx,
                                    cornerRadiusPx = cornerPx,
                                    auth = auth,
                                    http = http,
                                )
                            }
                        }.awaitAll()
                    }

                    for (i in 0 until maxTiles) {
                        val img = visible.getOrNull(i)
                        if (img == null) {
                            views.setViewVisibility(tileContainers[i], View.INVISIBLE)
                            continue
                        }
                        views.setViewVisibility(tileContainers[i], View.VISIBLE)
                        views.setTextViewText(tileTags[i], "#${img.channelSlug}")
                        bitmaps.getOrNull(i)?.let { bmp ->
                            views.setImageViewBitmap(tileImages[i], bmp)
                        }
                        views.setOnClickPendingIntent(
                            tileContainers[i],
                            WidgetStore.openAppPendingIntent(
                                context = context,
                                providerKey = "home",
                                requestCode = widgetId * 31 + 10 + i,
                                tab = "home",
                                imageId = img.id,
                            ),
                        )
                    }
                }

                manager.updateAppWidget(widgetId, views)
            }
        }
    }
}
