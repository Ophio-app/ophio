// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.content.Context
import android.graphics.Bitmap
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.os.SystemClock
import java.io.ByteArrayOutputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.abs
import kotlin.math.sin

/** Exercise the actual Android encoder and decoder, not just the MP4 duration field. */
internal object FeedbackAudioChecks {
    fun run(context: Context) {
        val movie = File.createTempFile("feedback-audio-", ".mp4", context.cacheDir)
        val picture = Bitmap.createBitmap(128, 96, Bitmap.Config.ARGB_8888)
        try {
            // End partway through an AAC frame. Put a tone at each end with silence in between.
            val durationMs = 503L
            val pcm = ByteBuffer.allocate(feedbackAudioBytes(durationMs)).order(ByteOrder.LITTLE_ENDIAN)
            val count = pcm.capacity() / 2
            repeat(count) { i ->
                val sample = if (i < 768 || i >= count - 768) 12000 * sin(i * Math.PI / 8) else 0.0
                pcm.putShort(sample.toInt().toShort())
            }
            FeedbackCaptureMedia(movie, 128, 96).use { media ->
                media.open(true)
                media.picture(picture, 0)
                media.voice(pcm.array(), pcm.capacity())
                media.picture(picture, 420)
                media.finish(durationMs)
            }
            val samples = decode(movie)
            check(samples.size >= count) { "Lost the last ${count - samples.size} samples" }
            fun peak(start: Int) = (start until start + 512).maxOf { abs(samples[it].toInt()) }
            check(peak(128) > 5000) { "Start of recording delayed" }
            check(peak(count / 2) < 1000) { "Unexpected sound between markers" }
            check(peak(count - 640) > 5000) { "End of recording missing" }
        } finally {
            picture.recycle()
            movie.delete()
        }
    }

    private fun decode(movie: File): ShortArray {
        val reader = MediaExtractor()
        val decoder = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
        try {
            reader.setDataSource(movie.absolutePath)
            val audio = (0 until reader.trackCount).first {
                reader.getTrackFormat(it).getString(MediaFormat.KEY_MIME) == MediaFormat.MIMETYPE_AUDIO_AAC
            }
            reader.selectTrack(audio)
            decoder.configure(reader.getTrackFormat(audio), null, null, 0)
            decoder.start()
            val bytes = ByteArrayOutputStream()
            val info = MediaCodec.BufferInfo()
            val deadline = SystemClock.elapsedRealtime() + 10_000
            var sentEnd = false
            while (true) {
                check(SystemClock.elapsedRealtime() < deadline) { "Audio decoding timed out" }
                val input = if (sentEnd) -1 else decoder.dequeueInputBuffer(5_000)
                if (input >= 0) {
                    val n = reader.readSampleData(checkNotNull(decoder.getInputBuffer(input)), 0)
                    sentEnd = n < 0
                    if (sentEnd) decoder.queueInputBuffer(input, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                    else {
                        decoder.queueInputBuffer(input, 0, n, reader.sampleTime, 0)
                        reader.advance()
                    }
                }
                val output = decoder.dequeueOutputBuffer(info, 5_000)
                if (output < 0) continue
                if (info.size > 0) {
                    val buffer = checkNotNull(decoder.getOutputBuffer(output))
                    bytes.write(ByteArray(info.size).also { buffer.get(it) })
                }
                decoder.releaseOutputBuffer(output, false)
                if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) break
            }
            val pcm = ByteBuffer.wrap(bytes.toByteArray()).order(ByteOrder.LITTLE_ENDIAN).asShortBuffer()
            return ShortArray(pcm.remaining()).also { pcm.get(it) }
        } finally {
            decoder.release()
            reader.release()
        }
    }
}
