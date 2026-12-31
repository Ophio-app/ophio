// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import java.io.ByteArrayOutputStream
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.util.concurrent.CopyOnWriteArrayList
import java.util.zip.GZIPOutputStream
import kotlin.concurrent.thread
import org.junit.After
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class PreviewFetchTest {
    private val server = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
    private val requests = CopyOnWriteArrayList<List<String>>()
    private val origin = "http://preview-${"0a".repeat(24)}.localhost:${server.localPort}"
    private val file = ByteArray(700_000) { (it * 31 % 251).toByte() }

    private fun answers(vararg answers: ByteArray) {
        thread(isDaemon = true) {
            for (answer in answers) runCatching {
                server.accept().use { socket ->
                    val reader = socket.getInputStream().bufferedReader(Charsets.ISO_8859_1)
                    requests += generateSequence { reader.readLine()?.ifEmpty { null } }.toList()
                    socket.getOutputStream().write(answer)
                    socket.getOutputStream().flush()
                }
            }
        }
    }

    private fun answer(head: String, body: ByteArray = ByteArray(0)) =
        (head.replace("\n", "\r\n") + "\r\n\r\n").toByteArray(Charsets.ISO_8859_1) + body

    private fun fetch(cookies: String? = "preview_1_a=b") = PreviewFetch(server.localPort, origin, "Check/1.0") { cookies }

    @After
    fun close() = server.close()

    @Test
    fun asksThePreviewItselfWithItsCookieAndReadsTheWholeFile() {
        answers(answer("HTTP/1.1 200 OK\nContent-Type: application/zip; x=y\nContent-Disposition: attachment; filename=a.zip\nContent-Length: ${file.size}", file))
        val incoming = fetch().open("$origin/files/a%20b.zip?v=2#part")
        assertEquals(file.size.toLong(), incoming.size)
        assertEquals("application/zip", incoming.mime)
        assertEquals("attachment; filename=a.zip", incoming.disposition)
        assertArrayEquals(file, incoming.body.readBytes())
        val sent = requests.single()
        assertEquals("GET /files/a%20b.zip?v=2 HTTP/1.1", sent[0])
        assertTrue("Host: ${origin.removePrefix("http://")}" in sent)
        assertTrue("Cookie: preview_1_a=b" in sent && "Accept-Encoding: identity" in sent)
    }

    @Test
    fun readsAFileWhoseSizeIsNotSaid() {
        val chunks = ByteArrayOutputStream()
        for (part in file.toList().chunked(65_537).map { it.toByteArray() }) {
            chunks.write("${Integer.toHexString(part.size)};note=1\r\n".toByteArray())
            chunks.write(part)
            chunks.write("\r\n".toByteArray())
        }
        chunks.write("0\r\n\r\n".toByteArray())
        val packed = ByteArrayOutputStream().also { out -> GZIPOutputStream(out).use { it.write(file) } }.toByteArray()
        answers(
            answer("HTTP/1.1 200 OK\nTransfer-Encoding: chunked", chunks.toByteArray()),
            answer("HTTP/1.0 200 OK", file),
            answer("HTTP/1.1 200 OK\nContent-Encoding: gzip\nContent-Length: ${packed.size}", packed),
        )
        repeat(3) {
            val incoming = fetch(null).open("$origin/a")
            assertNull(incoming.size)
            assertArrayEquals(file, incoming.body.readBytes())
        }
        assertTrue(requests.none { sent -> sent.any { it.startsWith("Cookie") } })
    }

    @Test
    fun aFileCutShortIsNeverTakenForAWholeOne() {
        answers(
            answer("HTTP/1.1 200 OK\nContent-Length: ${file.size}", file.copyOf(1000)),
            answer("HTTP/1.1 200 OK\nTransfer-Encoding: chunked", "ffff\r\nonly this".toByteArray()),
            answer("HTTP/1.1 200 OK\nTransfer-Encoding: chunked", "4\r\nfour\r\n".toByteArray()),
        )
        repeat(3) { assertThrows(IOException::class.java) { fetch().open("$origin/a").body.readBytes() } }
    }

    @Test
    fun followsRedirectsInsideThePreviewAndNoFurther() {
        answers(
            answer("HTTP/1.1 302 Found\nLocation: ../b/c?x=1\nContent-Length: 0"),
            answer("HTTP/1.1 307 Moved\nLocation: $origin/d\nContent-Length: 0"),
            answer("HTTP/1.1 200 OK\nContent-Length: 2", "ok".toByteArray()),
        )
        assertEquals("ok", fetch().open("$origin/a/z").body.readBytes().toString(Charsets.UTF_8))
        assertEquals(listOf("GET /a/z HTTP/1.1", "GET /b/c?x=1 HTTP/1.1", "GET /d HTTP/1.1"), requests.map { it[0] })
        for ((location, asked) in listOf(
            "/files/Puppy Puller.apk" to "/files/Puppy%20Puller.apk",
            "caf\u00c3\u00a9.txt?q=a b" to "/a/caf%C3%A9.txt?q=a%20b",
            origin to "/",
            "$origin?v=2" to "/?v=2",
            "../../x/./y/.." to "/x/",
            "?v=3" to "/a/z?v=3",
        )) {
            requests.clear()
            answers(answer("HTTP/1.1 302 Found\nLocation: $location\nContent-Length: 0"), answer("HTTP/1.1 200 OK\nContent-Length: 2", "ok".toByteArray()))
            assertEquals("ok", fetch().open("$origin/a/z").body.readBytes().toString(Charsets.UTF_8))
            assertEquals("GET $asked HTTP/1.1", requests.last()[0])
        }
        for (away in listOf("https://example.org/x", "//example.org/x", "http://127.0.0.1:1/x", "$origin.example.org/", "file:///data/x")) {
            requests.clear()
            answers(answer("HTTP/1.1 302 Found\nLocation: $away\nContent-Length: 0"))
            val refused = assertThrows(DownloadFailure::class.java) { fetch().open("$origin/a") }
            assertEquals(PreviewFetch.OUTSIDE, refused.message)
            assertEquals(1, requests.size)
        }
        assertThrows(DownloadFailure::class.java) { fetch().open("http://example.org/a") }
        assertThrows(DownloadFailure::class.java) { fetch().open("$origin/a\r\nX: y") }
    }

    @Test
    fun saysWhyThereIsNoFile() {
        answers(answer("HTTP/1.1 404 Not Found"), answer("HTTP/1.1 502 Bad Gateway"), answer("HTTP/1.1 100 Continue\n\nHTTP/1.1 500 Oops"))
        val said = List(3) { assertThrows(DownloadFailure::class.java) { fetch().open("$origin/a") }.message.orEmpty() }
        assertTrue(said.toString(), "doesn’t have this file" in said[0] && "couldn’t send it" in said[1] && "(500)" in said[2])
    }

    private fun name(disposition: String? = null, linked: String? = null, url: String = "$origin/x", mime: String? = null) =
        downloadName(disposition, linked, url, mime) { if (it == "text/csv") "csv" else null }

    @Test
    fun namesAFileAsItsServerThenItsLinkThenItsAddressDoes() {
        assertEquals("game v2.apk", name("attachment; filename=\"game v2.apk\"", "other.apk"))
        assertEquals("naïve €.txt", name("attachment; filename=\"plain.txt\"; filename*=UTF-8''na%C3%AFve%20%E2%82%AC.txt"))
        assertEquals("naïve.txt", name("attachment; filename=\"na\u00c3\u00afve.txt\""))
        assertEquals("a;b\"c.txt".replace('"', '_'), name("attachment; filename=\"a;b\\\"c.txt\""))
        assertEquals("puppy.apk", name("attachment", "puppy.apk"))
        assertEquals("été.pdf", name(url = "$origin/files/%C3%A9t%C3%A9.pdf?token=1#p"))
        assertEquals("export.csv", name(url = "$origin/export", mime = "text/csv"))
        assertEquals("download.csv", name(url = "blob:$origin/0f3e", mime = "text/csv"))
        assertEquals("download", name(url = "data:,hello/world.exe"))
    }

    @Test
    fun aNameIsOnlyEverAName() {
        assertEquals("passwd", name("attachment; filename=\"../../etc/passwd\""))
        assertEquals("evil.sh", name(linked = "..\\..\\evil.sh"))
        assertEquals("bashrc", name(linked = ".bashrc"))
        assertEquals("photogpj.exe", name(linked = "photo\u202egpj.exe\u0000\n"))
        assertEquals("a_b_.txt", name(linked = "a:b?.txt"))
        assertEquals("x", name(linked = "../.."))
        val long = name(linked = "é".repeat(400) + ".tar.gz")
        assertTrue(long, long.endsWith(".gz") && long.toByteArray().size <= 200)
        val faces = name(linked = "😀".repeat(200) + ".png")
        assertTrue(faces.endsWith(".png") && faces.removeSuffix(".png").codePoints().allMatch { it == 0x1F600 })
    }
}
