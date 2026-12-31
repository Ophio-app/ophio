// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.content.Context
import android.media.AudioAttributes
import android.os.Handler
import android.os.Looper
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import java.util.Locale
import java.util.UUID

/** Never ask Android to speak with the default (possibly network) voice. An
 * install, language change or download is up to the person, not this session. */
internal class LiveVoice(private val context: Context, private val gate: (Boolean) -> Unit) {
    private val main = Handler(Looper.getMainLooper())
    private var engine: TextToSpeech? = null
    private var ready = false
    private var current: String? = null
    private var waiting: String? = null
    private var closed = false
    val speaking get() = current != null
    var error: String? = null
        private set
    private val timeout = Runnable { failed() }

    fun speak(text: String) {
        silence()
        error = null
        if (text.isBlank()) return
        current = UUID.randomUUID().toString()
        gate(true)
        waiting = text
        if (ready) return play()
        main.postDelayed(timeout, 8_000)
        if (engine != null) return
        try {
            engine = TextToSpeech(context) { status ->
                main.post {
                    if (closed) return@post
                    if (status != TextToSpeech.SUCCESS || !configure()) {
                        failed()
                    } else {
                        ready = true
                        if (speaking) play()
                    }
                }
            }
        } catch (_: Exception) { failed() }
    }

    private fun configure(): Boolean = runCatching {
        val tts = checkNotNull(engine)
        val locale = Locale.getDefault()
        val offline = tts.voices.orEmpty().filter {
            !it.isNetworkConnectionRequired && it.locale.language == locale.language &&
                TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED !in it.features.orEmpty()
        }.maxWithOrNull(compareBy({ it.locale == locale }, { it.quality })) ?: return false
        check(tts.setVoice(offline) == TextToSpeech.SUCCESS)
        check(tts.voice == offline && !tts.voice.isNetworkConnectionRequired)
        check(tts.setAudioAttributes(AudioAttributes.Builder()
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .setUsage(AudioAttributes.USAGE_ASSISTANT)
            .setAllowedCapturePolicy(AudioAttributes.ALLOW_CAPTURE_BY_NONE).build()) == TextToSpeech.SUCCESS)
        tts.setOnUtteranceProgressListener(object : UtteranceProgressListener() {
            override fun onStart(id: String) = Unit
            override fun onDone(id: String) { main.post { if (current == id) finish() } }
            override fun onStop(id: String, interrupted: Boolean) = onDone(id)
            @Deprecated("Android still requires this callback")
            override fun onError(id: String) { main.post { if (current == id) failed() } }
        }) == TextToSpeech.SUCCESS
    }.getOrDefault(false)

    private fun play() {
        main.removeCallbacks(timeout)
        val text = waiting ?: return
        waiting = null
        val ok = runCatching {
            val tts = checkNotNull(engine)
            val voice = checkNotNull(tts.voice)
            check(!voice.isNetworkConnectionRequired && TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED !in voice.features.orEmpty())
            tts.speak(text, TextToSpeech.QUEUE_FLUSH, null, current) == TextToSpeech.SUCCESS
        }.getOrDefault(false)
        if (ok) main.postDelayed(timeout, 180_000) else failed()
    }

    private fun failed() {
        error = "No working offline voice. Install a voice for this phone’s language in Android speech settings."
        silence()
    }

    private fun finish() {
        main.removeCallbacks(timeout)
        waiting = null
        current = null
        gate(false)
    }

    fun silence() {
        if (!speaking) return
        finish()
        runCatching { engine?.stop() }
    }

    fun close() {
        closed = true
        silence()
        runCatching { engine?.shutdown() }
        engine = null
    }
}
