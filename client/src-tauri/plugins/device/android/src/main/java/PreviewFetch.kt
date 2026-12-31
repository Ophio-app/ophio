// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.charset.Charset
import java.nio.charset.CodingErrorAction
import java.util.zip.GZIPInputStream

/** Why a file didn't come, in words for the person. */
internal class DownloadFailure(message: String) : IOException(message)

/** Where a file comes from. [open] and the reading after it block; [stop] ends them from any thread. */
internal interface FileSource {
    fun open(url: String): Incoming

    fun stop()
}

/** A file on its way: what is known of it, and its bytes. Reading throws unless all of it comes. */
internal class Incoming(
    val size: Long?,
    val disposition: String?,
    val mime: String?,
    val suggested: String?,
    val body: InputStream,
)

/**
 * Reads one file from a private preview's own address on this phone, as its page would.
 *
 * The address is a name only the web view resolves, and Android's own HTTP client would look
 * it up on the network. So this speaks to the phone's loopback directly, and to nothing else:
 * a redirect that leaves the preview is refused.
 */
internal class PreviewFetch(
    private val port: Int,
    private val origin: String,
    private val userAgent: String?,
    private val cookies: (String) -> String?,
) : FileSource {
    private val authority = origin.removePrefix("http://")

    @Volatile private var socket: Socket? = null
    @Volatile private var stopped = false

    override fun open(url: String): Incoming {
        if (!url.startsWith("$origin/")) throw DownloadFailure(OUTSIDE)
        var target = url.removePrefix(origin).substringBefore('#')
        repeat(MAX_REDIRECTS + 1) {
            val input = ask(target)
            val status = status(input)
            val headers = headers(input)
            val location = headers["location"]
            if (status in REDIRECTS && location != null) {
                close()
                target = follow(target, location) ?: throw DownloadFailure(OUTSIDE)
                return@repeat
            }
            if (status != 200) throw DownloadFailure(refusal(status))
            socket?.soTimeout = STALLED_MS
            return incoming(input, headers)
        }
        throw DownloadFailure("The page’s server kept sending the phone somewhere else.")
    }

    override fun stop() {
        stopped = true
        close()
    }

    private fun close() {
        runCatching { socket?.close() }
    }

    private fun ask(target: String): BufferedInputStream {
        // The browser has already escaped these; anything else could end the request early.
        if (target.any { it.code !in 0x21..0x7e }) throw DownloadFailure(OUTSIDE)
        val opened = Socket()
        socket = opened
        if (stopped) close()
        opened.connect(InetSocketAddress(InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1)), port), 10_000)
        // Some files are made when they are asked for.
        opened.soTimeout = ANSWER_MS
        val request = StringBuilder("GET $target HTTP/1.1\r\nHost: $authority\r\n")
        cookies(origin + target)?.let { request.append("Cookie: ${line(it)}\r\n") }
        userAgent?.let { request.append("User-Agent: ${line(it)}\r\n") }
        request.append("Accept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n")
        opened.getOutputStream().apply {
            write(request.toString().toByteArray(Charsets.ISO_8859_1))
            flush()
        }
        return BufferedInputStream(opened.getInputStream(), 64 * 1024)
    }

    private fun line(value: String) = value.filter { it != '\r' && it != '\n' }

    private fun status(input: InputStream): Int {
        while (true) {
            val code = Regex("HTTP/1\\.[01] ([0-9]{3})(?: .*)?").matchEntire(readLine(input))
                ?.groupValues?.get(1)?.toInt() ?: throw IOException("not an HTTP answer")
            // An interim answer, such as 100 or 103, comes before the real one.
            if (code !in 100..199) return code
            headers(input)
        }
    }

    private fun headers(input: InputStream): Map<String, String> {
        val found = mutableMapOf<String, String>()
        repeat(MAX_HEADERS) {
            val line = readLine(input)
            if (line.isEmpty()) return found
            found.putIfAbsent(line.substringBefore(':').trim().lowercase(), line.substringAfter(':', "").trim())
        }
        throw IOException("too many headers")
    }

    private fun incoming(input: InputStream, headers: Map<String, String>): Incoming {
        val length = headers["content-length"]?.toLongOrNull()?.takeIf { it >= 0 }
        val chunked = headers["transfer-encoding"]?.lowercase()?.endsWith("chunked") == true
        val sent = when {
            chunked -> Chunked(input)
            length != null -> Counted(input, length)
            // Nothing says where it ends but the connection closing.
            else -> input
        }
        val packed = when (headers["content-encoding"]?.lowercase()) {
            null, "", "identity" -> false
            "gzip", "x-gzip" -> true
            else -> throw DownloadFailure("The page’s server sent it in a form this app can’t save.")
        }
        return Incoming(
            size = length.takeIf { !chunked && !packed },
            disposition = headers["content-disposition"],
            mime = headers["content-type"]?.substringBefore(';')?.trim(),
            suggested = null,
            body = if (packed) GZIPInputStream(sent, 64 * 1024) else sent,
        )
    }

    private fun follow(target: String, location: String): String? {
        val path = target.substringBefore('?')
        // Servers write names here as they are; a browser escapes them before asking.
        val next = location.substringBefore('#').map { if (it.code in 0x21..0x7e) "$it" else "%%%02X".format(it.code) }.joinToString("")
        return when {
            next == origin || next.startsWith("$origin/") || next.startsWith("$origin?") -> direct(next.removePrefix(origin))
            next.startsWith("//") || Regex("[A-Za-z][A-Za-z0-9+.-]*:.*").matches(next) -> null
            next.startsWith("/") -> direct(next)
            next.startsWith("?") -> path + next
            else -> direct(path.substringBeforeLast('/') + "/" + next)
        }
    }

    /** The address with its "." and ".." steps taken, as a browser asks for it. */
    private fun direct(address: String): String {
        val path = address.substringBefore('?')
        val steps = path.removePrefix("/").split('/')
        val taken = mutableListOf<String>()
        for ((at, step) in steps.withIndex()) {
            if (step == ".." && taken.isNotEmpty()) taken.removeAt(taken.lastIndex)
            if (step != "." && step != "..") taken += step else if (at == steps.lastIndex) taken += ""
        }
        return "/" + taken.joinToString("/") + address.substring(path.length)
    }

    private class Counted(private val input: InputStream, private var left: Long) : InputStream() {
        override fun read(): Int = ByteArray(1).let { if (read(it, 0, 1) < 0) -1 else it[0].toInt() and 0xff }

        override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
            if (left == 0L) return -1
            val count = input.read(bytes, offset, minOf(length.toLong(), left).toInt())
            if (count < 0) throw EOFException()
            left -= count
            return count
        }
    }

    private class Chunked(private val input: InputStream) : InputStream() {
        private var left = 0L
        private var started = false
        private var ended = false

        override fun read(): Int = ByteArray(1).let { if (read(it, 0, 1) < 0) -1 else it[0].toInt() and 0xff }

        override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
            if (ended) return -1
            if (left == 0L) {
                if (started) readLine(input)
                started = true
                left = readLine(input).substringBefore(';').trim().toLongOrNull(16)?.takeIf { it >= 0 }
                    ?: throw IOException("not a chunk")
                if (left == 0L) {
                    ended = true
                    return -1
                }
            }
            val count = input.read(bytes, offset, minOf(length.toLong(), left).toInt())
            if (count < 0) throw EOFException()
            left -= count
            return count
        }
    }

    companion object {
        private const val ANSWER_MS = 120_000
        private const val STALLED_MS = 60_000
        private const val MAX_REDIRECTS = 5
        private const val MAX_HEADERS = 200
        private const val MAX_LINE = 32 * 1024
        private val REDIRECTS = setOf(301, 302, 303, 307, 308)
        const val OUTSIDE = "It isn’t part of this preview, so it can’t be saved from here."

        private fun refusal(status: Int) = when (status) {
            404, 410 -> "The computer doesn’t have this file."
            401, 403 -> "The computer refused to send it. Close the preview, open it again and try once more."
            502, 503, 504 -> "The computer couldn’t send it. Check that the page still works, then try again."
            else -> "The page’s server answered with an error ($status)."
        }

        private fun readLine(input: InputStream): String {
            val line = ByteArrayOutputStream()
            while (true) {
                when (val byte = input.read()) {
                    -1 -> throw EOFException()
                    '\n'.code -> return line.toString("ISO-8859-1").removeSuffix("\r")
                    else -> line.write(byte)
                }
                if (line.size() > MAX_LINE) throw IOException("line too long")
            }
        }
    }
}

