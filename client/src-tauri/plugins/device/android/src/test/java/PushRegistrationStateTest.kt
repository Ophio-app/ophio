// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PushRegistrationStateTest {
    @Test
    fun endpointResultSurvivesStorage() {
        val url = "https://push.example/subscription?x=\"quoted\""
        val result = PushRegistrationState.registering("fixture-vapid")
            .endpoint(url, "fixture-key", "fixture-auth", temporary = true)
        val saved = PushRegistrationState.read(result.saved())!!
        val json = JSONObject(saved.registration()!!)
        assertEquals(setOf("endpoint", "key", "auth", "vapid", "temporary"), json.keys().asSequence().toSet())
        assertEquals(url, json.getString("endpoint"))
        assertEquals("fixture-key", json.getString("key"))
        assertEquals("fixture-auth", json.getString("auth"))
        assertEquals("fixture-vapid", json.getString("vapid"))
        assertEquals(true, json.getBoolean("temporary"))
    }

    @Test
    fun failureResultDoesNotExposeAnOldEndpoint() {
        val prior = PushRegistrationState.registering("fixture-vapid")
            .endpoint("https://push.example/subscription", "fixture-key", "fixture-auth", temporary = false)
        val saved = PushRegistrationState.read(prior.failed("network").saved())!!
        val json = JSONObject(saved.registration()!!)
        assertEquals(setOf("failed", "vapid"), json.keys().asSequence().toSet())
        assertEquals("network", json.getString("failed"))
        assertEquals("fixture-vapid", json.getString("vapid"))
    }

    @Test
    fun absentAndInFlightRegistrationsHaveNoResult() {
        val inFlight = PushRegistrationState.read(PushRegistrationState.registering("fixture-vapid").saved())!!
        assertEquals("fixture-vapid", inFlight.vapid)
        assertNull(inFlight.registration())
        assertNull(PushRegistrationState.read(null))
        assertNull(PushRegistrationState.read("{}"))
    }

    @Test
    fun distributorIsOnlyChosenWhenSavedOrUnambiguous() {
        val first = "example.first"
        val second = "example.second"
        assertNull(choosePushDistributor(null, emptyList()))
        assertNull(choosePushDistributor(null, listOf(first, second)))
        assertEquals(first, choosePushDistributor(null, listOf(first)))
        assertEquals(second, choosePushDistributor(second, listOf(first, second)))
        assertEquals(first, choosePushDistributor(second, listOf(first)))
        assertNull(choosePushDistributor(second, emptyList()))
    }
}
