// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.graphics.Bitmap
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import android.media.MediaMuxer
import android.os.SystemClock
import java.io.Closeable
import java.io.File
import java.nio.ByteBuffer

private const val AAC_FRAME_BYTES = 1024 * 2 // AAC-LC, mono PCM16.
private const val ANDROID_AAC_ENCODER = "c2.android.aac.encoder"

/** Single recording thread: neither MediaCodec nor MediaMuxer is shared with the UI. */
internal class FeedbackCaptureMedia(
    private val file: File,
    private val width: Int,
    private val height: Int,
) : Closeable {
    private class Track(val codec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        var index = -1
        var lastUs = -1L
        var ended = false
    }
    private class Pending(val track: Track, val data: ByteBuffer, val info: MediaCodec.BufferInfo)

    private val tracks = mutableListOf<Track>()
    private val pending = mutableListOf<Pending>()
    private var audio: Track? = null
    private lateinit var surface: FeedbackCaptureSurface
    private lateinit var muxer: MediaMuxer
    private var started = false
    private var bytes = 0L
    private var pcmBytes = 0
    private var audioEndUs = Long.MAX_VALUE
    private var primingUs = 0L
    // Allow for the encoders' remaining output and the MP4 sample tables.
    val almostFull get() = bytes >= FEEDBACK_VIDEO_BYTES - 5_000_000

    fun open(withSound: Boolean) {
        muxer = MediaMuxer(file.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        val type = MediaFormat.MIMETYPE_VIDEO_AVC
        val format = MediaFormat.createVideoFormat(type, width, height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, 1_500_000)
            setInteger(MediaFormat.KEY_FRAME_RATE, FEEDBACK_FPS)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
            setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
        }
        // Prefer hardware, but virtual devices may only have the platform software AVC encoder.
        val hardware = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.firstOrNull {
            it.isEncoder && it.isHardwareAccelerated && type in it.supportedTypes &&
                it.getCapabilitiesForType(type).isFormatSupported(format)
        }
        val video = if (hardware != null) MediaCodec.createByCodecName(hardware.name)
            else MediaCodec.createEncoderByType(type)
        tracks.add(Track(video))
        video.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        surface = FeedbackCaptureSurface(video.createInputSurface())
        video.start()
        surface.open()
        if (!withSound) return
        try {
            // Prefer the platform AAC-LC encoder: it timestamps two priming frames at
            // 0 and 64 ms instead of giving them negative timestamps. Do not assume
            // that delay for vendor codecs that handle their own priming.
            val platform = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { it.name == ANDROID_AAC_ENCODER }
            val aac = if (platform) MediaCodec.createByCodecName(ANDROID_AAC_ENCODER)
                else MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
            audio = Track(aac).also { tracks.add(it) }
            if (aac.canonicalName == ANDROID_AAC_ENCODER) primingUs = feedbackAudioUs(2 * AAC_FRAME_BYTES)
            val voice = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, FEEDBACK_HZ, 1).apply {
                setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
                setInteger(MediaFormat.KEY_BIT_RATE, 48_000)
            }
            aac.configure(voice, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            aac.start()
        } catch (cause: Exception) {
            throw FeedbackCaptureMicFailure(cause)
        }
    }

    fun picture(bitmap: Bitmap, atMs: Long) {
        // Always make room in the encoder before swapping its surface buffers.
        drain()
        surface.draw(bitmap, atMs, width, height)
        drain()
    }

    /** A zero-length write is the AAC end marker. Timestamps count samples, not read calls. */
    fun voice(data: ByteArray, length: Int) {
        val codec = checkNotNull(audio).codec
        val deadline = SystemClock.elapsedRealtime() + 1_000
        var offset = 0
        while (true) {
            drain()
            check(SystemClock.elapsedRealtime() < deadline)
            val index = codec.dequeueInputBuffer(5_000)
            if (index < 0) continue
            val buffer = checkNotNull(codec.getInputBuffer(index))
            buffer.clear()
            val count = minOf(buffer.remaining(), length - offset) and -2
            check(count > 0 || length == 0)
            buffer.put(data, offset, count)
            val flags = if (length == 0) MediaCodec.BUFFER_FLAG_END_OF_STREAM else 0
            codec.queueInputBuffer(index, 0, count, feedbackAudioUs(pcmBytes), flags)
            pcmBytes += count
            offset += count
            if (offset == length) return
        }
    }

    private fun drain(waitUs: Long = 0) {
        for (track in tracks) {
            val codec = track.codec
            val info = track.info
            while (!track.ended) {
                val index = codec.dequeueOutputBuffer(info, waitUs)
                if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    check(!started && track.index < 0)
                    track.index = muxer.addTrack(codec.outputFormat)
                    if (tracks.all { it.index >= 0 }) {
                        muxer.start()
                        started = true
                        for (sample in pending) muxer.writeSampleData(sample.track.index, sample.data, sample.info)
                        pending.clear()
                    }
                } else if (index < 0) break
                else try {
                    track.ended = info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
                    if (info.size == 0 || info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) continue
                    if (track === audio) {
                        info.presentationTimeUs -= primingUs
                        if (info.presentationTimeUs !in 0 until audioEndUs) continue
                    }
                    check(info.presentationTimeUs > track.lastUs)
                    track.lastUs = info.presentationTimeUs
                    bytes += info.size
                    check(bytes < FEEDBACK_VIDEO_BYTES - 500_000)
                    val buffer = checkNotNull(codec.getOutputBuffer(index))
                    info.flags = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME
                    if (started) {
                        muxer.writeSampleData(track.index, buffer, info)
                    } else {
                        // The other codec can take a few frames to announce its format. Release
                        // these buffers now so neither encoder can starve the other at startup.
                        check(bytes <= 2_000_000)
                        val copy = ByteBuffer.allocateDirect(info.size)
                        buffer.position(info.offset)
                        buffer.limit(info.offset + info.size)
                        copy.put(buffer).flip()
                        val saved = MediaCodec.BufferInfo().apply { set(0, info.size, info.presentationTimeUs, info.flags) }
                        pending.add(Pending(track, copy, saved))
                    }
                } finally {
                    codec.releaseOutputBuffer(index, false)
                }
            }
        }
    }

    fun finish(durationMs: Long) {
        tracks.first().codec.signalEndOfInputStream()
        if (audio != null) {
            // A bare end marker can discard the last partial frame and the samples
            // still in the encoder. Flush with silence, but end the MP4 at the
            // original sample count. The microphone WAV never receives padding.
            audioEndUs = feedbackAudioUs(pcmBytes)
            val partial = pcmBytes % AAC_FRAME_BYTES
            val padding = 2 * AAC_FRAME_BYTES + if (partial == 0) 0 else AAC_FRAME_BYTES - partial
            voice(ByteArray(padding), padding)
            voice(ByteArray(0), 0)
        }
        val deadline = SystemClock.elapsedRealtime() + 3_000
        while (tracks.any { !it.ended }) {
            check(SystemClock.elapsedRealtime() < deadline)
            drain(5_000)
        }
        check(started)
        for (track in tracks) {
            val endUs = if (track === audio) audioEndUs else durationMs * 1_000
            check(track.lastUs in 0 until endUs)
            // Explicitly set the final sample's duration (including a pause before Stop).
            track.info.set(0, 0, endUs, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
            muxer.writeSampleData(track.index, ByteBuffer.allocate(0), track.info)
        }
        muxer.stop()
        check(file.length() in 1..FEEDBACK_VIDEO_BYTES)
        // A full disk or a failed encoder must not publish an empty, unplayable draft.
        val reader = MediaExtractor()
        try {
            reader.setDataSource(file.absolutePath)
            check(reader.trackCount == tracks.size)
            val types = (0 until reader.trackCount).map { index ->
                val format = reader.getTrackFormat(index)
                check(format.getLong(MediaFormat.KEY_DURATION) > 0)
                format.getString(MediaFormat.KEY_MIME)
            }
            if (audio != null) check(MediaFormat.MIMETYPE_AUDIO_AAC in types)
            reader.selectTrack(types.indexOf(MediaFormat.MIMETYPE_VIDEO_AVC))
            check(reader.sampleSize > 0 && reader.sampleFlags and MediaExtractor.SAMPLE_FLAG_SYNC != 0)
        } finally {
            reader.release()
        }
    }

    override fun close() {
        if (::surface.isInitialized) runCatching { surface.close() }
        for (track in tracks) runCatching { track.codec.release() }
        if (::muxer.isInitialized) runCatching { muxer.release() }
    }
}
