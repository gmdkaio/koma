package dev.koma.app.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.view.View
import android.widget.RemoteViews
import dev.koma.app.R
import dev.koma.app.data.AuthManager
import dev.koma.app.data.DriveImage
import dev.koma.app.data.DriveRepository
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlin.random.Random

class GalleryFrameWidgetProvider : AppWidgetProvider() {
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

    override fun onDeleted(context: Context, appWidgetIds: IntArray) {
        for (id in appWidgetIds) {
            WidgetStore.deleteConfig(context, id)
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
                        val ids = mgr.getAppWidgetIds(ComponentName(app, GalleryFrameWidgetProvider::class.java))
                        updateWidgets(app, mgr, ids, forceSync = true)
                    } finally {
                        pending.finish()
                    }
                }
            }
            ACTION_SHUFFLE_NEXT -> {
                val widgetId = intent.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
                if (widgetId == AppWidgetManager.INVALID_APPWIDGET_ID) return
                val pending = goAsync()
                scope.launch {
                    try {
                        val cfg = WidgetStore.loadConfig(app, widgetId)
                        val catalog = WidgetStore.loadCatalog(app)
                        val pool = filterImagesForConfig(catalog?.images.orEmpty(), cfg)
                        if (pool.isNotEmpty()) {
                            val candidates = if (pool.size > 1) {
                                pool.filterNot { it.id == cfg.shuffleImageId }
                            } else {
                                pool
                            }
                            val picked = candidates[Random.nextInt(candidates.size)]
                            WidgetStore.saveConfig(app, widgetId, cfg.copy(shuffleImageId = picked.id))
                        }
                        val mgr = AppWidgetManager.getInstance(app)
                        updateWidgets(app, mgr, intArrayOf(widgetId), forceSync = false)
                    } finally {
                        pending.finish()
                    }
                }
            }
        }
    }

    companion object {
        const val ACTION_REFRESH = "dev.koma.app.widget.GALLERY_REFRESH"
        const val ACTION_SHUFFLE_NEXT = "dev.koma.app.widget.FRAME_SHUFFLE"

        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

        private val tileContainers = intArrayOf(
            R.id.tile_0, R.id.tile_1, R.id.tile_2,
            R.id.tile_3, R.id.tile_4, R.id.tile_5,
        )
        private val tileImages = intArrayOf(
            R.id.tile_img_0, R.id.tile_img_1, R.id.tile_img_2,
            R.id.tile_img_3, R.id.tile_img_4, R.id.tile_img_5,
        )

        fun renderAll(context: Context, manager: AppWidgetManager, ids: IntArray) {
            scope.launch {
                updateWidgets(context.applicationContext, manager, ids, forceSync = false)
            }
        }

        fun renderOne(context: Context, widgetId: Int) {
            val app = context.applicationContext
            val mgr = AppWidgetManager.getInstance(app)
            renderAll(app, mgr, intArrayOf(widgetId))
        }

        private fun filterImagesForConfig(all: List<DriveImage>, cfg: GalleryWidgetConfig): List<DriveImage> {
            val filtered = if (!cfg.channelId.isNullOrBlank()) {
                all.filter { it.channelId == cfg.channelId }
            } else {
                all
            }
            return filtered.sortedByDescending { it.createdAtMillis }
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
            val allImages = catalog?.images.orEmpty()

            for (widgetId in ids) {
                val cfg = WidgetStore.loadConfig(context, widgetId)
                val options = manager.getAppWidgetOptions(widgetId)
                val widthDp = WidgetStore.widgetWidthDp(context, options)
                val heightDp = WidgetStore.widgetHeightDp(context, options)

                val pool = filterImagesForConfig(allImages, cfg)
                val channel = cfg.channelId?.let { cid -> catalog?.channels?.firstOrNull { it.id == cid } }
                val channelSlug = channel?.slug ?: cfg.channelSlug
                val openTab = if (cfg.channelId != null) "channel" else "home"

                if (cfg.mode == GalleryWidgetMode.PHOTO_FRAME) {
                    val views = RemoteViews(context.packageName, R.layout.widget_photo_frame)
                    views.setInt(R.id.frame_root, "setBackgroundResource", style.bgDrawable)
                    views.setTextColor(R.id.frame_empty, style.muted)

                    val pinned = cfg.pinnedImageId?.let { pid -> allImages.firstOrNull { it.id == pid } }
                    val chosen = pinned
                        ?: cfg.shuffleImageId?.let { sid -> pool.firstOrNull { it.id == sid } }
                        ?: pool.firstOrNull()

                    if (chosen == null) {
                        views.setViewVisibility(R.id.frame_image, View.GONE)
                        views.setViewVisibility(R.id.frame_tag, View.GONE)
                        views.setViewVisibility(R.id.frame_shuffle_btn, View.GONE)
                        views.setViewVisibility(R.id.frame_empty, View.VISIBLE)
                        views.setOnClickPendingIntent(
                            R.id.frame_root,
                            WidgetStore.openAppPendingIntent(context, "gallery", widgetId * 71 + 1, openTab, cfg.channelId),
                        )
                    } else {
                        views.setViewVisibility(R.id.frame_empty, View.GONE)
                        views.setViewVisibility(R.id.frame_image, View.VISIBLE)
                        views.setViewVisibility(R.id.frame_tag, View.VISIBLE)

                        val isWide = widthDp >= 210
                        val targetW = if (isWide) 480 else 320
                        val targetH = if (heightDp >= 200) 360 else if (isWide) 270 else 320
                        val bmp = WidgetStore.loadRoundedBitmap(
                            context = context,
                            image = chosen,
                            targetW = targetW,
                            targetH = targetH,
                            cornerRadiusPx = 36f,
                            auth = auth,
                            http = http,
                        )
                        if (bmp != null) {
                            views.setImageViewBitmap(R.id.frame_image, bmp)
                        }

                        val tagText = if (isWide) {
                            "#${chosen.channelSlug} · ${chosen.filename}"
                        } else {
                            "#${chosen.channelSlug}"
                        }
                        views.setTextViewText(R.id.frame_tag, tagText)

                        views.setOnClickPendingIntent(
                            R.id.frame_image,
                            WidgetStore.openAppPendingIntent(
                                context = context,
                                providerKey = "gallery",
                                requestCode = widgetId * 71 + 2,
                                tab = if (cfg.channelId != null) "channel" else "home",
                                channelId = cfg.channelId,
                                imageId = chosen.id,
                            ),
                        )

                        val isShuffle = cfg.pinnedImageId == null && pool.size > 1
                        if (isShuffle) {
                            views.setViewVisibility(R.id.frame_shuffle_btn, View.VISIBLE)
                            views.setOnClickPendingIntent(
                                R.id.frame_shuffle_btn,
                                PendingIntent.getBroadcast(
                                    context,
                                    widgetId * 71 + 3,
                                    Intent(context, GalleryFrameWidgetProvider::class.java).apply {
                                        action = ACTION_SHUFFLE_NEXT
                                        data = Uri.parse("koma://broadcast/gallery/shuffle/$widgetId")
                                        putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, widgetId)
                                    },
                                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                                ),
                            )
                        } else {
                            views.setViewVisibility(R.id.frame_shuffle_btn, View.GONE)
                        }
                    }

                    manager.updateAppWidget(widgetId, views)
                    continue
                }

                // Channel Gallery mode (2×2 compact shortcut or 4×3 gallery grid)
                val isCompact = widthDp < 200
                val layoutId = if (isCompact) R.layout.widget_channel_compact else R.layout.widget_channel_grid
                val maxTiles = if (isCompact) 4 else 6
                val tilePx = if (isCompact) 168 else 164
                val cornerPx = 12f

                val views = RemoteViews(context.packageName, layoutId)
                views.setInt(R.id.widget_root, "setBackgroundResource", style.bgDrawable)
                views.setTextColor(R.id.widget_title, style.fg)
                views.setTextColor(R.id.widget_count, style.muted)
                views.setTextColor(R.id.widget_empty, style.muted)

                val heading = if (!channelSlug.isNullOrBlank()) "# $channelSlug" else "Home"
                views.setTextViewText(R.id.widget_title, heading)
                views.setTextViewText(R.id.widget_count, if (pool.isNotEmpty()) "${pool.size}" else "")

                views.setOnClickPendingIntent(
                    R.id.widget_header,
                    WidgetStore.openAppPendingIntent(context, "gallery", widgetId * 71 + 1, openTab, cfg.channelId),
                )

                if (!isCompact) {
                    views.setInt(R.id.widget_btn_add, "setColorFilter", style.muted)
                    views.setInt(R.id.widget_btn_refresh, "setColorFilter", style.muted)
                    views.setOnClickPendingIntent(
                        R.id.widget_btn_add,
                        WidgetStore.openAppPendingIntent(
                            context = context,
                            providerKey = "gallery",
                            requestCode = widgetId * 71 + 2,
                            tab = openTab,
                            channelId = cfg.channelId,
                            pickUpload = true,
                        ),
                    )
                    views.setOnClickPendingIntent(
                        R.id.widget_btn_refresh,
                        PendingIntent.getBroadcast(
                            context,
                            widgetId * 71 + 3,
                            Intent(context, GalleryFrameWidgetProvider::class.java).apply {
                                action = ACTION_REFRESH
                                data = Uri.parse("koma://broadcast/gallery/refresh/$widgetId")
                            },
                            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                        ),
                    )
                }

                if (pool.isEmpty()) {
                    views.setViewVisibility(R.id.widget_empty, View.VISIBLE)
                    views.setViewVisibility(R.id.widget_grid_container, View.GONE)
                    views.setOnClickPendingIntent(
                        R.id.widget_empty,
                        WidgetStore.openAppPendingIntent(context, "gallery", widgetId * 71 + 4, openTab, cfg.channelId),
                    )
                } else {
                    views.setViewVisibility(R.id.widget_empty, View.GONE)
                    views.setViewVisibility(R.id.widget_grid_container, View.VISIBLE)

                    val visible = pool.take(maxTiles)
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
                        bitmaps.getOrNull(i)?.let { bmp ->
                            views.setImageViewBitmap(tileImages[i], bmp)
                        }
                        views.setOnClickPendingIntent(
                            tileContainers[i],
                            WidgetStore.openAppPendingIntent(
                                context = context,
                                providerKey = "gallery",
                                requestCode = widgetId * 71 + 10 + i,
                                tab = openTab,
                                channelId = cfg.channelId,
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
