// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import java.util.Base64
import kotlin.math.abs
import kotlin.math.sqrt

internal const val LIVE_SAMPLE_RATE = 16_000
internal const val LIVE_CHUNK = LIVE_SAMPLE_RATE / 50 * 2 // 20 ms of mono PCM16
internal const val LIVE_MAX_EDGE = 960
internal const val LIVE_MAX_JPEG = 180 * 1024
internal const val LIVE_SAMPLE_MS = 900L
internal val liveSources = setOf("mic", "phone", "screen", "front", "back")

// The device key codec is URL-safe and unpadded. Audio and picture data are not keys.
internal fun liveBase64(bytes: ByteArray): String = Base64.getEncoder().encodeToString(bytes)

/** Only the owner can renew a session. An overdue poll cannot revive it, even
 * when the main thread was too busy to run the expiry callback on time. */
internal class LiveLease(val id: String, now: Long) {
    private var heartbeat = now
    private var closed = false

    fun valid(now: Long) = !closed && now - heartbeat in 0L until 8_000L

    fun accepts(candidate: String, now: Long, poll: Boolean): Boolean {
        if (candidate != id || !valid(now)) return false
        if (poll) heartbeat = now
        return true
    }

    fun close() { closed = true }
}

internal data class LiveFrame(
    val source: String,
    val at: Long,
    val width: Int,
    val height: Int,
    val jpeg: ByteArray,
    val luma: IntArray,
) {
    fun payload(now: Long): Map<String, Any> = mapOf(
        "source" to source, "ageMs" to now - at, "width" to width, "height" to height,
        "jpeg" to liveBase64(jpeg),
    )

    fun difference(other: LiveFrame): Int {
        if (width != other.width || height != other.height) return 255
        return luma.indices.sumOf { abs(luma[it] - other.luma[it]) } / luma.size
    }
}

/** UI thread only. Time, count AND byte limits keep a noisy scene bounded. */
internal class LiveFrames {
    private val recent = ArrayDeque<LiveFrame>()
    private var bytes = 0

    fun add(frame: LiveFrame) {
        if (frame.width !in 1..LIVE_MAX_EDGE || frame.height !in 1..LIVE_MAX_EDGE ||
            frame.jpeg.size !in 1..LIVE_MAX_JPEG) return
        val previous = recent.lastOrNull { it.source == frame.source }
        if (previous != null && frame.at - previous.at < LIVE_SAMPLE_MS) return
        recent.addLast(frame)
        bytes += frame.jpeg.size
        while (bytes > 12 * 1024 * 1024 || recent.size > 105) bytes -= recent.removeFirst().jpeg.size
        trim(frame.at)
    }

    fun trim(now: Long, remove: String? = null) {
        recent.removeAll { frame ->
            val discard = frame.source == remove || now - frame.at > 30_000
            if (discard) bytes -= frame.jpeg.size
            discard
        }
    }

    fun select(now: Long, active: Collection<String>): List<LiveFrame> {
        trim(now)
        val eligible = recent.filter { it.source in active && it.at <= now }
        // Always represent the latest view of every enabled source. Spend any
        // spare slots on changes, not nearly identical frames of a static page.
        val chosen = eligible.asReversed().distinctBy { it.source }.take(4).toMutableList()
        while (chosen.size < 4) {
            val next = eligible.mapNotNull { candidate ->
                val same = chosen.filter { it.source == candidate.source }
                val distance = same.minOf { candidate.difference(it) }
                if (distance < 6) null else candidate to distance / (1.0 + (now - candidate.at) / 7_500.0)
            }.maxByOrNull { it.second } ?: break
            chosen.add(next.first)
        }
        return chosen.sortedBy { it.at }
    }
}

/** A clip of the last eight seconds of phone playback. Never enters the
 * utterance detector. Preserve real silence so a turn can report it; never
 * manufacture audio before the recorder produces samples. */
internal class LivePlayback {
    private val data = ByteArray(LIVE_SAMPLE_RATE * 2 * 8)
    private var end = 0
    private var used = 0
    private var lastSound: Long? = null
    private var lastChunk: Long? = null

