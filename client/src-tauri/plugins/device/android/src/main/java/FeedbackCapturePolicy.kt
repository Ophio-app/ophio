// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.roundToInt

internal const val FEEDBACK_LIMIT_MS = 300_000L
internal const val FEEDBACK_FPS = 12
internal const val FEEDBACK_HZ = 16_000
internal const val FEEDBACK_VIDEO_BYTES = 90_000_000L

/** Keep the original orientation. AVC encoders commonly require whole 16-pixel blocks. */
internal fun feedbackSize(width: Int, height: Int): Pair<Int, Int> {
    require(width > 0 && height > 0)
    val scale = minOf(1.0, 960.0 / maxOf(width, height))
    fun aligned(dimension: Int) = (dimension * scale / 16).roundToInt().coerceIn(8, 60) * 16
    return aligned(width) to aligned(height)
}

/** Never consume samples beyond Stop, including when housekeeping runs late. */
internal fun feedbackAudioBytes(elapsedMs: Long): Int =
    (elapsedMs.coerceIn(0, FEEDBACK_LIMIT_MS) * FEEDBACK_HZ * 2 / 1000).toInt()

internal fun feedbackAudioUs(bytes: Int): Long = bytes * 1_000_000L / (2 * FEEDBACK_HZ)

/** The very same signed, mono PCM16 samples are fed to AAC and the speech file. */
internal fun feedbackWavHeader(bytes: Int): ByteArray {
    require(bytes % 2 == 0 && bytes in 0..feedbackAudioBytes(FEEDBACK_LIMIT_MS))
    return ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN).apply {
        put("RIFF".toByteArray()); putInt(36 + bytes); put("WAVEfmt ".toByteArray())
        putInt(16); putShort(1); putShort(1); putInt(FEEDBACK_HZ); putInt(FEEDBACK_HZ * 2)
        putShort(2); putShort(16); put("data".toByteArray()); putInt(bytes)
    }.array()
}

/** A small, reusable grid from the original picture, before its touch marks are drawn. */
internal fun feedbackBlank(grid: IntArray): Boolean =
    grid.all { (it ushr 24) == 0 || (it and 0x00fcfcfc) == 0 }

/**
 * Compare with the last selected picture, not the last video frame, so a slow scroll
 * still registers. Keep the first and newest pictures; remove one from the densest
 * stretch of time, slightly preferring to keep taps over ordinary movement.
 */
internal class FeedbackCaptureFrames<T> {
    private data class Sample<T>(val atMs: Long, val tap: Boolean, val value: T)
    private val samples = mutableListOf<Sample<T>>()
    private var reference: IntArray? = null
    private var lastTouch = 0L

    fun consider(atMs: Long, grid: IntArray, touch: Long, last: Boolean = false, encode: () -> T) {
        val previous = samples.lastOrNull()?.atMs
        val tap = touch != 0L && touch != lastTouch
        if (previous != null) {
            val gap = atMs - previous
            if (gap <= 0) return
            if (!last && !tap && gap < 4_000 && (gap < 650 || !changed(grid))) return
        }
        samples.add(Sample(atMs, tap, encode()))
        if (touch != 0L) lastTouch = touch
        reference = grid.copyOf()
        if (samples.size > 24) {
            val remove = (1 until samples.lastIndex).minBy { index ->
                val left = atMs(index) - atMs(index - 1)
                val right = atMs(index + 1) - atMs(index)
                left * right * (if (samples[index].tap) 3 else 2)
            }
            samples.removeAt(remove)
        }
    }

    private fun atMs(index: Int) = samples[index].atMs
    fun values(): List<T> = samples.map { it.value }

    private fun changed(grid: IntArray): Boolean {
        val before = checkNotNull(reference)
        var different = 0
        for (i in grid.indices) {
            val a = grid[i]
            val b = before[i]
            if (abs((a and 255) - (b and 255)) +
                abs((a shr 8 and 255) - (b shr 8 and 255)) +
                abs((a shr 16 and 255) - (b shr 16 and 255)) > 72
            ) different++
        }
        return different * 100 >= grid.size * 5
    }
}