/**
 * What to call a file: the server's name for it, else the link's, else its address's last part.
 * Only a name comes back, never a path, and never one that reads as something it isn't.
 */
internal fun downloadName(
    disposition: String?,
    suggested: String?,
    url: String,
    mime: String?,
    extension: (String) -> String?,
): String {
    val address = if (url.startsWith("http")) url.substringBefore('#').substringBefore('?').substringAfterLast('/') else ""
    val name = sequenceOf(disposition?.let(::dispositionName), suggested, percent(address, Charsets.UTF_8))
        .mapNotNull { it?.let(::cleanName) }
        .firstOrNull() ?: "download"
    if (Regex(".+\\.[A-Za-z0-9]{1,10}").matches(name)) return name
    return mime?.let(extension)?.let { "$name.$it" } ?: name
}

/** The name in a Content-Disposition header, with its written-out form first. */
internal fun dispositionName(header: String): String? {
    val parts = mutableMapOf<String, String>()
    for (part in Regex("([A-Za-z*]+)\\s*=\\s*(\"(?:[^\"\\\\]|\\\\.)*\"|[^;]*)").findAll(header)) {
        parts.putIfAbsent(part.groupValues[1].lowercase(), part.groupValues[2].trim())
    }
    parts["filename*"]?.trim('"')?.split('\'', limit = 3)?.takeIf { it.size == 3 }?.let { (charset, _, value) ->
        val found = runCatching { Charset.forName(charset) }.getOrNull()?.let { percent(value, it) }
        if (!found.isNullOrBlank()) return found
    }
    val plain = parts["filename"] ?: return null
    val name = if (plain.startsWith('"')) plain.removeSurrounding("\"").replace(Regex("\\\\(.)"), "$1") else plain
    // Headers carry bytes; most servers mean UTF-8 by the ones past ASCII.
    if (name.all { it.code < 0x80 } || name.any { it.code > 0xff }) return name
    return decode(name.toByteArray(Charsets.ISO_8859_1), Charsets.UTF_8) ?: name
}

