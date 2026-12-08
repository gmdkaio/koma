package dev.koma.app.data

import androidx.compose.runtime.Immutable
import kotlinx.serialization.Serializable

@Immutable
@Serializable
data class DriveChannel(
    val id: String,
    val slug: String,
    val imageCount: Int = 0,
)

@Immutable
@Serializable
data class DriveImage(
    val id: String,
    val channelId: String,
    val channelSlug: String,
    val filename: String,
    val mimeType: String,
    val sizeBytes: Long = 0L,
    val width: Int = 0,
    val height: Int = 0,
    val createdAtIso: String = "",
    val createdAtMillis: Long = 0L,
    val thumbnailLink: String? = null,
) {
    val aspectRatio: Float
        get() = if (width > 0 && height > 0) {
            (width.toFloat() / height.toFloat()).coerceIn(0.48f, 2.2f)
        } else {
            1f
        }

    fun sizedThumbnailUrl(maxDim: Int = 480): String? {
        val raw = thumbnailLink ?: return null
        return raw.replace(Regex("=s\\d+$"), "=s$maxDim")
    }
}

@Serializable
enum class FileBucket(val folderName: String, val label: String) {
    THROWAWAY(".throwaway", "Throwaway"),
    FILES(".files", "Files"),
}

const val CLIP_PREFIX = "koma-clip:"
const val CLIP_TRUNC_PREFIX = "koma-clip-trunc:"
const val CLIP_INLINE_LIMIT = 1000
const val THROWAWAY_TEXT_TTL_MS = 60L * 60L * 1000L

fun buildClipDescription(text: String): String =
    if (text.length <= CLIP_INLINE_LIMIT) {
        "$CLIP_PREFIX$text"
    } else {
        "$CLIP_TRUNC_PREFIX${text.take(240)}"
    }

fun formatRelativeAge(createdAtMillis: Long, nowMillis: Long = System.currentTimeMillis()): String {
    if (createdAtMillis <= 0L) return ""
    val diffSec = ((nowMillis - createdAtMillis) / 1000L).coerceAtLeast(0L)
    return when {
        diffSec < 60L -> "just now"
        diffSec < 3600L -> "${diffSec / 60L}m ago"
        diffSec < 86400L -> "${diffSec / 3600L}h ago"
        else -> "${diffSec / 86400L}d ago"
    }
}

@Immutable
@Serializable
data class DriveTransferFile(
    val id: String,
    val bucket: FileBucket,
    val filename: String,
    val mimeType: String,
    val sizeBytes: Long = 0L,
    val createdAtMillis: Long = 0L,
    val description: String? = null,
) {
    val isTextSnippet: Boolean
        get() = description?.startsWith(CLIP_PREFIX) == true ||
            description?.startsWith(CLIP_TRUNC_PREFIX) == true ||
            (filename.startsWith("clip_") && filename.endsWith(".txt"))

    val inlineText: String?
        get() = description?.takeIf { it.startsWith(CLIP_PREFIX) }?.removePrefix(CLIP_PREFIX)

    val previewText: String
        get() {
            val raw = when {
                description?.startsWith(CLIP_PREFIX) == true -> description.removePrefix(CLIP_PREFIX)
                description?.startsWith(CLIP_TRUNC_PREFIX) == true -> description.removePrefix(CLIP_TRUNC_PREFIX)
                else -> return filename
            }
            val single = raw.lines()
                .map { it.trim() }
                .filter { it.isNotEmpty() }
                .joinToString(" ")
                .trim()
            return single.ifEmpty { "(whitespace)" }
        }

    val isUrlSnippet: Boolean
        get() {
            if (!isTextSnippet) return false
            val t = previewText.trim()
            return !t.any { it.isWhitespace() } && (t.startsWith("https://") || t.startsWith("http://"))
        }

    val extBadge: String
        get() = when {
            isUrlSnippet -> "URL"
            isTextSnippet -> "TXT"
            else -> filename.substringAfterLast('.', "")
                .uppercase()
                .takeIf { it.isNotEmpty() && it.length <= 5 }
                ?: "FILE"
        }

    fun isExpiredText(nowMillis: Long = System.currentTimeMillis()): Boolean {
        if (bucket != FileBucket.THROWAWAY || !isTextSnippet || createdAtMillis <= 0L) return false
        return (nowMillis - createdAtMillis) >= THROWAWAY_TEXT_TTL_MS
    }

    fun remainingTtlMinutes(nowMillis: Long = System.currentTimeMillis()): Long? {
        if (bucket != FileBucket.THROWAWAY || !isTextSnippet || createdAtMillis <= 0L) return null
        val remMs = (THROWAWAY_TEXT_TTL_MS - (nowMillis - createdAtMillis)).coerceAtLeast(0L)
        return (remMs + 59_999L) / 60_000L
    }
}

