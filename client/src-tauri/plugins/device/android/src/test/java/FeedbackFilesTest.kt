// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import java.io.File
import java.nio.file.Files
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class FeedbackFilesTest {
    private val temp = Files.createTempDirectory("feedback-test").toFile()
    private val root = File(temp, "recordings")
    private val files = FeedbackFiles(root)

    @After fun close() { temp.deleteRecursively() }

    private fun publish(bytes: ByteArray, sound: Boolean = false): Map<String, Any> {
        val dir = checkNotNull(files.reserve())
        check(dir.mkdirs())
        val video = File(dir, "video.mp4").apply { writeBytes(bytes) }
        val voice = if (sound) File(dir, "voice.wav").apply { writeBytes(byteArrayOf(4, 5, 6)) } else null
        val image = File(dir, "frame-0.jpg").apply { writeBytes(byteArrayOf(7)) }
        val frame = FeedbackCapture.Frame(image, 5L, 480, 960)
        return files.publish(dir, FeedbackCapture.Output(video, voice, 10L, 480, 960, listOf(frame), 123456L))
    }

    @Test fun descriptorUsesTheCompletePrivateVideoAndContainsNoPath() {
        val result = publish("abc".toByteArray(), true)
        val id = result["id"] as String
        assertEquals("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", result["videoSha256"])
        assertEquals(123456L, result["startedAtMs"])
        assertEquals(3L, result["videoBytes"])
        assertEquals(3L, result["voiceBytes"])
        assertFalse(result.toString().contains(temp.path))
        assertArrayEquals(byteArrayOf(5, 6), files.read(id, "voice", 1, 9))
        assertArrayEquals(byteArrayOf(7), files.read(id, 0, 0, 1))
        assertEquals(File(root, "$id/video.mp4"), files.video(id))
    }

    @Test fun boundsChunksAndRefusesUnknownPartsAndHandles() {
        val limit = 256 * 1024
        val bytes = ByteArray(limit + 120) { (it % 127).toByte() }
        val result = publish(bytes)
        val id = result["id"] as String
        assertEquals(0L, result["voiceBytes"])
        assertArrayEquals(bytes.copyOf(limit), files.read(id, "video", 0, limit))
        assertArrayEquals(bytes.copyOfRange(limit, bytes.size), files.read(id, "video", limit.toLong(), limit))
        for (part in listOf("voice", -1, 1, "0", "../video.mp4", "video.mp4")) {
            assertThrows(IllegalArgumentException::class.java) { files.read(id, part, 0, 1) }
        }
        for (count in listOf(-1, 0, limit + 1)) {
            assertThrows(IllegalArgumentException::class.java) { files.read(id, "video", 0, count) }
        }
        for (offset in listOf(-1L, bytes.size.toLong(), Long.MAX_VALUE)) {
            assertThrows(IllegalArgumentException::class.java) { files.read(id, "video", offset, 1) }
        }
        assertThrows(IllegalArgumentException::class.java) { files.read("../$id", "video", 0, 1) }
    }

    @Test fun cleanupProtectsCurrentWorkAndReclaimsInterruptedAndDiscardedRecordings() {
        val kept = publish(byteArrayOf(1))["id"] as String
        val active = checkNotNull(files.reserve()).apply { mkdirs() }
        val stale = File(root, "unfinished").apply { mkdirs() }
        val sibling = File(temp, "other").apply { writeText("not a recording") }
        files.cleanUp()
        assertFalse(stale.exists())
        assertTrue(active.exists())
        assertTrue(checkNotNull(files.video(kept)).exists())
        files.failed(active)
        assertFalse(active.exists())
        files.discard("../other")
        assertTrue(sibling.exists())
        files.discard(kept)
        files.discard(kept)
        assertFalse(File(root, kept).exists())
        assertNull(files.video(kept))
        publish(byteArrayOf(2))
        FeedbackFiles(root).cleanUp()
        assertTrue(root.listFiles().orEmpty().isEmpty())
    }

    @Test fun aMissingVoiceFileMustNotMislabelAVideoWithSoundAsSilent() {
        val dir = checkNotNull(files.reserve()).apply { mkdirs() }
        val video = File(dir, "video.mp4").apply { writeBytes(byteArrayOf(1)) }
        val image = File(dir, "frame-0.jpg").apply { writeBytes(byteArrayOf(2)) }
        val frame = FeedbackCapture.Frame(image, 0L, 480, 960)
        val output = FeedbackCapture.Output(video, File(dir, "voice.wav"), 10L, 480, 960, listOf(frame), 123456L)
        assertThrows(IllegalStateException::class.java) { files.publish(dir, output) }
        assertNull(files.video(dir.name))
        files.failed(dir)
        assertFalse(dir.exists())
    }

    @Test fun aFileOutsideTheNativeJobCannotBePublishedOrDiscarded() {
        val dir = checkNotNull(files.reserve()).apply { mkdirs() }
        val sibling = File(temp, "other").apply { writeText("not a recording") }
        val image = File(dir, "frame-0.jpg").apply { writeBytes(byteArrayOf(2)) }
        val frame = FeedbackCapture.Frame(image, 0L, 480, 960)
        val output = FeedbackCapture.Output(sibling, null, 10L, 480, 960, listOf(frame), 123456L)
        assertThrows(IllegalStateException::class.java) { files.publish(dir, output) }
        files.failed(dir)
        files.discard(dir.name)
        assertTrue(sibling.exists())
    }

    @Test fun limitsOutstandingReviewsAndInvalidatesHandlesOnScreenReplacement() {
        val ids = List(4) { publish(byteArrayOf(1))["id"] as String }
        assertNull(files.reserve())
        files.discard(ids.first())
        val next = publish(byteArrayOf(2))["id"] as String
        files.forget()
        assertNull(files.video(next))
        files.cleanUp()
        assertTrue(root.listFiles().orEmpty().isEmpty())
    }
}
