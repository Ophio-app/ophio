// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class FeedbackMicrophoneTest {
    @Test fun aLiveMicrophoneStartCannotQueueDuringVideoNarration() {
        val microphone = Microphone()
        assertTrue(microphone.reserveForCapture())
        assertFalse(microphone.reserveForCapture())
        assertNull(microphone.prepare())
        microphone.releaseCapture()
        assertNotNull(microphone.prepare())
    }
}
