// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Synthetic samples only. No device, platform services, files or network. */
class LiveMediaTest {
    @Test fun theMainAppButNeverAPreviewCanOwnLive() {
        assertTrue(liveAppOrigin("http://tauri.localhost/"))
        assertTrue(liveAppOrigin("https://tauri.localhost/index.html#chat"))
        assertTrue(liveAppOrigin("tauri://localhost/"))
        for (other in listOf(null, "", "about:blank", "https://preview-abc.localhost/",
            "http://tauri.localhost.attacker.example/", "http://tauri.localhost@preview.localhost/",
            "http://tauri.localhost:4000/", "https://localhost/", "file:///tauri.localhost")) {
            assertFalse(other, liveAppOrigin(other))
        }
    }

    @Test fun staleAndNonPollCommandsCannotRenewOrResurrectLive() {
        val lease = LiveLease("current", 100)
        assertFalse(lease.accepts("old", 7_500, poll = true))
        assertTrue(lease.accepts("current", 7_900, poll = false))
        assertFalse(lease.accepts("current", 8_100, poll = true))
        val next = LiveLease("next", 9_000)
        assertTrue(next.accepts("next", 16_999, poll = true))
        assertTrue(next.valid(24_998))
        next.close()
        assertFalse(next.accepts("next", 24_998, poll = true))
    }

    private fun pcm(sample: Int) = ByteArray(LIVE_CHUNK) {
        if (it % 2 == 0) sample.toByte() else (sample shr 8).toByte()
    }

    @Test fun pcmIsSignedLittleEndianAndMediaUsesPaddedStandardBase64() {
        assertEquals(32_768, liveLevel(pcm(-32_768)))
        assertEquals(513, liveLevel(pcm(-513)))
        assertEquals(255, liveLevel(pcm(255)))
        assertEquals("+/8=", liveBase64(byteArrayOf(-5, -1)))
        assertEquals("/w==", liveBase64(byteArrayOf(-1)))
    }

    @Test fun roomNoiseAndShortTapsAreNotSpeech() {
        val mic = LiveUtterances()
        repeat(500) { mic.accept(pcm(210)) }
        assertFalse(mic.hearing)
        repeat(6) { mic.accept(pcm(7_000)) }
        repeat(34) { mic.accept(pcm(90)) }
        assertFalse(mic.hearing)
        assertNull(mic.poll())
    }

    @Test fun speechIncludesOnsetAndPausesAndOnlyFinishesOnSustainedSilence() {
        val mic = LiveUtterances()
        repeat(15) { mic.accept(pcm(15)) }
        repeat(12) { mic.accept(pcm(5_000)) }
        assertTrue(mic.hearing)
        repeat(15) { mic.accept(pcm(0)) }
        repeat(10) { mic.accept(pcm(-4_000)) }
        repeat(31) { mic.accept(pcm(0)) }
        assertNull(mic.poll())
        mic.accept(pcm(0))
        assertFalse(mic.hearing)
        val voice = checkNotNull(mic.poll())
        assertEquals((8 + 12 + 15 + 10 + 32) * LIVE_CHUNK, voice.size)
        assertArrayEquals(pcm(15), voice.copyOf(LIVE_CHUNK))
        assertArrayEquals(pcm(5_000), voice.copyOfRange(8 * LIVE_CHUNK, 9 * LIVE_CHUNK))
        assertNull(mic.poll())
    }

    @Test fun uninterruptedInputIsCutAtFifteenSecondsAndCannotAccumulate() {
        val mic = LiveUtterances()
        val chunk = pcm(2_000)
        repeat(50 * 15 * 3) { mic.accept(chunk) }
        repeat(2) { assertEquals(15 * LIVE_SAMPLE_RATE * 2, checkNotNull(mic.poll()).size) }
        assertNull(mic.poll())
    }

    @Test fun speechOutputDiscardsPartialCommandsAndMicOffDiscardsQueuedOnes() {
        val mic = LiveUtterances()
        repeat(15) { mic.accept(pcm(2_000)) }
        mic.discardPartial()
        repeat(40) { mic.accept(pcm(0)) }
        assertNull(mic.poll())
        repeat(15) { mic.accept(pcm(2_000)) }
        repeat(40) { mic.accept(pcm(0)) }
        mic.clear()
        assertNull(mic.poll())
        assertFalse(mic.hearing)
    }

