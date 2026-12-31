// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class FeedbackCaptureTest {
    @Test fun limitsVideoAndPreservesOrientation() {
        assertEquals(432 to 960, feedbackSize(1080, 2400))
        assertEquals(960 to 432, feedbackSize(2400, 1080))
        assertEquals(640 to 480, feedbackSize(640, 480))
        assertEquals(960 to 960, feedbackSize(2000, 2000))
        assertThrows(IllegalArgumentException::class.java) { feedbackSize(0, 1080) }
    }

    @Test fun wavHeaderDescribesExactlyFiveMinutesOfLittleEndianMonoPcm16() {
        val header = feedbackWavHeader(9_600_000)
        assertEquals(44, header.size)
        val view = ByteBuffer.wrap(header).order(ByteOrder.LITTLE_ENDIAN)
        fun text(count: Int) = String(ByteArray(count).also { view.get(it) }, Charsets.US_ASCII)
        assertEquals("RIFF", text(4))
        assertEquals(9_600_036, view.int)
        assertEquals("WAVEfmt ", text(8))
        assertEquals(16, view.int)
        assertEquals(1, view.short.toInt())
        assertEquals(1, view.short.toInt())
        assertEquals(16_000, view.int)
        assertEquals(32_000, view.int)
        assertEquals(2, view.short.toInt())
        assertEquals(16, view.short.toInt())
        assertEquals("data", text(4))
        assertEquals(9_600_000, view.int)
        assertFalse(view.hasRemaining())
        assertThrows(IllegalArgumentException::class.java) { feedbackWavHeader(41) }
        assertThrows(IllegalArgumentException::class.java) { feedbackWavHeader(9_600_002) }
    }

    @Test fun stopBeforeTheFirstAudioBufferDoesNotBlameMicrophoneAccess() {
        val failure = assertThrows(Exception::class.java) { feedbackCompletedWavHeader(0, 12) }
        assertTrue(failure.message, failure.message.orEmpty().contains("too short"))
        assertFalse(failure is FeedbackCaptureMicFailure)
    }

    @Test fun shortAudioWithSamplesIsKeptButAStalledMicrophoneStillFails() {
        val header = feedbackCompletedWavHeader(320, 12)
        assertEquals(320, ByteBuffer.wrap(header).order(ByteOrder.LITTLE_ENDIAN).getInt(40))
        assertThrows(FeedbackCaptureMicFailure::class.java) { feedbackCompletedWavHeader(0, 1001) }
    }

    @Test fun audioClockCountsPcmSamplesInsteadOfReadCallsOrVideoFrames() {
        assertEquals(0, feedbackAudioBytes(-10))
        assertEquals(544, feedbackAudioBytes(17))
        assertEquals(64_000L, feedbackAudioUs(2048))
        for (time in 0L..300_000 step 73) {
            assertEquals(time * 1000, feedbackAudioUs(feedbackAudioBytes(time)))
        }
        assertEquals(9_600_000, feedbackAudioBytes(Long.MAX_VALUE))
        assertEquals(300_000_000L, feedbackAudioUs(9_600_000))
    }

    @Test fun ignoresEmptyAndBlackFramesButAcceptsDarkWindows() {
        assertTrue(feedbackBlank(intArrayOf(0, 0x00ffffff, 0xff000000.toInt())))
        assertFalse(feedbackBlank(intArrayOf(0xff120c0a.toInt(), 0xff000000.toInt())))
    }

    @Test fun keepsTapsChangesAndARegularStillWithoutDuplicateTimestamps() {
        val frames = FeedbackCaptureFrames<Long>()
        val grid = IntArray(100)
        fun select(time: Long, touch: Long = 0, last: Boolean = false) =
            frames.consider(time, grid, touch, last) { time }
        select(0)
        select(80, 1)
        select(160, 1)
        grid[0] = 0xffffff
        select(900)
        grid.fill(0xffffff, 0, 7)
        select(1000)
        select(4999)
        select(5000)
        select(5083, 2)
        select(5166, last = true)
        select(5166, last = true)
        select(5000, last = true)
        assertEquals(listOf(0L, 80L, 1000L, 5000L, 5083L, 5166L), frames.values())
    }

    @Test fun fiveMinutesOfUnevenInteractionStayBoundedAndCoverTheEntireClip() {
        val frames = FeedbackCaptureFrames<Long>()
        val grid = IntArray(100)
        for (time in 0L until 300_000 step 100) {
            val busy = time < 60_000 || time in 165_000..185_000 || time >= 290_000
            if (busy) grid.fill(if (time % 200L == 0L) 0xffffff else 0)
            frames.consider(time, grid, if (busy) time + 1 else 0L) { time }
            assertTrue(frames.values().size <= 24)
        }
        val selected = frames.values()
        assertEquals(24, selected.size)
        assertEquals(0L, selected.first())
        assertEquals(299_900L, selected.last())
        assertTrue("Uneven spacing: $selected", selected.zipWithNext().all { (a, b) -> b - a in 1..28_000 })
    }
}
