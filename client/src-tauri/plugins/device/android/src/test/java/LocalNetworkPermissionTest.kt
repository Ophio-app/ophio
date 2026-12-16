// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import org.junit.Assert.assertEquals
import org.junit.Test

class LocalNetworkPermissionTest {
    @Test fun onlyACurrentGrantCountsAsGranted() {
        assertEquals("granted", localNetworkRequestResult(true, true, false, false))
        assertEquals("not_shown", localNetworkRequestResult(false, true, true, false))
    }

    @Test fun firstAndFinalRecordedRefusalsCountAsDenied() {
        assertEquals("denied", localNetworkRequestResult(false, false, false, true))
        assertEquals("denied", localNetworkRequestResult(false, false, true, false))
    }

    @Test fun cancellationAndImmediateRefusalWithoutAChangeAreNotDenials() {
        assertEquals("not_shown", localNetworkRequestResult(false, null, false, false))
        assertEquals("not_shown", localNetworkRequestResult(false, null, true, false))
        assertEquals("not_shown", localNetworkRequestResult(false, false, false, false))
        assertEquals("not_shown", localNetworkRequestResult(false, false, true, true))
    }
}
