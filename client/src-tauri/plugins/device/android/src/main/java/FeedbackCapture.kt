// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.MotionEvent
import android.view.PixelCopy
import android.view.View
import android.view.Window
import java.io.ByteArrayOutputStream
import java.io.File
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit

/**
 * One deliberate recording of one Ophio window. Start, touch, stop and onStopped run
 * on the UI thread. The owner stops on pause, lock, or dismissal; nothing resumes it.
 * Only one PixelCopy can be outstanding. JPEG, GL, codecs and files stay off the UI.
 */
internal class FeedbackCapture(
    private val activity: Activity,
    private val window: Window,
    private val dir: File,
    private val withSound: Boolean,
    private val onStopped: (Result<Output>) -> Unit,
) {
    data class Frame(val file: File, val atMs: Long, val width: Int, val height: Int)
    data class Output(
        val video: File, val voice: File?, val durationMs: Long, val width: Int, val height: Int,
        val frames: List<Frame>, val startedAtMs: Long,
    )

    private data class Timing(val startedAtMs: Long, val durationMs: Long)
    private class PictureFailure(message: String) : Exception(message)
    private data class Copy(val bitmap: Bitmap, val time: Long, val grid: IntArray?, val touch: Long)
    private data class Jpeg(val bytes: ByteArray, val atMs: Long, val width: Int, val height: Int)
    private val ui = Handler(Looper.getMainLooper())
    private val ready = ArrayBlockingQueue<Copy>(1)
    private val fingers = FeedbackCaptureTouches()
    private val gridBitmap = Bitmap.createBitmap(32, 32, Bitmap.Config.ARGB_8888)
    private val gridCanvas = Canvas(gridBitmap)
    private val filter = Paint(Paint.FILTER_BITMAP_FLAG)
    private var started = false
    @Volatile private var stopAt = 0L

    fun start() {
        if (started) return
        started = true
        stopAt = SystemClock.elapsedRealtime() + FEEDBACK_LIMIT_MS
        val view = window.peekDecorView()
        val sourceWidth = view?.width ?: 0
        val sourceHeight = view?.height ?: 0
        Thread({
            val created = mutableListOf<File>()
            val result = runCatching {
                val (width, height) = feedbackSize(sourceWidth, sourceHeight)
                check(dir.canonicalFile.toPath().startsWith(activity.dataDir.canonicalFile.toPath()))
                check(dir.isDirectory || dir.mkdirs())
                fun newFile(name: String) = File(dir, name).also {
                    check(it.createNewFile())
                    created.add(it)
                }
                val video = newFile("video.mp4")
                val voice = if (withSound) newFile("voice.wav") else null
                val frames = FeedbackCaptureFrames<Jpeg>()
                val timing = FeedbackCaptureMedia(video, width, height).use { media ->
                    media.open(withSound)
                    voice?.let { FeedbackCaptureMic(activity, it) }.use { mic -> record(media, mic, frames) }
                }
                val saved = frames.values().mapIndexed { index, picture ->
                    val image = newFile("frame-$index.jpg")
                    image.writeBytes(picture.bytes)
                    Frame(image, picture.atMs, picture.width, picture.height)
                }
                Output(video, voice, timing.durationMs, width, height, saved, timing.startedAtMs)
            }.recoverCatching { cause ->
                created.forEach { it.delete() }
                if (cause is FeedbackCaptureMicFailure || cause is FeedbackCaptureTooShort || cause is PictureFailure)
                    throw cause
                throw IllegalStateException("The video couldn’t be saved. Check free space and try recording again.", cause)
            }
            stopAt = 0L
            ui.post { onStopped(result) }
        }, "feedback-capture").start()
    }

    fun touch(event: MotionEvent) {
        val view = window.peekDecorView() ?: return
        if (SystemClock.elapsedRealtime() < stopAt) fingers.touch(event, view.width, view.height)
    }

    fun stop() {
        stopAt = minOf(stopAt, SystemClock.elapsedRealtime())
    }

    private fun record(
        media: FeedbackCaptureMedia, mic: FeedbackCaptureMic?, frames: FeedbackCaptureFrames<Jpeg>,
    ): Timing {
        var origin = 0L
        var startedAtMs = 0L
        var next = SystemClock.elapsedRealtime()
        var lastGood = next
        var pending = false
        var spare: Bitmap? = null
        var previous: Copy? = null
        var atMs = 0L
        while (true) {
            val now = SystemClock.elapsedRealtime()
            if (now >= stopAt || media.almostFull) break
            // Never keep recording narration over a frozen, hidden, or black window.
            if (now - lastGood >= 2_000)
                throw PictureFailure("Android couldn’t capture this window. Try again with the page visible.")
            if (!pending && now >= next) {
                val reuse = spare
                spare = null
                pending = true
                ui.post { request(reuse) }
            }
            if (previous != null) mic?.pump(media, now - origin)
            val pollMs = if (mic == null) 50L else 16L
            val wait = if (pending) pollMs else minOf(pollMs, next - SystemClock.elapsedRealtime())
            val copy = ready.poll(wait, TimeUnit.MILLISECONDS) ?: continue
            pending = false
            next = copy.time + 1_000L / FEEDBACK_FPS
            if (copy.grid == null) {
                spare = copy.bitmap
                continue
            }
            if (SystemClock.elapsedRealtime() >= stopAt) break
            if (previous == null) {
                // Start both clocks at the first usable picture, after codec setup.
                mic?.start()
                origin = SystemClock.elapsedRealtime()
                startedAtMs = System.currentTimeMillis()
                next = origin + 1_000L / FEEDBACK_FPS
            }
            lastGood = SystemClock.elapsedRealtime()
            atMs = (copy.time - origin).coerceAtLeast(0)
            media.picture(copy.bitmap, atMs)
            frames.consider(atMs, copy.grid, copy.touch) { jpeg(copy.bitmap, atMs) }
            spare = previous?.bitmap
            previous = copy
        }
        val final = previous ?: throw PictureFailure("Recording stopped before a picture was ready. Try a longer recording.")
        val duration = (minOf(SystemClock.elapsedRealtime(), stopAt) - origin).coerceAtLeast(atMs + 1)
        stopAt = 0L
        mic?.finish(media, duration)
        media.finish(duration)
        frames.consider(atMs, checkNotNull(final.grid), final.touch, last = true) { jpeg(final.bitmap, atMs) }
        return Timing(startedAtMs, duration)
    }

    private fun visible(view: View) = SystemClock.elapsedRealtime() < stopAt &&
        !activity.isDestroyed && !activity.isFinishing && window.peekDecorView() === view &&
        view.isAttachedToWindow && view.isShown && view.windowVisibility == View.VISIBLE &&
        view.width > 0 && view.height > 0

    private fun request(reuse: Bitmap?) {
        val view = window.peekDecorView() ?: return stop()
        if (!visible(view)) return stop()
        val (width, height) = feedbackSize(view.width, view.height)
        val bitmap = reuse?.takeIf { it.width == width && it.height == height }
            ?: Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888)
        val time = SystemClock.elapsedRealtime()
        fun copied(status: Int) {
            if (!visible(view)) return stop()
            val grid = IntArray(32 * 32)
            fun usable(): Boolean {
                gridBitmap.eraseColor(0)
                gridCanvas.drawBitmap(bitmap, null, Rect(0, 0, 32, 32), filter)
                gridBitmap.getPixels(grid, 0, 32, 0, 0, 32, 32)
                return !feedbackBlank(grid)
            }
            val good = try {
                if (status == PixelCopy.SUCCESS && usable()) true else {
                    // As in Reports, some secure windows reject the copy. Only draw this
                    // same attached decor view. Never request the display or another window.
                    bitmap.eraseColor(0)
                    val canvas = Canvas(bitmap)
                    canvas.scale(width.toFloat() / view.width, height.toFloat() / view.height)
                    view.draw(canvas)
                    usable()
                }
            } catch (_: Exception) { false }
            val touch = if (good) fingers.draw(bitmap) else 0L
            ready.offer(Copy(bitmap, time, if (good) grid else null, touch))
        }
        try {
            PixelCopy.request(window, bitmap, ::copied, ui)
        } catch (_: IllegalArgumentException) {
            copied(PixelCopy.ERROR_SOURCE_INVALID)
        }
    }

    private fun jpeg(bitmap: Bitmap, atMs: Long): Jpeg {
        val bytes = ByteArrayOutputStream(60_000)
        var source = bitmap
        try {
            while (true) {
                for (quality in intArrayOf(76, 56, 40)) {
                    bytes.reset()
                    check(source.compress(Bitmap.CompressFormat.JPEG, quality, bytes))
                    if (bytes.size() <= 60_000 || quality == 40 && bytes.size() <= 180_000)
                        return Jpeg(bytes.toByteArray(), atMs, source.width, source.height)
                }
                val smaller = Bitmap.createScaledBitmap(source, source.width / 2, source.height / 2, true)
                if (source !== bitmap) source.recycle()
                source = smaller
            }
        } finally {
            if (source !== bitmap) source.recycle()
        }
    }
}