private fun percent(value: String, charset: Charset): String? {
    val bytes = ByteArrayOutputStream()
    var at = 0
    while (at < value.length) {
        val code = if (value[at] == '%' && at + 2 < value.length) value.substring(at + 1, at + 3).toIntOrNull(16) else null
        if (code != null) {
            bytes.write(code)
            at += 3
        } else {
            bytes.write(value[at].toString().toByteArray(charset))
            at += 1
        }
    }
    return decode(bytes.toByteArray(), charset)
}

private fun decode(bytes: ByteArray, charset: Charset): String? = runCatching {
    charset.newDecoder().onMalformedInput(CodingErrorAction.REPORT).onUnmappableCharacter(CodingErrorAction.REPORT)
        .decode(ByteBuffer.wrap(bytes)).toString()
}.getOrNull()

private fun cleanName(raw: String): String? {
    val name = raw.substringAfterLast('/').substringAfterLast('\\')
        // Control characters, and marks that make "gpj.exe" read as "exe.jpg".
        .filterNot { it.isISOControl() || it.code in 0x200b..0x200f || it.code in 0x2028..0x202e || it.code in 0x2060..0x2069 || it.code == 0xfeff }
        .replace(Regex("[:*?\"<>|]"), "_")
        .trim().trimStart('.').trimEnd('.', ' ').trim()
    if (name.isEmpty()) return null
    val dot = name.lastIndexOf('.')
    val end = if (dot > 0 && name.length - dot <= 16) name.substring(dot) else ""
    var stem = name.removeSuffix(end)
    // File systems count bytes, and Android adds " (1)" to a name already there.
    while ((stem + end).toByteArray().size > 200) stem = stem.dropLast(if (stem.last().isLowSurrogate()) 2 else 1)
    return stem.trimEnd() + end
}
