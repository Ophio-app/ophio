// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.MediaRecorder
import java.io.Closeable
import java.io.File
import java.io.RandomAccessFile

internal class FeedbackCaptureMicFailure(cause: Throwable? = null) : Exception(
    "The microphone couldn’t record sound. Check microphone access or try recording without sound.", cause,
)

internal class FeedbackCaptureTooShort : Exception(
    "The recording was too short to save with sound. Try recording for a little longer."
)

private const val MAX_AUDIO_LAG_BYTES = FEEDBACK_HZ * 2 // One second of mono PCM16.

internal fun feedbackCompletedWavHeader(bytes: Int, durationMs: Long): ByteArray {
    // Stop can arrive before the first non-blocking read. Keep the same stall limit as pump().
    if (bytes == 0) {
        if (feedbackAudioBytes(durationMs) <= MAX_AUDIO_LAG_BYTES) throw FeedbackCaptureTooShort()
        throw FeedbackCaptureMicFailure()
    }
    return feedbackWavHeader(bytes)
}

/** No second microphone session for speech. One read feeds both local files. */
internal class FeedbackCaptureMic(private val context: Context, file: File) : Closeable {
    private val wav = RandomAccessFile(file, "rw")
    private val chunk = ByteArray(2048)
    private lateinit var recorder: AudioRecord
    private var bytes = 0
    private var nextCheckMs = 0L

    fun start() {
        wav.write(feedbackWavHeader(0))
        try {
            if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED)
                throw FeedbackCaptureMicFailure()
            val minimum = AudioRecord.getMinBufferSize(
                FEEDBACK_HZ, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT,
            )
            check(minimum > 0)
            recorder = AudioRecord.Builder()
                .setAudioSource(MediaRecorder.AudioSource.VOICE_RECOGNITION)
                .setAudioFormat(AudioFormat.Builder().setSampleRate(FEEDBACK_HZ)
                    .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT).build())
                .setBufferSizeInBytes(maxOf(minimum, FEEDBACK_HZ * 2))
                .build()
            recorder.startRecording()
            check(recorder.recordingState == AudioRecord.RECORDSTATE_RECORDING)
        } catch (cause: Exception) {
            throw FeedbackCaptureMicFailure(cause)
        }
    }

    fun pump(media: FeedbackCaptureMedia, elapsedMs: Long) {
        val limit = feedbackAudioBytes(elapsedMs)
        while (bytes < limit) {
            val n = try {
                if (elapsedMs >= nextCheckMs) {
                    check(recorder.activeRecordingConfiguration?.isClientSilenced != true)
                    check(context.getSystemService(AudioManager::class.java)?.isMicrophoneMute != true)
                    nextCheckMs = elapsedMs + 250
                }
                recorder.read(chunk, 0, minOf(chunk.size, limit - bytes), AudioRecord.READ_NON_BLOCKING)
            } catch (cause: Exception) {
                throw FeedbackCaptureMicFailure(cause)
            }
            if (n < 0 || n % 2 != 0) throw FeedbackCaptureMicFailure()
            if (n == 0) break
            media.voice(chunk, n)
            wav.write(chunk, 0, n)
            bytes += n
        }
        // Android can suspend delivery without read() reporting an error.
        if (limit - bytes > MAX_AUDIO_LAG_BYTES) throw FeedbackCaptureMicFailure()
    }

    fun finish(media: FeedbackCaptureMedia, durationMs: Long) {
        // Encoding a picture can outlast the last polling interval. Drain only
        // samples already available up to Stop, before AudioRecord drops them.
        pump(media, durationMs)
        recorder.stop()
        val header = feedbackCompletedWavHeader(bytes, durationMs)
        wav.seek(0)
        wav.write(header)
    }

    override fun close() {
        if (::recorder.isInitialized) runCatching { recorder.release() }
        wav.close()
    }
}
