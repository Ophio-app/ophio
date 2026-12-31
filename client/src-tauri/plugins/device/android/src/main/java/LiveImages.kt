// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.graphics.Bitmap
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.PixelFormat
import android.media.Image
import android.media.ImageReader
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.core.graphics.createBitmap
import androidx.core.graphics.get
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import kotlin.math.roundToInt

internal fun liveSize(width: Int, height: Int): Pair<Int, Int> {
    val scale = minOf(1.0, LIVE_MAX_EDGE.toDouble() / maxOf(width, height))
    return maxOf(1, (width * scale).roundToInt()) to maxOf(1, (height * scale).roundToInt())
}

/** Plane buffers need not map padding beyond the last pixel of the last row. */
internal fun livePixelRows(buffer: ByteBuffer, width: Int, height: Int, stride: Int): ByteBuffer {
    val row = 4 * width
    if (stride == row) return buffer
    val pixels = ByteArray(row * height)
    val start = buffer.position()
    for (y in 0 until height) {
        buffer.position(start + y * stride)
        buffer.get(pixels, y * row, row)
    }
    return ByteBuffer.wrap(pixels)
}

/** Drain immediately to avoid backing up a virtual display or camera. Do all
 * conversion and JPEG work on the session's image thread, never the UI thread. */
internal class LiveImages(
    private val source: String,
    width: Int,
    height: Int,
    private val worker: Handler,
    private val deliver: (LiveFrame) -> Unit,
    private val failed: () -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private val screen = source == "screen"
    private val reader = ImageReader.newInstance(width, height,
        if (screen) PixelFormat.RGBA_8888 else ImageFormat.YUV_420_888, 2)
    val surface get() = reader.surface
    @Volatile var rotation = 0
    @Volatile private var closed = false
    private var next = 0L
    private var misses = 0

    init {
        reader.setOnImageAvailableListener({ images ->
            if (closed) return@setOnImageAvailableListener
            try {
                images.acquireLatestImage()?.use { image ->
                    val now = SystemClock.elapsedRealtime()
                    if (now < next) return@use
                    next = now + LIVE_SAMPLE_MS
                    val bitmap = if (screen) rgba(image) else camera(image)
                    val frame = try { encode(bitmap, now) } finally { bitmap.recycle() }
                    misses = 0
                    main.post { if (!closed) deliver(frame) }
                }
            } catch (_: Exception) {
                if (++misses >= 3) main.post { if (!closed) failed() }
            }
        }, worker)
    }

    fun close() {
        if (closed) return
        closed = true
        // Never close an Image underneath the thread reading its native planes.
        worker.post { reader.close() }
    }

    private fun rgba(image: Image): Bitmap {
        val plane = image.planes[0]
        check(plane.pixelStride == 4)
        val bitmap = createBitmap(image.width, image.height)
        bitmap.copyPixelsFromBuffer(livePixelRows(plane.buffer, image.width, image.height, plane.rowStride))
        return bitmap
    }

    private fun camera(image: Image): Bitmap {
        val (width, height) = liveSize(image.width, image.height)
        val argb = IntArray(width * height)
        val (y, u, v) = image.planes
        val luma = y.buffer
        val blue = u.buffer
        val red = v.buffer
        val ys = y.pixelStride
        val us = u.pixelStride
        val vs = v.pixelStride
        // Android permits both planar and interleaved chroma with row padding.
        for (row in 0 until height) {
            val j = row * image.height / height
            val yRow = j * y.rowStride
            val uRow = (j / 2) * u.rowStride
            val vRow = (j / 2) * v.rowStride
            for (col in 0 until width) {
                val i = col * image.width / width
                val c = 298 * ((luma.get(yRow + i * ys).toInt() and 255) - 16)
                val d = (blue.get(uRow + i / 2 * us).toInt() and 255) - 128
                val e = (red.get(vRow + i / 2 * vs).toInt() and 255) - 128
                val r = ((c + 409 * e + 128) shr 8).coerceIn(0, 255)
                val g = ((c - 100 * d - 208 * e + 128) shr 8).coerceIn(0, 255)
                val b = ((c + 516 * d + 128) shr 8).coerceIn(0, 255)
                argb[row * width + col] = (255 shl 24) or (r shl 16) or (g shl 8) or b
            }
        }
        val bitmap = Bitmap.createBitmap(argb, width, height, Bitmap.Config.ARGB_8888)
        val turn = rotation.toFloat()
        if (turn == 0f) return bitmap
        return Bitmap.createBitmap(bitmap, 0, 0, width, height, Matrix().apply { setRotate(turn) }, true)
            .also { if (it !== bitmap) bitmap.recycle() }
    }

    private fun encode(bitmap: Bitmap, at: Long): LiveFrame {
        val luma = IntArray(24 * 24) { i ->
            val pixel = bitmap[(i % 24) * bitmap.width / 24, (i / 24) * bitmap.height / 24]
            (77 * ((pixel shr 16) and 255) + 150 * ((pixel shr 8) and 255) + 29 * (pixel and 255)) shr 8
        }
        val out = ByteArrayOutputStream()
        for (quality in intArrayOf(78, 58, 38, 20, 10)) {
            out.reset()
            check(bitmap.compress(Bitmap.CompressFormat.JPEG, quality, out))
            if (out.size() <= LIVE_MAX_JPEG) {
                return LiveFrame(source, at, bitmap.width, bitmap.height, out.toByteArray(), luma)
            }
        }
        error("The image is too large to share.")
    }
}
