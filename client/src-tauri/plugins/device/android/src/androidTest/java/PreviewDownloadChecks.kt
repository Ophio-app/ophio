// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Instrumentation
import android.app.UiAutomation
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.Rect
import android.net.Uri
import android.os.Bundle
import android.provider.MediaStore
import android.view.inspector.WindowInspector
import android.webkit.WebView
import android.widget.TextView
import androidx.core.view.allViews
import app.ophio.device.PreviewChecks.click
import app.ophio.device.PreviewChecks.find
import app.ophio.device.PreviewChecks.previewHost
import app.ophio.device.PreviewChecks.save
import app.ophio.device.PreviewChecks.tap
import app.ophio.device.PreviewChecks.tapAt
import app.ophio.device.PreviewChecks.until
import app.tauri.plugin.Invoke
import com.fasterxml.jackson.databind.ObjectMapper
import java.io.File
import java.io.IOException
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread
import org.json.JSONArray
import org.json.JSONObject

/**
 * Taps the kinds of download button real pages have, in the real preview over the app's own
 * network policy, and reads what landed in the phone's Downloads. The server behaves as the
 * phone's relay does: nothing without the preview's cookie, and the same page policy.
 */
internal object PreviewDownloadChecks {
    private const val TAG = "ophio-check"
    private val app = ByteArray(6_000_000) { (it * 31 % 251).toByte() }
    private val notes = "Notes, with an é.\n".toByteArray()

    private const val PAGE = """<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<style>body{margin:12px;font:17px sans-serif}a,button{display:inline-block;margin:5px;padding:12px;border:1px solid #888;background:#eee;color:#111;font:inherit;text-decoration:none}</style>
<h2>Puppy Puller</h2>
<a href="/app">Get the app</a>
<a href="/notes" download="ophio-check notes.txt">Linked notes</a>
<a href="/moved">Moved file</a>
<a href="/gone">Broken file</a>
<a href="/gone" download="ophio-check gone.bin">Missing file</a>
<a href="/slow">Slow file</a>
<a download="ophio-check table.csv" href="data:text/csv;charset=utf-8,a%2Cb%0A1%2C%C3%A9">Data table</a>
<button id="blob">Page export</button>
<button id="saver">Library export</button>
<button id="canvas">Late drawing</button>
<button id="pair">Two files</button>
<button id="quick">Eager page</button>
<form method="post" action="/made" style="display:inline"><input type="hidden" name="which" value="blue"><button>Form export</button></form>
<script>
const big = () => { const b = new Uint8Array(1500000); for (let i = 0; i < b.length; i++) b[i] = i * 7 % 253; return new Blob([b], {type: 'application/zip'}) };
blob.onclick = () => { const a = document.createElement('a'); a.href = URL.createObjectURL(big()); a.download = 'ophio-check export.zip'; a.click(); URL.revokeObjectURL(a.href) };
saver.onclick = () => { const a = document.createElement('a'); a.rel = 'noopener'; a.download = 'ophio-check saver.zip'; a.href = URL.createObjectURL(big());
  setTimeout(() => URL.revokeObjectURL(a.href), 40000); setTimeout(() => a.dispatchEvent(new MouseEvent('click')), 0) };
canvas.onclick = () => { const a = document.body.appendChild(document.createElement('a')); a.onclick = () => { a.href = 'data:image/png;base64,iVBORw0KGgo='; a.download = 'ophio-check late.png' }; a.click(); a.remove() };
pair.onclick = () => { const a = document.createElement('a'); for (const n of ['one', 'two']) { a.href = URL.createObjectURL(new Blob([n + '!'], {type: 'text/plain'})); a.download = 'ophio-check ' + n + '.txt'; a.click(); URL.revokeObjectURL(a.href) } };
const own = (n) => { const a = document.createElement('a'); a.href = 'data:text/plain,' + n; a.download = 'ophio-check ' + n + '.txt'; a.click() };
quick.ontouchstart = () => { own('first'); setTimeout(() => own('second'), 1500) };
</script>"""

    fun run(i: Instrumentation): String {
        val server = ServerSocket(0, 16, InetAddress.getByName("127.0.0.1"))
        val cookie = "preview_${server.localPort}_check"
        val asked = CopyOnWriteArrayList<String>()
        thread(isDaemon = true) {
            while (!server.isClosed) {
                val socket = runCatching { server.accept() }.getOrNull() ?: break
                thread(isDaemon = true) { try { socket.use { serve(it, cookie, asked) } } catch (_: IOException) { /* closed by the phone */ } }
            }
        }
        forget(i)
        try {
            return taps(i, server.localPort, asked)
        } finally {
            server.close()
            forget(i)
        }
    }

