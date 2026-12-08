package dev.koma.app.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ModelsTest {
    @Test
    fun slugifyNormalizesChannelNamesLikePcApp() {
        assertEquals("ynu", slugifyChannel("  YnU "))
        assertEquals("blue box", slugifyChannel("Blue   Box!"))
        assertEquals("re_zero 2", slugifyChannel("Re_Zero 2"))
    }

    @Test
    fun nextChannelFilenameAdvancesPastHighestSequence() {
        val existing = listOf("rei_0001.png", "rei_0042.jpg", "custom_shot.png")
        assertEquals("rei_0043.png", nextChannelFilename("rei", existing, "png"))
        assertEquals("asuka_0001.jpg", nextChannelFilename("asuka", emptyList(), ".JPG"))
    }

    @Test
    fun extFromMimeFallsBackToFilename() {
        assertEquals("jpg", extFromMime("image/jpeg", "foo.bin"))
        assertEquals("webp", extFromMime(null, "panel.WEBP"))
        assertEquals("png", extFromMime("application/octet-stream", null))
    }

    @Test
    fun sizedThumbnailUrlUpgradesDriveSizeParam() {
        val img = DriveImage(
            id = "1",
            channelId = "c1",
            channelSlug = "rei",
            filename = "rei_0001.png",
            mimeType = "image/png",
            thumbnailLink = "https://lh3.googleusercontent.com/drive-storage/abc=s220",
        )
        assertEquals(
            "https://lh3.googleusercontent.com/drive-storage/abc=s480",
            img.sizedThumbnailUrl(480),
        )
    }

    @Test
    fun throwawayTextSnippetsClassifyAndExpireAfterOneHour() {
        val created = 1_796_700_000_000L
        val urlSnippet = DriveTransferFile(
            id = "t1",
            bucket = FileBucket.THROWAWAY,
            filename = "clip_1796700000.txt",
            mimeType = "text/plain",
            sizeBytes = 31L,
            createdAtMillis = created,
            description = buildClipDescription("https://github.com/gmdkaio/koma"),
        )
        assertTrue(urlSnippet.isTextSnippet)
        assertTrue(urlSnippet.isUrlSnippet)
        assertEquals("URL", urlSnippet.extBadge)
        assertEquals("https://github.com/gmdkaio/koma", urlSnippet.inlineText)
        assertFalse(urlSnippet.isExpiredText(created + THROWAWAY_TEXT_TTL_MS - 1L))
        assertTrue(urlSnippet.isExpiredText(created + THROWAWAY_TEXT_TTL_MS))

        val longText = "x".repeat(CLIP_INLINE_LIMIT + 40)
        val longSnippet = DriveTransferFile(
            id = "t2",
            bucket = FileBucket.THROWAWAY,
            filename = "clip_1796700001.txt",
            mimeType = "text/plain",
            sizeBytes = longText.length.toLong(),
            createdAtMillis = created,
            description = buildClipDescription(longText),
        )
        assertTrue(longSnippet.isTextSnippet)
        assertFalse(longSnippet.isUrlSnippet)
        assertEquals("TXT", longSnippet.extBadge)
        assertNull(longSnippet.inlineText)
        assertEquals(240, longSnippet.previewText.length)

        val pdfFile = DriveTransferFile(
            id = "t3",
            bucket = FileBucket.THROWAWAY,
            filename = "invoice.pdf",
            mimeType = "application/pdf",
            sizeBytes = 420_000L,
            createdAtMillis = 1_000L,
        )
        assertFalse(pdfFile.isTextSnippet)
        assertEquals("PDF", pdfFile.extBadge)
        assertFalse(pdfFile.isExpiredText(created + THROWAWAY_TEXT_TTL_MS * 10))
    }
}
