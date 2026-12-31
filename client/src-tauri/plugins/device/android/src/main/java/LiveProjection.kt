// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.content.Intent
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.Looper

/** Android authorizes playback capture and screen sharing with a single
 * projection. No image surface exists for an audio-only session. */
internal class LiveProjection(
    private val activity: Activity,
    private val worker: Handler,
    private val deliver: (LiveFrame) -> Unit,
    private val lostScreen: () -> Unit,
    private val stop: () -> Unit,
) {
    private val manager = activity.getSystemService(MediaProjectionManager::class.java)
    private var grant: LiveSharingService.Grant? = null
    var projection: MediaProjection? = null
        private set
    private var display: VirtualDisplay? = null
    private var images: LiveImages? = null
    private var size: Pair<Int, Int>? = null
    private var screen = false
    private var callback: MediaProjection.Callback? = null

    private fun watch(capture: MediaProjection) = object : MediaProjection.Callback() {
        override fun onStop() { if (projection === capture) stop() }
        override fun onCapturedContentResize(width: Int, height: Int) {
            if (width <= 0 || height <= 0 || projection !== capture) return
            resized(liveSize(width, height))
        }
    }

    fun request(): Intent = manager.createScreenCaptureIntent()

    fun connect(result: Intent, source: String, ready: (Boolean) -> Unit) {
        check(grant == null)
        val ticket = LiveSharingService.Grant(description(setOf(source)), {
            val ok = runCatching {
                val capture = checkNotNull(manager.getMediaProjection(Activity.RESULT_OK, result))
                projection = capture
                val observer = watch(capture)
                callback = observer
                capture.registerCallback(observer, Handler(Looper.getMainLooper()))
            }.isSuccess
            ready(ok)
        }, stop)
        grant = ticket
        ticket.launch(activity)
    }

    fun visible(): Boolean = grant == null || LiveSharingService.canShowStop(activity)

    fun update(sources: Set<String>) {
        if (sources.none { it == "screen" || it == "phone" }) close()
        else grant?.update(description(sources))
    }

    private fun description(sources: Set<String>) = when {
        "phone" !in sources -> "Sharing the screen"
        "screen" !in sources -> "Sharing phone audio only"
        else -> "Sharing the screen and phone audio"
    }

    private fun defaultSize(): Pair<Int, Int> {
        if (Build.VERSION.SDK_INT >= 30) {
            val bounds = activity.windowManager.maximumWindowMetrics.bounds
            return liveSize(bounds.width(), bounds.height())
        }
        val metrics = activity.resources.displayMetrics
        return liveSize(metrics.widthPixels, metrics.heightPixels)
    }

    fun rotate() {
        if (Build.VERSION.SDK_INT < 34 && projection != null) resized(defaultSize())
    }

    private fun resized(next: Pair<Int, Int>) {
        if (size == next) return
        size = next
        if (screen) runCatching { show() }.onFailure { lostScreen() }
    }

    fun show() {
        val capture = checkNotNull(projection)
        val (width, height) = size ?: defaultSize().also { size = it }
        val density = activity.resources.displayMetrics.densityDpi
        val next = LiveImages("screen", width, height, worker, deliver, lostScreen)
        val old = images
        try {
            val existing = display
            if (existing == null) {
                display = checkNotNull(capture.createVirtualDisplay(
                    "Live", width, height, density, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR,
                    next.surface, null, null,
                ))
            } else {
                // Android 14+ rejects a second virtual display for the same grant.
                existing.resize(width, height, density)
                existing.surface = next.surface
            }
            screen = true
            images = next
            old?.close()
        } catch (e: Exception) {
            next.close()
            throw e
        }
    }

    fun hide() {
        screen = false
        runCatching { display?.surface = null }
        images?.close()
        images = null
    }

    fun close() {
        hide()
        runCatching { display?.release() }
        display = null
        size = null
        val capture = projection
        projection = null
        callback?.let { runCatching { capture?.unregisterCallback(it) } }
        callback = null
        runCatching { capture?.stop() }
        grant?.close()
        grant = null
    }
}