    private fun taps(i: Instrumentation, port: Int, asked: List<String>): String {
        val a = i.uiAutomation
        val host = i.startActivitySync(Intent(i.targetContext, PreviewHost::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        val files = Downloads(host)
        val browser = PreviewBrowser(files) { host }
        val answer = AtomicReference<String?>(null)
        fun open() {
            answer.set(null)
            val args = JSONObject().put("url", "http://${previewHost()}:$port/").put("id", "check-downloads")
                .put("profileId", "check").put("previewId", "check").toString()
            browser.show(Invoke(1, "previewShow", 1, 2, { _, data -> answer.set(data) }, args, ObjectMapper()))
            until("page shown") { place(i, "Late drawing") != null && find(a, "Private preview") != null }
        }
        fun done(name: String, bytes: ByteArray, type: String) {
            until("$name saved") { find(a, "$name saved") != null }
            check(find(a, "In Downloads") != null && find(a, "Open") != null) { "$name: no way to open it" }
            val (uri, stored) = row(i, name) ?: error("$name isn’t in Downloads")
            check(stored == type) { "$name was stored as $stored" }
            val read = host.contentResolver.openInputStream(uri)!!.use { it.readBytes() }
            check(read.contentEquals(bytes)) { "$name: ${read.size} bytes, not the ${bytes.size} sent" }
            check(find(a, "Private preview") != null) { "$name: the page looks as if it never opened" }
        }
        fun shot(name: String) = save(
            a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false),
            File(i.targetContext.getExternalFilesDir(null)!!, "download-$name.png"),
        )
        try {
            open()
            // The page starts one itself, before anyone has touched it.
            script(i, "location.href = '/notes?own'")
            until("asked about the page's own download") { find(a, "This page wants to download notes") != null }
            shot("asks")
            tap(a, "Don’t download")
            until("refused") { find(a, "This page wants") == null }
            check(row(i, "notes") == null) { "saved without being asked for" }

            press(i, "Get the app")
            until("progress") { find(a, "Downloading $TAG puppy.apk") != null && find(a, " of 6") != null }
            shot("running")
            press(i, "Page export")
            until("one at a time") { find(a, "One download at a time. $TAG puppy.apk is still downloading.") != null }
            done("$TAG puppy.apk", app, "application/vnd.android.package-archive")
            shot("saved")
            press(i, "Get the app")
            done("$TAG puppy (1).apk", app, "application/vnd.android.package-archive")

            press(i, "Linked notes")
            done("$TAG notes.txt", notes, "text/plain")
            press(i, "Moved file")
            done("$TAG moved.txt", notes, "text/plain")
            val export = ByteArray(1_500_000) { (it * 7L % 253).toByte() }
            press(i, "Page export")
            done("$TAG export.zip", export, "application/zip")
            press(i, "Library export")
            done("$TAG saver.zip", export, "application/zip")
            press(i, "Data table")
            done("$TAG table.csv", "a,b\n1,é".toByteArray(), "text/comma-separated-values")
            press(i, "Late drawing")
            done("$TAG late.png", byteArrayOf(0x89.toByte(), 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a), "image/png")

            // Two files from one tap: the first comes, and the second waits to be asked about.
            press(i, "Two files")
            until("second file asked about") { find(a, "This page wants to download another file") != null }
            check(find(a, "$TAG one.txt is saved in Downloads.") != null) { "the first file isn’t said to be saved" }
            shot("second")
            check(text(i, "$TAG one.txt") == "one!") { "the first file has the wrong contents" }
            check(row(i, "$TAG two.txt") == null) { "the second was saved without asking" }
            check(whole(i, "This page wants to download another file")) { "the question is cut off" }
            tapButton(a, "Download")
            done("$TAG two.txt", "two!".toByteArray(), "text/plain")

            // A finger that lands starts one, and lifting it doesn't allow another.
            press(i, "Eager page")
            done("$TAG first.txt", "first".toByteArray(), "text/plain")
            until("the page's own second one asked about") { find(a, "This page wants to download a file it made") != null }
            tap(a, "Don’t download")
            until("refused that too") { find(a, "This page wants") == null }
            check(row(i, "$TAG second.txt") == null) { "one touch saved two files" }

            // The web view gives only the address, and asking that again brings something else.
            press(i, "Form export")
            until("a form's file explained") { find(a, "Couldn’t download") != null && find(a, "from a form") != null }
            shot("form")
            check(asked.count { it == "/made" } == 1) { "the form's address was asked again" }
            tap(a, "OK")
            until("explained and gone") { find(a, "Couldn’t download") == null }
            check(row(i, "made") == null) { "something was saved for the form" }

            press(i, "Missing file")
            until("missing file explained") { find(a, "Couldn’t download $TAG gone.bin") != null && find(a, "doesn’t have this file") != null }
            shot("missing")
            val before = asked.count { it == "/gone" }
            tapButton(a, "Try again")
            until("tried again") { asked.count { it == "/gone" } > before && find(a, "Couldn’t download") != null }
            tap(a, "Dismiss")
            until("dismissed") { find(a, "Couldn’t download") == null }

            press(i, "Slow file")
            until("slow file coming") { find(a, "Downloading $TAG slow.bin") != null && find(a, " so far") != null }
            tap(a, "Cancel")
            until("canceled") { find(a, "Downloading") == null }
            until("nothing left of it") { row(i, "slow", pending = true) == null }

            press(i, "Slow file")
            until("slow file coming again") { find(a, "Downloading $TAG slow.bin") != null }
            click(find(a, "Close preview")!!)
            until("asked before stopping") { find(a, "Stop this download?") != null }
            Thread.sleep(500)
            shot("closing")
            click(find(a, "Keep downloading")!!)
            until("still going") { find(a, "Downloading $TAG slow.bin") != null }
            check(answer.get() == null) { "closed anyway" }
            a.performGlobalAction(android.accessibilityservice.AccessibilityService.GLOBAL_ACTION_BACK)
            until("Back asks too") { find(a, "Stop this download?") != null }
            click(find(a, "Close and stop")!!)
            until("closed") { answer.get() != null }
            until("nothing left after closing") { row(i, "slow", pending = true) == null }

            open()
            press(i, "Slow file")
            until("slow file coming a third time") { find(a, "Downloading $TAG slow.bin") != null }
            browser.close("check-downloads")
            until("closed by the app") { answer.get() != null }
            until("nothing left after the app closed it") { row(i, "slow", pending = true) == null }
            return "app file, linked name, redirect, page-made files, data address and late link saved whole; " +
                "a missing file explained, two files from one tap kept apart, a form's file refused, a page's own download asked about, canceled and closed ones left nothing"
        } finally {
            browser.close()
            host.finish()
        }
    }

    private fun page(): WebView = WindowInspector.getGlobalWindowViews().flatMap { it.allViews }.filterIsInstance<WebView>().single()

    private fun script(i: Instrumentation, code: String) = i.runOnMainSync { page().evaluateJavascript(code, null) }

    /** Where a button on the page is on the screen. A page's own text can't be found by accessibility search. */
    private fun place(i: Instrumentation, label: String): Pair<Float, Float>? {
        val said = CompletableFuture<String?>()
        i.runOnMainSync {
            val web = page()
            val corner = IntArray(2).also(web::getLocationOnScreen)
            web.evaluateJavascript(
                "(() => { const e = [...document.querySelectorAll('a,button')].find(e => e.textContent === ${JSONObject.quote(label)}); if (!e) return null; " +
                    "const r = e.getBoundingClientRect(); return [(r.left + r.width / 2) / innerWidth, (r.top + r.height / 2) / innerHeight] })()",
            ) { said.complete(if (it == null || it == "null") null else JSONArray(it).run { "${corner[0] + getDouble(0) * web.width} ${corner[1] + getDouble(1) * web.height}" }) }
        }
        val (x, y) = (said.get(10, TimeUnit.SECONDS) ?: return null).split(' ')
        return x.toFloat() to y.toFloat()
    }

    /** Finding by text also finds the words around a button that repeat its label. */
    private fun tapButton(a: UiAutomation, label: String) {
        val bounds = Rect()
        until("button $label") {
            a.rootInActiveWindow?.findAccessibilityNodeInfosByText(label)
                ?.firstOrNull { it.text?.toString() == label && it.isClickable }?.getBoundsInScreen(bounds) != null && !bounds.isEmpty
        }
        tapAt(a, bounds.exactCenterX(), bounds.exactCenterY(), label)
    }

    /** Whether every line of the words that read [text] has room on the screen. */
    private fun whole(i: Instrumentation, text: String): Boolean {
        var fits = false
        i.runOnMainSync {
            val line = page().rootView.allViews.filterIsInstance<TextView>().first { it.text.toString() == text && it.isShown }
            fits = line.layout.run { getEllipsisCount(lineCount - 1) == 0 && height <= line.height }
        }
        return fits
    }

    private fun press(i: Instrumentation, label: String) {
        // A notice above the page comes and goes. Aim once the page is still.
        var at = place(i, label)
        while (true) {
            Thread.sleep(200)
            val now = place(i, label)
            if (now == at) break
            at = now
        }
        val (x, y) = at ?: error("no $label on the page")
        tapAt(i.uiAutomation, x, y, label)
    }

    private fun serve(socket: Socket, cookie: String, asked: MutableList<String>) {
        val reader = socket.getInputStream().bufferedReader()
        val (method, address) = reader.readLine()?.split(' ')?.takeIf { it.size > 1 } ?: return
        val path = address.substringBefore('?')
        val headers = generateSequence { reader.readLine()?.ifEmpty { null } }.toList()
        val length = headers.firstOrNull { it.startsWith("Content-Length:", true) }?.substringAfter(':')?.trim()?.toInt() ?: 0
        val sent = String(CharArray(length) { reader.read().toChar() })
        asked += path
        val out = socket.getOutputStream()
        fun head(status: String, vararg lines: String) = out.write(
            ("HTTP/1.1 $status\r\n" + lines.joinToString("") { "$it\r\n" } + "Cache-Control: no-store\r\nConnection: close\r\n\r\n").toByteArray()
        )
        fun attached(name: String) = "Content-Disposition: attachment; filename=\"$name\""
        val plain = "Content-Type: application/octet-stream"
        if (path != "/" && headers.none { it.startsWith("Cookie:") && "$cookie=secret" in it }) return head("403 Forbidden", "Content-Length: 0")
        when (path) {
            "/" -> {
                val page = PAGE.toByteArray()
                head(
                    "200 OK", "Content-Type: text/html; charset=utf-8", "Content-Length: ${page.size}",
                    "Set-Cookie: $cookie=secret; HttpOnly; SameSite=Strict; Path=/; Secure",
                    "Content-Security-Policy: default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; " +
                        "style-src 'self' 'unsafe-inline'; connect-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'",
                )
                out.write(page)
            }
            "/app" -> {
                head("200 OK", plain, attached("$TAG puppy.apk"), "Content-Length: ${app.size}")
                for (part in 0 until 30) {
                    out.write(app, part * 200_000, 200_000)
                    Thread.sleep(150)
                }
            }
            "/notes" -> {
                head("200 OK", plain, "Content-Length: ${notes.size}")
                out.write(notes)
            }
            "/moved" -> head("302 Found", "Location: /moved/here", "Content-Length: 0")
            "/moved/here" -> {
                head("200 OK", "Content-Type: text/plain", attached("$TAG moved.txt"), "Content-Length: ${notes.size}")
                out.write(notes)
            }
            "/made" -> {
                val made = if (method == "POST") "made for $sent" else "made for nobody"
                head("200 OK", "Content-Type: text/plain", attached("$TAG made.txt"), "Content-Length: ${made.length}")
                out.write(made.toByteArray())
            }
            "/slow" -> {
                head("200 OK", plain, attached("$TAG slow.bin"))
                repeat(1_000) {
                    out.write(ByteArray(50_000))
                    Thread.sleep(50)
                }
            }
            else -> head("404 Not Found", "Content-Type: text/plain", "Content-Length: 0")
        }
        out.flush()
    }

    private fun text(i: Instrumentation, name: String): String? = row(i, name)?.let { (uri) ->
        i.targetContext.contentResolver.openInputStream(uri)!!.use { it.readBytes() }.toString(Charsets.UTF_8)
    }

    private fun rows(i: Instrumentation, pending: Boolean): List<Triple<Uri, String, String?>> {
        val args = Bundle().apply {
            putInt(MediaStore.QUERY_ARG_MATCH_PENDING, if (pending) MediaStore.MATCH_INCLUDE else MediaStore.MATCH_EXCLUDE)
        }
        val columns = arrayOf(MediaStore.Downloads._ID, MediaStore.Downloads.DISPLAY_NAME, MediaStore.Downloads.MIME_TYPE)
        val table = MediaStore.Downloads.EXTERNAL_CONTENT_URI
        return i.targetContext.contentResolver.query(table, columns, args, null)!!.use {
            generateSequence { if (it.moveToNext()) Triple(Uri.withAppendedPath(table, it.getString(0)), it.getString(1), it.getString(2)) else null }.toList()
        }
    }

    private fun row(i: Instrumentation, name: String, pending: Boolean = false): Pair<Uri, String?>? =
        rows(i, pending).firstOrNull { if (pending) name in it.second else it.second == name }?.let { it.first to it.third }

    /** Only this check's own files: a test app sees no one else's. */
    private fun forget(i: Instrumentation) {
        for ((uri, name) in rows(i, true)) if (TAG in name || name == "notes") i.targetContext.contentResolver.delete(uri, null, null)
    }
}
