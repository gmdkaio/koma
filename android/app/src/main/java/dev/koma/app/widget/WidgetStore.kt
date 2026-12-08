package dev.koma.app.widget

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Shader
import android.net.Uri
import android.os.Bundle
import dev.koma.app.MainActivity
import dev.koma.app.R
import dev.koma.app.data.AuthManager
import dev.koma.app.data.CatalogCache
import dev.koma.app.data.DriveImage
import dev.koma.app.data.DriveRepository
import dev.koma.app.data.KomaTheme
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient
import okhttp3.Request
import java.io.File
import java.util.concurrent.TimeUnit

enum class GalleryWidgetMode(val key: String) {
    CHANNEL_GRID("channel_grid"),
    PHOTO_FRAME("photo_frame");

    companion object {
        fun fromKey(raw: String?): GalleryWidgetMode =
            entries.firstOrNull { it.key == raw } ?: CHANNEL_GRID
    }
}

data class GalleryWidgetConfig(
    val mode: GalleryWidgetMode = GalleryWidgetMode.CHANNEL_GRID,
    val channelId: String? = null,
    val channelSlug: String? = null,
    val pinnedImageId: String? = null,
    val shuffleImageId: String? = null,
)

data class WidgetStyle(
    val bgDrawable: Int,
    val rowDrawable: Int,
    val accentPillDrawable: Int,
    val iconBtnDrawable: Int,
    val badgeDrawable: Int,
    val fg: Int,
    val muted: Int,
    val accentFg: Int,
    val danger: Int,
    val syncOk: Int,
)

object WidgetStore {
    private const val PREFS_NAME = "koma_widgets"

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun loadConfig(context: Context, appWidgetId: Int): GalleryWidgetConfig {
        val p = prefs(context)
        val prefix = "w_${appWidgetId}_"
        return GalleryWidgetConfig(
            mode = GalleryWidgetMode.fromKey(p.getString("${prefix}mode", null)),
            channelId = p.getString("${prefix}channel_id", null)?.takeIf { it.isNotBlank() },
            channelSlug = p.getString("${prefix}channel_slug", null)?.takeIf { it.isNotBlank() },
            pinnedImageId = p.getString("${prefix}pinned_id", null)?.takeIf { it.isNotBlank() },
            shuffleImageId = p.getString("${prefix}shuffle_id", null)?.takeIf { it.isNotBlank() },
        )
    }

    fun saveConfig(context: Context, appWidgetId: Int, config: GalleryWidgetConfig) {
        val prefix = "w_${appWidgetId}_"
        prefs(context).edit()
            .putString("${prefix}mode", config.mode.key)
            .putString("${prefix}channel_id", config.channelId)
            .putString("${prefix}channel_slug", config.channelSlug)
            .putString("${prefix}pinned_id", config.pinnedImageId)
            .putString("${prefix}shuffle_id", config.shuffleImageId)
            .apply()
    }

    fun deleteConfig(context: Context, appWidgetId: Int) {
        val prefix = "w_${appWidgetId}_"
        prefs(context).edit()
            .remove("${prefix}mode")
            .remove("${prefix}channel_id")
            .remove("${prefix}channel_slug")
            .remove("${prefix}pinned_id")
            .remove("${prefix}shuffle_id")
            .apply()
    }

