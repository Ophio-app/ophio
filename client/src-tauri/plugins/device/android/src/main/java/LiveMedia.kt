// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.speech.tts.TextToSpeech
import android.view.View
import android.view.WindowManager
import android.webkit.WebView
import android.widget.Button
import androidx.activity.ComponentActivity
import androidx.core.content.ContextCompat
import app.tauri.plugin.Invoke
import java.lang.ref.WeakReference
import java.net.URI

internal fun liveAppOrigin(url: String?): Boolean = runCatching {
    val origin = URI(checkNotNull(url))
    when (origin.scheme) {
        "http", "https" -> origin.rawAuthority == "tauri.localhost"
        "tauri" -> origin.rawAuthority == "localhost"
        else -> false
    }
}.getOrDefault(false)

/** Only the bundled app has a Tauri bridge. A preview is a different WebView
 * in a native dialog: it can be shown to Live, never given its input or data. */
internal class LiveMedia(
    private val microphone: Microphone,
    private val foreground: () -> Boolean,
    private val unlocked: (Activity) -> Boolean,
    private val web: () -> WebView?,
) {
    private val main = Handler(Looper.getMainLooper())
    private var session: Session? = null
    private val ended = ArrayDeque<String>()
    private val expired = "Live stopped. Start a new conversation to share again."

    private fun now() = SystemClock.elapsedRealtime()

    fun command(activity: Activity, invoke: Invoke) {
        activity.runOnUiThread {
            try {
                val args = invoke.getArgs()
                val id = args.opt("id") as? String
                val action = args.opt("action") as? String
                if (id.isNullOrBlank() || id.length > 128 || activity !is ComponentActivity) {
                    return@runOnUiThread invoke.reject("Invalid Live session.")
                }
                if (session?.safe() == false) close()
                val current = session
                if (action == "open") {
                    val owner = web()
                    if (current != null || id in ended) return@runOnUiThread invoke.reject("Another Live conversation is open or this one ended.")
                    if (!foreground() || !unlocked(activity) || owner == null || !owner.hasWindowFocus() ||
                        !liveAppOrigin(owner.url) || activity.isFinishing || activity.isDestroyed) {
                        return@runOnUiThread invoke.reject("Open and unlock Øphio before starting Live.")
                    }
                    val next = Session(activity, owner, LiveLease(id, now()))
                    session = next
                    next.start()
                    if (!next.safe()) { close(); return@runOnUiThread invoke.reject(expired) }
                    return@runOnUiThread next.reply(invoke)
                }
                if (current == null || current.activity !== activity || !current.lease.accepts(id, now(), action == "poll")) {
                    return@runOnUiThread invoke.reject(expired)
                }
                when (action) {
                    "close" -> { close(); current.reply(invoke) }
                    "poll", "snapshot" -> current.reply(invoke, action)
                    "silence" -> { current.voice.silence(); current.reply(invoke) }
                    "speak" -> {
                        val text = args.opt("text") as? String
                        if (text == null || text.length > TextToSpeech.getMaxSpeechInputLength()) {
                            return@runOnUiThread invoke.reject("Choose a shorter reply for Android to read aloud.")
                        }
                        if (!current.suspended && foreground()) current.voice.speak(text)
                        current.reply(invoke)
                    }
                    "set" -> {
                        val source = args.opt("source") as? String
                        val enabled = args.opt("enabled") as? Boolean
                        if (source == null || source !in liveSources || enabled == null) {
                            return@runOnUiThread invoke.reject("Unknown Live source or setting.")
                        }
                        current.set(source, enabled, invoke)
                    }
                    else -> invoke.reject("Unknown Live action.")
                }
            } catch (_: Exception) {
                close()
                invoke.reject("Android stopped Live. Open Øphio and try again.")
            }
        }
    }

    fun pause() { session?.pause() }
    fun resume() { session?.resume() }
    fun rotate() { session?.rotate() }
    fun previewStop(): Button? = session?.previewStop()

    fun close() {
        val current = session ?: return
        session = null
        if (ended.size == 64) ended.removeFirst()
        ended.addLast(current.lease.id)
        current.close()
    }

    private inner class Session(val activity: ComponentActivity, val owner: WebView, val lease: LiveLease) {
        private val thread = HandlerThread("live-images").apply { start() }
        private val worker = Handler(thread.looper)
        private val frames = LiveFrames()
        private val audio = LiveAudio(activity, microphone, ::failed)
        val voice = LiveVoice(activity.applicationContext, audio::speech)
        private val cameras = LiveCameras(activity, worker, ::frame, ::failed)
        private val sharing = LiveProjection(activity, worker, ::frame,
            { failed("screen", "Android couldn’t capture this screen. Try sharing again.") }, ::stopThisSession)
        private val active = linkedSetOf<String>()
        private val unavailable = mutableMapOf<String, String>()
        private var consent: LiveConsent? = null
        private var request: Invoke? = null
        private var stopButton: WeakReference<Button>? = null
        private val power = activity.getSystemService(PowerManager::class.java)
        private val keyguard = activity.getSystemService(KeyguardManager::class.java)
        var suspended = false
            private set
        private val screenOff = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) { stopThisSession() }
        }
        private val guard = object : Runnable {
            override fun run() {
                if (session !== this@Session) return
                try {
                    if (!safe() || !sharing.visible()) return stopThisSession()
                    frames.trim(now())
                    consent?.advance()
                    if (session === this@Session) main.postDelayed(this, 500)
                } catch (_: Exception) { stopThisSession() }
            }
        }

        fun start() {
            ContextCompat.registerReceiver(activity, screenOff, IntentFilter(Intent.ACTION_SCREEN_OFF), ContextCompat.RECEIVER_NOT_EXPORTED)
            main.postDelayed(guard, 500)
        }

        fun safe(): Boolean = session === this && lease.valid(now()) &&
            now() - (consent?.started ?: now()) < 60_000 && !activity.isFinishing && !activity.isDestroyed &&
            web() === owner && owner.isAttachedToWindow && liveAppOrigin(owner.url) && unlocked(activity) &&
            power.isInteractive && !keyguard.isDeviceLocked

        private fun stopThisSession() { if (session === this) this@LiveMedia.close() }

        private fun frame(frame: LiveFrame) {
            if (session === this && !suspended && frame.source in active) frames.add(frame)
        }

        fun set(source: String, enabled: Boolean, invoke: Invoke) {
            if (!enabled) {
                if (consent?.source == source) cancelRequest()
                disable(source)
                if (consent == null && foreground() && owner.hasWindowFocus()) restoreInputs()
                unavailable.remove(source)
                reply(invoke)
                return
            }
            if (source in active) return reply(invoke)
            if (consent != null || !foreground() || !owner.hasWindowFocus()) {
                return invoke.reject("Finish the current permission request and return to Øphio before turning this on.")
            }
            unavailable.remove(source)
            request = invoke
            consent = LiveConsent(activity, source, now(), sharing,
                { safe() && foreground() && owner.hasWindowFocus() }, ::granted)
            consent?.advance()
        }

        private fun granted(error: String?) {
            val pending = consent ?: return
            val invoke = request ?: return
            if (!safe() || !foreground()) return stopThisSession()
            val source = pending.source
            try {
                restoreInputs()
                if (session !== this) return
                consent = null
                request = null
                pending.cancel()
                if (error != null) unavailable[source] = error
                else enable(source)
                sharing.update(active)
                reply(invoke)
            } catch (_: Exception) {
                request = null
                stopThisSession()
                invoke.reject(expired)
            }
        }

        private fun cancelRequest() {
            consent?.cancel()
            consent = null
            val invoke = request
            request = null
            invoke?.reject("The request to share was cancelled.")
        }

        private fun enable(source: String) {
            val error = when (source) {
                "mic", "phone" -> audio.start(source, sharing.projection)
                "screen" -> runCatching { sharing.show() }.exceptionOrNull()?.let { "Android couldn’t share this screen." }
                else -> cameras.start(source)
            }
            if (error == null) active.add(source) else failed(source, error)
            label()
        }

        private fun failed(source: String, message: String) {
            if (session !== this) return
            unavailable[source] = message
            disable(source)
        }

        private fun disable(source: String) {
            active.remove(source)
            frames.trim(now(), source)
            when (source) {
                "mic", "phone" -> audio.stop(source)
                "screen" -> sharing.hide()
                else -> cameras.stop(source)
            }
            if (consent == null) runCatching { sharing.update(active) }.onFailure { stopThisSession() }
            label()
        }

        fun pause() {
            voice.silence()
            if (consent != null) {
                // Android's own permission and capture dialogs pause the activity.
                // Retain the choices but collect nothing behind those dialogs.
                suspended = true
                cameras.close()
                audio.stop("mic")
                audio.stop("phone")
                sharing.hide()
                for (source in active) frames.trim(now(), source)
            } else if (sharing.projection != null && active.any { it == "screen" || it == "phone" }) {
                // Only projection has a cross-app grant and a foreground service.
                for (source in listOf("mic", "front", "back")) if (source in active) {
                    failed(source, "Turn this on again after returning to Øphio.")
                }
            } else stopThisSession()
        }

        fun resume() {
            if (!safe()) return stopThisSession()
            // A phone-audio request can involve three consecutive prompts.
            // Don't briefly reopen the cameras or mic between them.
            val pending = consent
            if (pending != null) pending.advance() else restoreInputs()
        }

        private fun restoreInputs() {
            if (!suspended) return
            suspended = false
            for (source in active.toList()) {
                if (session !== this) return
                enable(source)
            }
        }

        fun rotate() { cameras.rotate(); sharing.rotate() }

        fun reply(invoke: Invoke, action: String = "state") {
            val state = mutableMapOf<String, Any>("active" to active.toList(), "speaking" to voice.speaking,
                "hearing" to (!suspended && "mic" in active && audio.utterances.hearing))
            val reasons = unavailable.toMutableMap()
            voice.error?.let { reasons["voice"] = it }
            if (reasons.isNotEmpty()) state["unavailable"] = reasons
            val secure = activity.window.attributes.flags and WindowManager.LayoutParams.FLAG_SECURE != 0
            val warning = audio.speakerWarning() ?: when {
                "screen" in active && secure -> "App lock protects Øphio’s screen. Android may show a blank picture."
                "phone" in active && !audio.playback.audible(now()) -> "No phone audio heard yet. Some apps block sharing."
                "phone" in active -> "Only media and games that allow sharing are included, never calls."
                else -> null
            }
            if (warning != null) state["warning"] = warning
            if (!suspended && action == "poll" && "mic" in active) {
                audio.utterances.poll()?.let { state["utterance"] = liveBase64(it) }
            }
            if (!suspended && action == "snapshot") {
                val at = now()
                state["frames"] = frames.select(at, active).map { it.payload(at) }
                if ("phone" in active) audio.playback.snapshot(at)?.let { state["playback"] = liveBase64(it) }
            }
            invoke.resolveObject(state)
        }

        /** The native preview dialog covers the app's usual Live controls. */
        fun previewStop(): Button = Button(activity).apply {
            isAllCaps = false
            filterTouchesWhenObscured = true
            setOnClickListener { stopThisSession() }
            stopButton = WeakReference(this)
            label()
        }

        private fun label() {
            val button = stopButton?.get() ?: return
            val inputs = active.joinToString(", ") { when (it) {
                "front", "back" -> "$it camera"
                "phone" -> "phone audio"
                else -> it
            } }
            button.text = if (inputs.isEmpty()) "Stop Live" else "Live: $inputs · Stop"
        }

        fun close() {
            lease.close()
            main.removeCallbacks(guard)
            runCatching { activity.unregisterReceiver(screenOff) }
            cancelRequest()
            stopButton?.get()?.visibility = View.GONE
            voice.close()
            audio.stop("mic")
            audio.stop("phone")
            cameras.close()
            sharing.close()
            for (source in active) frames.trim(now(), source)
            active.clear()
            thread.quitSafely()
        }
    }
}
