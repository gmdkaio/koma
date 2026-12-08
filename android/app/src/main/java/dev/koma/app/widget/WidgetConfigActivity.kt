package dev.koma.app.widget

import android.appwidget.AppWidgetManager
import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Collections
import androidx.compose.material.icons.rounded.Home
import androidx.compose.material.icons.rounded.Image
import androidx.compose.material.icons.rounded.Shuffle
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import coil3.ImageLoader
import coil3.compose.AsyncImage
import coil3.request.ImageRequest
import coil3.size.Precision
import coil3.size.Size
import dev.koma.app.data.AuthManager
import dev.koma.app.data.DriveChannel
import dev.koma.app.data.DriveImage
import dev.koma.app.data.KomaImageLoader
import dev.koma.app.data.KomaTheme
import dev.koma.app.ui.theme.KomaAppTheme
import dev.koma.app.ui.theme.LocalKomaPalette

class WidgetConfigActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setResult(RESULT_CANCELED)

        val appWidgetId = intent?.extras?.getInt(
            AppWidgetManager.EXTRA_APPWIDGET_ID,
            AppWidgetManager.INVALID_APPWIDGET_ID,
        ) ?: AppWidgetManager.INVALID_APPWIDGET_ID

        if (appWidgetId == AppWidgetManager.INVALID_APPWIDGET_ID) {
            finish()
            return
        }

        val auth = AuthManager(applicationContext)
        val theme = auth.loadTheme()
        val style = if (theme == KomaTheme.GOFUN) {
            SystemBarStyle.light(Color.TRANSPARENT, Color.TRANSPARENT)
        } else {
            SystemBarStyle.dark(Color.TRANSPARENT)
        }
        enableEdgeToEdge(statusBarStyle = style, navigationBarStyle = style)

        val catalog = WidgetStore.loadCatalog(applicationContext)
        val initial = WidgetStore.loadConfig(applicationContext, appWidgetId)
        val imageLoader = KomaImageLoader.get(applicationContext)

        setContent {
            KomaAppTheme(theme = theme) {
                WidgetConfigScreen(
                    initial = initial,
                    channels = catalog?.channels.orEmpty(),
                    images = catalog?.images.orEmpty(),
                    imageLoader = imageLoader,
                    onSave = { config ->
                        WidgetStore.saveConfig(applicationContext, appWidgetId, config)
                        GalleryFrameWidgetProvider.renderOne(applicationContext, appWidgetId)
                        setResult(
                            RESULT_OK,
                            Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, appWidgetId),
                        )
                        finish()
                    },
                )
            }
        }
    }
}