    @Test fun synthesizedRepliesAndPhoneSpeakerEchoCannotBecomeCommands() {
        val gate = LiveMicGate()
        val loud = pcm(4_000)
        val quiet = pcm(0)
        repeat(12) { gate.accept(loud, 20L * it) }
        assertTrue(gate.utterances.hearing)
        gate.speech(true, 250)
        repeat(50) { gate.accept(loud, 250 + 20L * it) }
        gate.speech(false, 1_250)
        repeat(30) { gate.accept(loud, 1_250 + 20L * it) }
        repeat(32) { gate.accept(quiet, 1_900 + 20L * it) }
        assertNull(gate.utterances.poll())
        gate.speaker(2_600)
        repeat(21) { gate.accept(loud, 2_600 + 20L * it) }
        repeat(32) { gate.accept(quiet, 3_100 + 20L * it) }
        assertNull(gate.utterances.poll())
        repeat(12) { gate.accept(loud, 3_800 + 20L * it) }
        repeat(32) { gate.accept(quiet, 4_050 + 20L * it) }
        assertNotNull(gate.utterances.poll())
    }

    @Test fun playbackRetainsOnlyEightSecondsInOrderAndClearsOnInterruption() {
        val phone = LivePlayback()
        assertNull(phone.snapshot(0))
        repeat(400) { phone.accept(pcm(0), 20L * it, 0) }
        assertArrayEquals(ByteArray(8 * LIVE_SAMPLE_RATE * 2), phone.snapshot(8_000))
        repeat(500) { phone.accept(pcm(it), 8_000 + 20L * it, it) }
        val clip = checkNotNull(phone.snapshot(18_000))
        assertEquals(8 * LIVE_SAMPLE_RATE * 2, clip.size)
        assertArrayEquals(pcm(100), clip.copyOf(LIVE_CHUNK))
        assertArrayEquals(pcm(499), clip.copyOfRange(clip.size - LIVE_CHUNK, clip.size))
        assertNull(phone.snapshot(20_000))
        phone.accept(pcm(99), 20_000, 99)
        assertArrayEquals(pcm(99), phone.snapshot(20_000))
        phone.clear()
        assertNull(phone.snapshot(20_000))
    }

    private fun picture(source: String, second: Int, brightness: Int) = LiveFrame(
        source, second * 1_000L, 960, 540, byteArrayOf(-1, -40), IntArray(4) { brightness },
    )

    @Test fun latestPerCameraPlusAMeaningfulScreenChangeWinsOverRepeatedImages() {
        val frames = LiveFrames()
        for (i in 0..30) {
            frames.add(picture("screen", i, if (i == 19) 220 else 5))
            frames.add(picture("back", i, i % 3))
            frames.add(picture("front", i, 100))
        }
        val picked = frames.select(30_300, liveSources)
        assertEquals(4, picked.size)
        assertEquals(19_000, picked.first().at)
        assertEquals(setOf("screen", "back", "front"), picked.drop(1).map { it.source }.toSet())
        assertEquals(listOf(11_300L, 300L, 300L, 300L), picked.map { it.payload(30_300)["ageMs"] })
        assertEquals(1, frames.select(30_300, setOf("back")).size)
        frames.trim(30_301, "screen")
        assertFalse(frames.select(30_302, liveSources).any { it.source == "screen" })
        assertTrue(frames.select(60_001, liveSources).isEmpty())
    }

    @Test fun paddingAfterTheLastScreenRowCanBeAbsent() {
        val plane = java.nio.ByteBuffer.wrap(byteArrayOf(
            1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 0, 0, 9, 10, 11, 12, 13, 14, 15, 16,
        ))
        val packed = livePixelRows(plane, 2, 2, 12)
        val pixels = ByteArray(16)
        packed.get(pixels)
        assertArrayEquals(ByteArray(16) { (it + 1).toByte() }, pixels)
    }

    @Test fun oversizedAndTooFrequentPicturesAreNeverReturned() {
        assertEquals(960 to 540, liveSize(1_920, 1_080))
        assertEquals(480 to 960, liveSize(1_440, 2_880))
        assertEquals(640 to 480, liveSize(640, 480))
        val frames = LiveFrames()
        val frame = picture("screen", 1, 10)
        frames.add(frame.copy(width = 961))
        frames.add(frame.copy(jpeg = ByteArray(180 * 1024 + 1)))
        assertTrue(frames.select(1_000, liveSources).isEmpty())
        frames.add(frame)
        frames.add(frame.copy(at = 1_100, luma = IntArray(4) { 255 }))
        val selected = frames.select(1_100, liveSources).single()
        assertEquals(frame, selected)
        assertNotNull(selected.payload(1_100)["jpeg"])
    }
}