    fun styleFor(theme: KomaTheme): WidgetStyle = when (theme) {
        KomaTheme.OBSIDIAN -> WidgetStyle(
            bgDrawable = R.drawable.widget_bg_obsidian,
            rowDrawable = R.drawable.widget_row_obsidian,
            accentPillDrawable = R.drawable.widget_pill_accent_obsidian,
            iconBtnDrawable = R.drawable.widget_icon_btn_obsidian,
            badgeDrawable = R.drawable.widget_badge_obsidian,
            fg = 0xFFE2E5EC.toInt(),
            muted = 0xFF8B93A3.toInt(),
            accentFg = 0xFF08090C.toInt(),
            danger = 0xFFF87171.toInt(),
            syncOk = 0xFF4ADE80.toInt(),
        )
        KomaTheme.GOFUN -> WidgetStyle(
            bgDrawable = R.drawable.widget_bg_gofun,
            rowDrawable = R.drawable.widget_row_gofun,
            accentPillDrawable = R.drawable.widget_pill_accent_gofun,
            iconBtnDrawable = R.drawable.widget_icon_btn_gofun,
            badgeDrawable = R.drawable.widget_badge_gofun,
            fg = 0xFF261B14.toInt(),
            muted = 0xFF5D4738.toInt(),
            accentFg = 0xFFF5ECE0.toInt(),
            danger = 0xFFB82D2D.toInt(),
            syncOk = 0xFF1F7A4C.toInt(),
        )
    }

    fun widgetHttpClient(): OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(15, TimeUnit.SECONDS)
        .readTimeout(25, TimeUnit.SECONDS)
        .writeTimeout(30, TimeUnit.SECONDS)
        .build()

    fun loadCatalog(context: Context): CatalogCache? {
        val auth = AuthManager(context.applicationContext)
        val repo = DriveRepository(context.applicationContext, widgetHttpClient(), auth)
        return repo.loadCachedCatalog()
    }

