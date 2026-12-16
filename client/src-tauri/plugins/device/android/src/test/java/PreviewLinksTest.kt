// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PreviewLinksTest {
    private val outside = "https://example.org/guide?q=preview#links"

    @Test
    fun userCanFollowOrdinaryWebLinks() {
        for (url in listOf(outside, "http://example.org/", "https://127.example.org/")) {
            assertEquals(url, outsidePreviewLink(url, true, true, false, "GET"))
        }
    }

    @Test
    fun navigationWithoutAnExplicitTopLevelTapDoesNotLaunchBrowser() {
        assertNull(outsidePreviewLink(outside, true, false, false, "GET"))
        assertNull(outsidePreviewLink(outside, true, true, true, "GET"))
        assertNull(outsidePreviewLink(outside, false, true, false, "GET"))
        assertNull(outsidePreviewLink(outside, true, true, false, "POST"))
    }

    @Test
    fun credentialsLocalAddressesAndNonWebLinksStayPrivate() {
        for (url in listOf(
            "http://preview-000.localhost:8123/bootstrap?secret=not-for-the-browser",
            "http://LOCALHOST.:8123/", "http://127.0.0.2:8123/", "http://[::1]:8123/",
            "http://[::ffff:127.0.0.1]:8123/", "https://user:password@example.org/",
            "https:example.org/", "https://", "intent://example.org/", "mailto:test@example.org",
        )) {
            assertNull(url, outsidePreviewLink(url, true, true, false, "GET"))
        }
    }
}