@Composable
private fun WidgetConfigScreen(
    initial: GalleryWidgetConfig,
    channels: List<DriveChannel>,
    images: List<DriveImage>,
    imageLoader: ImageLoader,
    onSave: (GalleryWidgetConfig) -> Unit,
) {
    val palette = LocalKomaPalette.current
    val context = LocalContext.current

    var mode by remember { mutableStateOf(initial.mode) }
    var selectedChannelId by remember { mutableStateOf(initial.channelId) }
    var pinnedImageId by remember { mutableStateOf(initial.pinnedImageId) }
    var pickingImage by remember { mutableStateOf(false) }

    val channelImages = remember(images, selectedChannelId) {
        val filtered = if (selectedChannelId != null) {
            images.filter { it.channelId == selectedChannelId }
        } else {
            images
        }
        filtered.sortedByDescending { it.createdAtMillis }
    }

    val selectedChannel = remember(channels, selectedChannelId) {
        channels.firstOrNull { it.id == selectedChannelId }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(palette.bg)
            .statusBarsPadding()
            .navigationBarsPadding(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .background(palette.surface)
                .padding(horizontal = 16.dp, vertical = 14.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                text = if (pickingImage) "Pick a picture" else "Configure widget",
                color = palette.fg,
                fontSize = 18.sp,
                fontWeight = FontWeight.Bold,
                modifier = Modifier.weight(1f),
            )
            if (pickingImage) {
                Surface(
                    onClick = { pickingImage = false },
                    color = palette.surfaceElevated,
                    contentColor = palette.fg,
                    shape = RoundedCornerShape(7.dp),
                ) {
                    Text(
                        text = "Back",
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 6.dp),
                    )
                }
            }
        }
        HorizontalDivider(color = palette.border, thickness = 1.dp)

        if (pickingImage) {
            LazyVerticalGrid(
                columns = GridCells.Fixed(3),
                contentPadding = PaddingValues(8.dp),
                horizontalArrangement = Arrangement.spacedBy(5.dp),
                verticalArrangement = Arrangement.spacedBy(5.dp),
                modifier = Modifier.weight(1f),
            ) {
                items(channelImages, key = { it.id }) { img ->
                    val chosen = pinnedImageId == img.id
                    val thumbUrl = img.sizedThumbnailUrl(300)
                        ?: "https://www.googleapis.com/drive/v3/files/${img.id}?alt=media"
                    val req = remember(img.id, thumbUrl) {
                        ImageRequest.Builder(context)
                            .data(thumbUrl)
                            .size(Size(300, 300))
                            .precision(Precision.INEXACT)
                            .memoryCacheKey("thumb_${img.id}")
                            .diskCacheKey("thumb_${img.id}")
                            .build()
                    }
                    Box(
                        modifier = Modifier
                            .aspectRatio(1f)
                            .clip(RoundedCornerShape(6.dp))
                            .background(palette.surfaceElevated)
                            .clickable {
                                pinnedImageId = img.id
                                pickingImage = false
                            },
                    ) {
                        AsyncImage(
                            model = req,
                            imageLoader = imageLoader,
                            contentDescription = img.filename,
                            contentScale = ContentScale.Crop,
                            modifier = Modifier.fillMaxSize(),
                        )
                        if (chosen) {
                            Box(
                                modifier = Modifier
                                    .fillMaxSize()
                                    .border(3.dp, palette.accent, RoundedCornerShape(6.dp)),
                            )
                            Box(
                                modifier = Modifier
                                    .align(Alignment.TopEnd)
                                    .padding(6.dp)
                                    .size(22.dp)
                                    .clip(RoundedCornerShape(4.dp))
                                    .background(palette.accent),
                                contentAlignment = Alignment.Center,
                            ) {
                                Icon(
                                    Icons.Rounded.Check,
                                    contentDescription = null,
                                    tint = palette.accentFg,
                                    modifier = Modifier.size(14.dp),
                                )
                            }
                        }
                    }
                }
            }
        } else {
            Column(
                modifier = Modifier
                    .weight(1f)
                    .padding(horizontal = 16.dp, vertical = 14.dp),
            ) {
                Text(
                    text = "WIDGET TYPE",
                    color = palette.muted,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    fontFamily = FontFamily.Monospace,
                    letterSpacing = 1.sp,
                )
                Spacer(Modifier.height(8.dp))
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    ModeCard(
                        icon = Icons.Rounded.Collections,
                        label = "Channel Gallery",
                        active = mode == GalleryWidgetMode.CHANNEL_GRID,
                        onClick = { mode = GalleryWidgetMode.CHANNEL_GRID },
                        modifier = Modifier.weight(1f),
                    )
                    ModeCard(
                        icon = Icons.Rounded.Image,
                        label = "Photo Frame",
                        active = mode == GalleryWidgetMode.PHOTO_FRAME,
                        onClick = { mode = GalleryWidgetMode.PHOTO_FRAME },
                        modifier = Modifier.weight(1f),
                    )
                }

                if (mode == GalleryWidgetMode.PHOTO_FRAME) {
                    Spacer(Modifier.height(14.dp))
                    Text(
                        text = "FRAME MODE",
                        color = palette.muted,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        fontFamily = FontFamily.Monospace,
                        letterSpacing = 1.sp,
                    )
                    Spacer(Modifier.height(8.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        ModeCard(
                            icon = Icons.Rounded.Shuffle,
                            label = "Shuffle",
                            active = pinnedImageId == null,
                            onClick = { pinnedImageId = null },
                            modifier = Modifier.weight(1f),
                        )
                        val pinnedName = remember(images, pinnedImageId) {
                            images.firstOrNull { it.id == pinnedImageId }?.filename
                        }
                        ModeCard(
                            icon = Icons.Rounded.Image,
                            label = pinnedName ?: "Pick a pic...",
                            active = pinnedImageId != null,
                            onClick = { pickingImage = true },
                            modifier = Modifier.weight(1f),
                        )
                    }
                }

                Spacer(Modifier.height(16.dp))
                Text(
                    text = "SOURCE",
                    color = palette.muted,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    fontFamily = FontFamily.Monospace,
                    letterSpacing = 1.sp,
                )
                Spacer(Modifier.height(8.dp))

                LazyColumn(
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    item {
                        SourceRow(
                            prefix = null,
                            label = "Home (all channels)",
                            count = images.size,
                            selected = selectedChannelId == null,
                            onClick = {
                                selectedChannelId = null
                                if (pinnedImageId != null && images.none { it.id == pinnedImageId }) {
                                    pinnedImageId = null
                                }
                            },
                        )
                    }
                    items(channels, key = { it.id }) { ch ->
                        SourceRow(
                            prefix = "#",
                            label = ch.slug,
                            count = ch.imageCount,
                            selected = selectedChannelId == ch.id,
                            onClick = {
                                selectedChannelId = ch.id
                                if (pinnedImageId != null && images.none { it.id == pinnedImageId && it.channelId == ch.id }) {
                                    pinnedImageId = null
                                }
                            },
                        )
                    }
                }
            }

            HorizontalDivider(color = palette.border, thickness = 1.dp)
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .background(palette.surface)
                    .padding(horizontal = 16.dp, vertical = 12.dp),
            ) {
                Button(
                    onClick = {
                        val validPinned = pinnedImageId?.takeIf { pid ->
                            mode == GalleryWidgetMode.PHOTO_FRAME && images.any { it.id == pid }
                        }
                        onSave(
                            GalleryWidgetConfig(
                                mode = mode,
                                channelId = selectedChannelId,
                                channelSlug = selectedChannel?.slug,
                                pinnedImageId = validPinned,
                                shuffleImageId = channelImages.firstOrNull()?.id,
                            )
                        )
                    },
                    colors = ButtonDefaults.buttonColors(
                        containerColor = palette.accent,
                        contentColor = palette.accentFg,
                    ),
                    shape = RoundedCornerShape(9.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(46.dp),
                ) {
                    Text(
                        text = "Add Widget",
                        fontSize = 14.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
        }
    }
}

@Composable
private fun ModeCard(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    active: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val palette = LocalKomaPalette.current
    Surface(
        onClick = onClick,
        color = if (active) palette.accent else palette.surface,
        contentColor = if (active) palette.accentFg else palette.fg,
        shape = RoundedCornerShape(9.dp),
        modifier = modifier.border(
            1.dp,
            if (active) palette.accent else palette.border,
            RoundedCornerShape(9.dp),
        ),
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 11.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
        ) {
            Icon(icon, contentDescription = null, modifier = Modifier.size(16.dp))
            Spacer(Modifier.width(6.dp))
            Text(
                text = label,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

@Composable
private fun SourceRow(
    prefix: String?,
    label: String,
    count: Int,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val palette = LocalKomaPalette.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(9.dp))
            .background(if (selected) palette.accent.copy(alpha = 0.16f) else palette.surface)
            .border(1.dp, if (selected) palette.accent else palette.border, RoundedCornerShape(9.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 13.dp, vertical = 11.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (prefix != null) {
            Text(
                text = prefix,
                color = palette.muted,
                fontSize = 14.sp,
                modifier = Modifier.padding(end = 6.dp),
            )
        } else {
            Icon(
                Icons.Rounded.Home,
                contentDescription = null,
                tint = palette.muted,
                modifier = Modifier
                    .padding(end = 7.dp)
                    .size(16.dp),
            )
        }
        Text(
            text = label,
            color = palette.fg,
            fontSize = 14.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f),
        )
        Text(
            text = "$count",
            color = palette.muted,
            fontSize = 12.sp,
            fontFamily = FontFamily.Monospace,
        )
    }
}