@Serializable
data class CatalogCache(
    val rootFolderId: String,
    val channels: List<DriveChannel>,
    val images: List<DriveImage>,
    val throwawayFolderId: String? = null,
    val filesFolderId: String? = null,
    val transferFiles: List<DriveTransferFile> = emptyList(),
)

enum class KomaTheme(val key: String, val label: String) {
    OBSIDIAN("obsidian", "Obsidian"),
    GOFUN("paper", "Gofun");

    companion object {
        fun fromKey(raw: String?): KomaTheme = entries.firstOrNull { it.key == raw } ?: OBSIDIAN
    }
}

enum class SortOrder(val label: String) {
    NEWEST("Newest"),
    OLDEST("Oldest"),
}

sealed interface ActiveTab {
    data object Home : ActiveTab
    data object Throwaway : ActiveTab
    data object Files : ActiveTab
    data class Channel(val id: String) : ActiveTab
}

fun slugifyChannel(raw: String): String {
    val sb = StringBuilder()
    var prevSpace = false
    for (ch in raw.trim().lowercase()) {
        if (ch in 'a'..'z' || ch in '0'..'9' || ch == '_' || ch == '-') {
            if ((ch == '_' || ch == '-') && sb.isEmpty()) continue
            sb.append(ch)
            prevSpace = false
        } else if (ch.isWhitespace() && sb.isNotEmpty() && !prevSpace) {
            sb.append(' ')
            prevSpace = true
        }
    }
    return sb.toString().trimEnd(' ', '_', '-')
}

fun nextChannelFilename(slug: String, existingNames: Collection<String>, ext: String): String {
    val cleanExt = ext.trimStart('.').lowercase().ifEmpty { "png" }
    val regex = Regex("^${Regex.escape(slug)}_(\\d+)\\.[a-z0-9]+$", RegexOption.IGNORE_CASE)
    var maxSeq = 0
    for (name in existingNames) {
        val m = regex.matchEntire(name)
        val n = m?.groupValues?.getOrNull(1)?.toIntOrNull() ?: 0
        if (n > maxSeq) maxSeq = n
    }
    val nextSeq = maxSeq + 1
    return "%s_%04d.%s".format(slug, nextSeq, cleanExt)
}

fun extFromMime(mimeType: String?, fallbackName: String? = null): String {
    val fromMime = when (mimeType?.lowercase()?.substringBefore(';')?.trim()) {
        "image/jpeg", "image/jpg" -> "jpg"
        "image/png" -> "png"
        "image/webp" -> "webp"
        "image/gif" -> "gif"
        "image/bmp" -> "bmp"
        else -> null
    }
    if (fromMime != null) return fromMime
    val ext = fallbackName?.substringAfterLast('.', "")?.lowercase().orEmpty()
    return when (ext) {
        "jpeg" -> "jpg"
        "jpg", "png", "webp", "gif", "bmp" -> ext
        else -> "png"
    }
}

fun formatBytes(bytes: Long): String {
    if (bytes < 1024L) return "$bytes B"
    val kb = bytes / 1024.0
    if (kb < 1024.0) return "%.0f KB".format(kb)
    return "%.1f MB".format(kb / 1024.0)
}
