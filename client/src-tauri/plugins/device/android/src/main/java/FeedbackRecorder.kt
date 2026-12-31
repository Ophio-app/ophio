// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.Manifest
import android.app.Activity
import android.app.AlertDialog
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.view.MotionEvent
import android.view.View
import android.view.ViewTreeObserver
import android.view.Window
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import java.io.File
import java.util.UUID
import java.util.concurrent.Executor

internal typealias FeedbackResult = Result<Map<String, Any>?>

/** One foreground recording at a time, always bound to the exact window that
 * requested it. All UI state (including permission results) lives on the UI thread. */
internal class FeedbackRecorder(
    cache: File,
    private val io: Executor,
    private val microphone: Microphone,
    private val allowed: (Activity) -> Boolean,
) {
    val files = FeedbackFiles(File(cache, "feedback-recordings"))
    private var active: Take? = null
    private var review: FeedbackReview? = null

    init { io.execute { files.cleanUp() } }

    fun record(
        activity: Activity,
        window: Window,
        onTick: () -> Unit = {},
        complete: (FeedbackResult) -> Unit,
    ) {
        if (!allowed(activity) || !window.decorView.isAttachedToWindow ||
            (window === activity.window && !window.decorView.hasWindowFocus())) {
            complete(Result.failure(IllegalStateException("Open and unlock the app before recording.")))
        } else if (active != null || review != null) {
            complete(Result.failure(IllegalStateException("Finish the current video first.")))
        } else {
            val take = Take(activity, window, onTick, complete)
            active = take
            take.prompt()
        }
    }

    fun stop(window: Window) {
        active?.takeIf { it.window === window }?.stop()
    }

    fun pause(allowPermission: Boolean = false) {
        review?.dismiss()
        active?.let {
            if (!allowPermission || !it.requesting) it.stop()
        }
    }

    fun resume() { active?.ready() }

    fun destroy() {
        active?.abandoned = true
        pause()
        files.forget()
        io.execute { files.cleanUp() }
    }

    fun play(activity: Activity, id: String, done: (String?) -> Unit) {
        val video = files.video(id)
        if (!allowed(activity) || !activity.window.decorView.hasWindowFocus() ||
            video == null || active != null || review != null) {
            done("Open and unlock the app to review a saved recording.")
            return
        }
        val player = FeedbackReview(activity, id) { error ->
            review = null
            done(error)
        }
        review = player
        player.show(video)
    }

    fun closeReview(id: String) { review?.takeIf { it.id == id }?.dismiss() }

    private inner class Take(
        private val activity: Activity,
        val window: Window,
        private val onTick: () -> Unit,
        private val complete: (FeedbackResult) -> Unit,
    ) : View.OnAttachStateChangeListener, ViewTreeObserver.OnWindowFocusChangeListener {
        private val root = window.decorView
        private val audio = activity.getSystemService(AudioManager::class.java)
        private var prompt: AlertDialog? = null
        private var launcher: ActivityResultLauncher<String>? = null
        private var granted: Boolean? = null
        val requesting get() = launcher != null
        private var sound: Boolean? = null
        private var reserved = false
        private var focus: AudioFocusRequest? = null
        private var controls: FeedbackControls? = null
        private var capture: FeedbackCapture? = null
        private var original: Window.Callback? = null
        private var callback: Window.Callback? = null
        private var stopping = false
        var abandoned = false

        init {
            root.addOnAttachStateChangeListener(this)
            root.viewTreeObserver.addOnWindowFocusChangeListener(this)
        }

        fun prompt(reason: String? = null) {
            if (!available()) return cancel()
            try {
                prompt = feedbackPrompt(activity, window !== activity.window, reason) { voice ->
                    if (active !== this) return@feedbackPrompt
                    prompt = null
                    when {
                        voice == null || !available() -> cancel()
                        voice && !Microphone.hasPermission(activity) -> requestMic()
                        else -> {
                            sound = voice
                            // The prompt may still own focus until the next frame.
                            root.post { ready() }
                        }
                    }
                }.also { it.show() }
            } catch (_: Exception) {
                fail("The phone couldn’t show the recording choices. Try again.")
            }
        }

        private fun requestMic() {
            // The activity's result registry avoids taking over Tauri's single,
            // shared permission callback while the preview invocation is pending.
            try {
                val registry = (activity as ComponentActivity).activityResultRegistry
                launcher = registry.register("ophio.feedback.${UUID.randomUUID()}",
                    ActivityResultContracts.RequestPermission()) { result ->
                    if (active === this) {
                        granted = result
                        ready()
                    }
                }
                launcher?.launch(Manifest.permission.RECORD_AUDIO)
            } catch (_: Exception) {
                releaseLauncher()
                prompt("Android couldn’t request microphone access. You can still record a silent video.")
            }
        }

        private fun releaseLauncher() {
            launcher?.unregister()
            launcher = null
            granted = null
        }

        private fun available() = active === this && root.isAttachedToWindow && root.isShown &&
            !activity.isFinishing && !activity.isDestroyed && allowed(activity)

        override fun onViewAttachedToWindow(view: View) = Unit
        override fun onViewDetachedFromWindow(view: View) { stop() }
        override fun onWindowFocusChanged(hasFocus: Boolean) {
            if (hasFocus) ready() else if (capture != null) stop()
        }

        /** Android can grant the permission before resume and before focus. Never
         * start in the background, and never restart an interrupted recording. */
        fun ready() {
            if (!available() || !root.hasWindowFocus() || capture != null || stopping) return
            if (requesting) {
                val permitted = granted ?: return
                releaseLauncher()
                if (!permitted || !Microphone.hasPermission(activity)) {
                    prompt("Microphone access is off. You can still record your screen and taps without sound.")
                    return
                }
                sound = true
            }
            val voice = sound ?: return
            sound = null
            if (voice && !reserveMic()) {
                prompt("The microphone is busy. You can still record without sound.")
                return
            }
            val dir = files.reserve()
            if (dir == null) {
                releaseMic()
                return fail("Send or discard another recording to make room for this one.")
            }
            try {
                val engine = FeedbackCapture(activity, window, dir, voice) { output -> finished(dir, output) }
                val previous = checkNotNull(window.callback)
                original = previous
                callback = object : Window.Callback by previous {
                    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
                        engine.touch(event)
                        return previous.dispatchTouchEvent(event)
                    }
                }
                window.callback = callback
                controls = FeedbackControls(root, voice, window !== activity.window, onTick) { stop() }
                controls?.show()
                capture = engine
                engine.start()
            } catch (_: Exception) {
                io.execute { files.failed(dir) }
                releaseMic()
                fail("Android couldn’t start recording this window. Try again.")
            }
        }

        private fun reserveMic(): Boolean {
            if (!microphone.reserveForCapture()) return false
            reserved = true
            val focused = runCatching {
                val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE)
                    .setAudioAttributes(AudioAttributes.Builder().setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .setUsage(AudioAttributes.USAGE_MEDIA).build())
                    .setWillPauseWhenDucked(true)
                    .setOnAudioFocusChangeListener { change ->
                        if (change < 0 && active === this) stop()
                    }.build()
                focus = request
                audio?.requestAudioFocus(request) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
            }.getOrDefault(false)
            if (!focused) releaseMic()
            return focused
        }

        private fun releaseMic() {
            focus?.let { runCatching { audio?.abandonAudioFocusRequest(it) } }
            focus = null
            if (reserved) microphone.releaseCapture()
            reserved = false
        }

        fun stop() {
            if (active !== this || stopping) return
            val engine = capture ?: return cancel()
            stopping = true
            engine.stop()
            controls?.stopping()
        }

        private fun finished(dir: File, output: Result<FeedbackCapture.Output>) {
            stopping = true
            releaseMic()
            detach()
            io.execute {
                val result = output.mapCatching { files.publish(dir, it) }
                if (result.isFailure) files.failed(dir)
                activity.runOnUiThread {
                    if (abandoned) {
                        io.execute { files.discard(dir.name) }
                        cancel()
                    } else if (output.isFailure) {
                        fail(output.exceptionOrNull()?.message ?: "The recording stopped unexpectedly.")
                    } else if (result.isFailure) {
                        fail("The video couldn’t be saved. Check free space and try again.")
                    } else deliver(result)
                }
            }
        }

        private fun detach() {
            root.removeOnAttachStateChangeListener(this)
            if (root.viewTreeObserver.isAlive) root.viewTreeObserver.removeOnWindowFocusChangeListener(this)
            if (callback != null && window.callback === callback) window.callback = original
            callback = null
            controls?.close()
            controls = null
            releaseLauncher()
            prompt?.dismiss()
            prompt = null
        }

        private fun fail(message: String) = deliver(Result.failure(IllegalStateException(message)))
        private fun cancel() = deliver(Result.success(null))
        private fun deliver(result: FeedbackResult) {
            if (active !== this) return
            active = null
            detach()
            complete(result)
        }
    }
}
