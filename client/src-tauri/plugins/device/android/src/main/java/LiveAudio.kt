// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.AudioRecordingConfiguration
import android.media.MediaRecorder
import android.media.projection.MediaProjection
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock

/** Separate readers and destinations. A playback reader can never enqueue a
 * command, even while an Android permission prompt or a stop is in flight. */
internal class LiveAudio(
    private val context: Context,
    private val microphone: Microphone,
    private val failed: (String, String) -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private val manager = context.getSystemService(AudioManager::class.java)
    private val inputs = mutableMapOf<String, Input>()
    private val gate = LiveMicGate()
    val utterances get() = gate.utterances
    val playback = LivePlayback()
    private var nextRouteCheck = 0L
    private var headphones = false
    private var mediaPlaying = false

    @Synchronized fun speech(active: Boolean) = gate.speech(active, SystemClock.elapsedRealtime())

    @Synchronized fun speakerWarning(): String? =
        if ("mic" in inputs && gate.playing(SystemClock.elapsedRealtime()))
            "Mic paused to avoid hearing the phone’s speakers. Pause playback or use wired headphones on Android 13 or newer."
        else null

    /** Best effort for other apps playing through the speaker. Never request
     * their audio just to run the mic. Treat an unknown route as a speaker. */
    private fun privateOutput(): Boolean {
        if (Build.VERSION.SDK_INT < 33) return false
        return runCatching {
            val routes = manager.getAudioDevicesForAttributes(
                AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build(),
            )
            routes.isNotEmpty() && routes.all { device ->
                when (device.type) {
                    AudioDeviceInfo.TYPE_WIRED_HEADPHONES, AudioDeviceInfo.TYPE_WIRED_HEADSET,
                    AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_BLE_HEADSET,
                    AudioDeviceInfo.TYPE_HEARING_AID -> true
                    else -> false // A2DP can also be a loudspeaker.
                }
            }
        }.getOrDefault(false)
    }

    @Synchronized private fun accept(source: String, owner: Input, chunk: ByteArray) {
        if (inputs[source] !== owner) return
        val now = SystemClock.elapsedRealtime()
        if (source == "phone") {
            val level = liveLevel(chunk)
            playback.accept(chunk, now, level)
            if (level >= 48 && !headphones) gate.speaker(now)
            return
        }
        if (now >= nextRouteCheck) {
            nextRouteCheck = now + 120
            mediaPlaying = manager.isMusicActive
            headphones = (mediaPlaying || "phone" in inputs) && privateOutput()
        }
        if (mediaPlaying && !headphones) gate.speaker(now)
        gate.accept(chunk, now)
    }

    fun start(source: String, projection: MediaProjection?): String? {
        val mic = source == "mic"
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            return "Android audio permission is off. Allow it in app settings."
        }
        if (mic && !microphone.reserveForCapture()) return "The microphone is in use. Stop the other recording first."
        try {
            val minimum = AudioRecord.getMinBufferSize(
                LIVE_SAMPLE_RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT,
            )
            check(minimum > 0)
            val builder = AudioRecord.Builder()
                .setAudioFormat(AudioFormat.Builder().setSampleRate(LIVE_SAMPLE_RATE)
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT).setChannelMask(AudioFormat.CHANNEL_IN_MONO).build())
                .setBufferSizeInBytes(maxOf(minimum, LIVE_CHUNK * 12))
            if (mic) builder.setAudioSource(MediaRecorder.AudioSource.VOICE_RECOGNITION)
            else builder.setAudioPlaybackCaptureConfig(
                AudioPlaybackCaptureConfiguration.Builder(checkNotNull(projection))
                    .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                    .addMatchingUsage(AudioAttributes.USAGE_GAME).build(),
            )
            val input = Input(source, builder.build())
            synchronized(this) { inputs[source] = input }
            input.start()
            return null
        } catch (_: Exception) {
            synchronized(this) { inputs.remove(source) }?.release()
            if (mic) microphone.releaseCapture()
            return if (mic) "Android couldn’t start the microphone. Check its permission and other recordings."
            else "Android couldn’t start phone audio. Only media and games that allow sharing can be heard."
        }
    }

    fun stop(source: String) {
        val input = synchronized(this) { inputs.remove(source) } ?: return
        input.stop()
        if (source == "mic") {
            utterances.clear()
            microphone.releaseCapture()
        } else playback.clear()
    }

    private inner class Input(private val source: String, private val record: AudioRecord) {
        @Volatile private var running = false
        private val callback = object : AudioManager.AudioRecordingCallback() {
            override fun onRecordingConfigChanged(configs: MutableList<AudioRecordingConfiguration>) {
                if (running && configs.any { it.clientAudioSessionId == record.audioSessionId && it.isClientSilenced }) {
                    interrupted()
                }
            }
        }

        fun start() {
            check(record.state == AudioRecord.STATE_INITIALIZED)
            record.registerAudioRecordingCallback(context.mainExecutor, callback)
            record.startRecording()
            check(record.recordingState == AudioRecord.RECORDSTATE_RECORDING)
            running = true
            Thread({
                try {
                    val chunk = ByteArray(LIVE_CHUNK)
                    var offset = 0
                    while (running) {
                        val read = record.read(chunk, offset, LIVE_CHUNK - offset, AudioRecord.READ_BLOCKING)
                        if (read <= 0) break
                        offset += read
                        if (offset == LIVE_CHUNK && running) {
                            accept(source, this, chunk)
                            offset = 0
                        }
                    }
                } catch (_: Exception) {
                    // A revoked projection or recorder also ends the stream.
                } finally {
                    if (running) interrupted()
                    release()
                }
            }, "live-$source").start()
        }

        private fun interrupted() {
            main.post {
                if (inputs[source] === this) {
                    val label = if (source == "mic") "the microphone" else "phone audio"
                    failed(source, "Android interrupted $label. Turn it on again to retry.")
                }
            }
        }

        fun stop() {
            running = false
            runCatching { record.stop() } // wake a blocking read; only its owner releases
        }

        fun release() {
            running = false
            runCatching { record.unregisterAudioRecordingCallback(callback) }
            runCatching { record.release() }
        }
    }
}