    fun widgetWidthDp(context: Context, options: Bundle?): Int {
        if (options == null) return 250
        val isLandscape = context.resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
        val key = if (isLandscape) AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH else AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH
        return options.getInt(key, 250).takeIf { it > 0 }
            ?: options.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, 250)
    }

    fun widgetHeightDp(context: Context, options: Bundle?): Int {
        if (options == null) return 110
        val isLandscape = context.resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
        val key = if (isLandscape) AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT else AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT
        return options.getInt(key, 110).takeIf { it > 0 }
            ?: options.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT, 110)
    }

    suspend fun loadRoundedBitmap(
        context: Context,
        image: DriveImage,
        targetW: Int,
        targetH: Int,
        cornerRadiusPx: Float,
        auth: AuthManager,
        http: OkHttpClient,
    ): Bitmap? = withContext(Dispatchers.IO) {
        val cacheDir = File(context.cacheDir, "widget_thumbs").apply { mkdirs() }
        val fetchDim = maxOf(targetW, targetH).coerceIn(240, 720)
        val bucket = if (fetchDim > 400) "lg" else "sm"
        val file = File(cacheDir, "${image.id}_$bucket.jpg")

        if (!file.exists() || file.length() == 0L) {
            val url = image.sizedThumbnailUrl(fetchDim)
                ?: "https://www.googleapis.com/drive/v3/files/${image.id}?alt=media"
            val token = runCatching { auth.getValidAccessToken() }.getOrNull()
            val reqBuilder = Request.Builder().url(url).get()
            if (!token.isNullOrBlank()) {
                reqBuilder.header("Authorization", "Bearer $token")
            }
            val downloaded = runCatching {
                http.newCall(reqBuilder.build()).execute().use { resp ->
                    if (!resp.isSuccessful) return@use false
                    val bytes = resp.body?.bytes() ?: return@use false
                    if (bytes.isEmpty()) return@use false
                    val tmp = File(cacheDir, "${image.id}_$bucket.tmp")
                    tmp.writeBytes(bytes)
                    if (!tmp.renameTo(file)) {
                        tmp.copyTo(file, overwrite = true)
                        tmp.delete()
                    }
                    pruneThumbCache(cacheDir)
                    true
                }
            }.getOrDefault(false)
            if (!downloaded) return@withContext null
        } else {
            file.setLastModified(System.currentTimeMillis())
        }

        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.absolutePath, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return@withContext null

        var sample = 1
        while (bounds.outWidth / (sample * 2) >= targetW && bounds.outHeight / (sample * 2) >= targetH) {
            sample *= 2
        }
        val decoded = BitmapFactory.decodeFile(
            file.absolutePath,
            BitmapFactory.Options().apply { inSampleSize = sample },
        ) ?: return@withContext null

        val out = Bitmap.createBitmap(targetW, targetH, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(out)
        val scale = maxOf(
            targetW.toFloat() / decoded.width.toFloat(),
            targetH.toFloat() / decoded.height.toFloat(),
        )
        val dx = (targetW - decoded.width * scale) * 0.5f
        val dy = (targetH - decoded.height * scale) * 0.5f
        val matrix = Matrix().apply {
            setScale(scale, scale)
            postTranslate(dx, dy)
        }
        val shader = BitmapShader(decoded, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply {
            setLocalMatrix(matrix)
        }
        val paint = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply {
            this.shader = shader
        }
        canvas.drawRoundRect(
            RectF(0f, 0f, targetW.toFloat(), targetH.toFloat()),
            cornerRadiusPx,
            cornerRadiusPx,
            paint,
        )
        decoded.recycle()
        out
    }

    private fun pruneThumbCache(cacheDir: File, maxFiles: Int = 60) {
        val files = cacheDir.listFiles()?.filter { it.isFile && it.name.endsWith(".jpg") } ?: return
        if (files.size <= maxFiles) return
        files.sortedBy { it.lastModified() }
            .take(files.size - maxFiles)
            .forEach { it.delete() }
    }

    fun openAppPendingIntent(
        context: Context,
        providerKey: String,
        requestCode: Int,
        tab: String,
        channelId: String? = null,
        imageId: String? = null,
        pickUpload: Boolean = false,
    ): PendingIntent {
        val intent = Intent(context, MainActivity::class.java).apply {
            data = Uri.parse("koma://widget/$providerKey/$requestCode")
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP
            putExtra(MainActivity.EXTRA_OPEN_TAB, tab)
            if (channelId != null) putExtra(MainActivity.EXTRA_CHANNEL_ID, channelId)
            if (imageId != null) putExtra(MainActivity.EXTRA_OPEN_IMAGE_ID, imageId)
            if (pickUpload) putExtra(MainActivity.EXTRA_PICK_UPLOAD, true)
        }
        return PendingIntent.getActivity(
            context,
            requestCode,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }

    fun actionActivityPendingIntent(
        context: Context,
        requestCode: Int,
        action: String,
        fileId: String? = null,
        shareFile: Boolean = false,
    ): PendingIntent {
        val intent = Intent(context, WidgetActionActivity::class.java).apply {
            this.action = action
            data = Uri.parse("koma://action/$action/$requestCode")
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_ANIMATION
            if (fileId != null) putExtra(WidgetActionActivity.EXTRA_FILE_ID, fileId)
            if (shareFile) putExtra(WidgetActionActivity.EXTRA_SHARE_FILE, true)
        }
        return PendingIntent.getActivity(
            context,
            requestCode,
            intent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
    }
}

object KomaWidgets {
    fun refreshThrowaway(context: Context) {
        val app = context.applicationContext
        val mgr = AppWidgetManager.getInstance(app)
        val throwIds = mgr.getAppWidgetIds(ComponentName(app, ThrowawayWidgetProvider::class.java))
        if (throwIds.isNotEmpty()) {
            ThrowawayWidgetProvider.renderAll(app, mgr, throwIds)
        }
    }

    fun refreshGalleryFrames(context: Context) {
        val app = context.applicationContext
        val mgr = AppWidgetManager.getInstance(app)
        val galleryIds = mgr.getAppWidgetIds(ComponentName(app, GalleryFrameWidgetProvider::class.java))
        if (galleryIds.isNotEmpty()) {
            GalleryFrameWidgetProvider.renderAll(app, mgr, galleryIds)
        }
    }

    fun refreshAll(context: Context) {
        val app = context.applicationContext
        val mgr = AppWidgetManager.getInstance(app)

        val homeIds = mgr.getAppWidgetIds(ComponentName(app, HomeWidgetProvider::class.java))
        if (homeIds.isNotEmpty()) {
            HomeWidgetProvider.renderAll(app, mgr, homeIds)
        }

        refreshThrowaway(app)
        refreshGalleryFrames(app)
    }
}