    @Synchronized fun accept(chunk: ByteArray, now: Long, level: Int) {
        if (lastChunk?.let { now - it > 500 } == true) clear()
        if (level >= 48) lastSound = now
        lastChunk = now
        chunk.copyInto(data, end)
        end = (end + LIVE_CHUNK) % data.size
        used = minOf(used + LIVE_CHUNK, data.size)
    }

    @Synchronized fun audible(now: Long) = lastSound?.let { now - it < 8_000 } == true

    @Synchronized fun snapshot(now: Long): ByteArray? {
        if (now - (lastChunk ?: return null) > 500) return null
        return if (used < data.size) data.copyOf(used) else ByteArray(used).also {
            data.copyInto(it, 0, end)
            data.copyInto(it, used - end, 0, end)
        }
    }

    @Synchronized fun clear() {
        end = 0
        used = 0
        lastSound = null
        lastChunk = null
        data.fill(0)
    }
}

internal fun liveLevel(pcm: ByteArray): Int {
    var energy = 0L
    for (i in pcm.indices step 2) {
        val sample = (pcm[i].toInt() and 255) or (pcm[i + 1].toInt() shl 8)
        energy += sample * sample
    }
    return sqrt(energy.toDouble() / (pcm.size / 2)).toInt()
}

/** Android's echo cancellation is not reliable enough to authorize a turn.
 * A speaker cuts off a partial turn as well as its later echo. A confirmed
 * private output can keep the microphone usable while a game plays. */
internal class LiveMicGate(val utterances: LiveUtterances = LiveUtterances()) {
    private var speaking = false
    private var quietUntil = 0L
    private var speakerUntil = 0L

    fun speech(active: Boolean, now: Long) {
        speaking = active
        if (active) utterances.discardPartial() else quietUntil = now + 650
    }

    fun speaker(now: Long) {
        speakerUntil = now + 450
        utterances.discardPartial()
    }

    fun playing(now: Long) = !speaking && now < speakerUntil

    fun accept(chunk: ByteArray, now: Long) {
        if (!speaking && now >= quietUntil && now >= speakerUntil) utterances.accept(chunk)
    }
}

/** Voice activity on 20 ms chunks. A short pre-roll saves consonants; separate
 * start/hold thresholds and a silence tail keep pauses inside a sentence. */
internal class LiveUtterances {
    private val pre = ArrayDeque<ByteArray>()
    private val pending = ArrayDeque<ByteArray>()
    private val voice = ByteArray(LIVE_SAMPLE_RATE * 2 * 15)
    private var used = 0
    private var onset = 0
    private var voiced = 0
    private var quiet = 0
    private var noise = 100.0
    @Volatile var hearing = false
        private set

    @Synchronized fun accept(chunk: ByteArray) {
        val rms = liveLevel(chunk)
        val start = maxOf(440.0, noise * 3)
        if (!hearing) {
            pre.addLast(chunk.copyOf())
            if (pre.size > 12) pre.removeFirst()
            if (rms < start) {
                noise = (noise * 0.96 + rms * 0.04).coerceIn(50.0, 600.0)
                onset = 0
                return
            }
            if (++onset < 4) return
            hearing = true
            voiced = onset
            for (block in pre) append(block)
            pre.clear()
        } else {
            append(chunk)
            if (rms >= start * 0.60) {
                voiced++
                quiet = 0
            } else quiet++
        }
        if (quiet >= 32 || used == voice.size) {
            if (voiced >= 10) {
                if (pending.size == 2) pending.removeFirst().fill(0)
                pending.addLast(voice.copyOf(used))
            }
            discardPartial()
        }
    }

    private fun append(chunk: ByteArray) {
        chunk.copyInto(voice, used)
        used += chunk.size
    }

    @Synchronized fun poll(): ByteArray? = pending.removeFirstOrNull()

    @Synchronized fun discardPartial() {
        hearing = false
        pre.clear()
        voice.fill(0, 0, used)
        used = 0
        voiced = 0
        quiet = 0
        onset = 0
    }

    @Synchronized fun clear() {
        discardPartial()
        pending.forEach { it.fill(0) }
        pending.clear()
        noise = 100.0
    }
}
