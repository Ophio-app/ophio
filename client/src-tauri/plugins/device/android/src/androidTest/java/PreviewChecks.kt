// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.app.Instrumentation
import android.app.UiAutomation
import android.content.Intent
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Rect
import android.os.Bundle
import android.os.SystemClock
import android.provider.Settings
import android.security.NetworkSecurityPolicy
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.WindowInsets
import android.view.WindowManager
import android.view.accessibility.AccessibilityNodeInfo
import android.view.inspector.WindowInspector
import android.webkit.WebView
import androidx.core.view.allViews
import app.tauri.plugin.Invoke
import com.fasterxml.jackson.databind.ObjectMapper
import java.io.File
import java.net.InetAddress
import java.net.ServerSocket
import java.net.SocketTimeoutException
import java.net.URLDecoder
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicReference
import kotlin.concurrent.thread
import kotlin.math.abs
import org.json.JSONArray
import org.json.JSONObject

/** Holds the private preview for PreviewChecks, as the app's own activity does. */
class PreviewHost : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setShowWhenLocked(true)
        setTurnScreenOn(true)
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
    }
}

/**
 * The private preview fills the screen in the orientation the phone is in: a
 * page's corners are whole on screen, below the bar and clear of the system
 * bars, and the X closes it with the picture taken. Its screenshots go to this
 * check app's own external files.
 */
internal object PreviewChecks {
    private const val PAGE =
        """<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1">
<style>html,body{margin:0;height:100%;background:#fff}#tl,#br{position:fixed;width:40px;height:40px}
#tl{left:0;top:0;background:#0000ee}#br{right:0;bottom:0;background:#00aa00}
p{margin:0;padding:60px 24px;font:18px sans-serif}</style>
<div id="tl"></div><div id="br"></div><p>Preview check</p>"""

    fun previewHost(): String {
        val label = (UUID.randomUUID().toString() + UUID.randomUUID()).replace("-", "").take(48)
        return "preview-$label.localhost"
    }

    fun run(instrumentation: Instrumentation, name: String): String {
        if (name == "sandbox") return sandboxedFrame(instrumentation)
        if (name == "downloads") return PreviewDownloadChecks.run(instrumentation)
        if (name in listOf("motion", "motion-diagnostic", "orientation")) return motion(instrumentation, name)
        val server = ServerSocket(0, 8, InetAddress.getByName("127.0.0.1"))
        val serving = thread { serve(server) }
        try {
            return when (name) {
                "questions" -> asked(instrumentation, server.localPort)
                "connection" -> connection(instrumentation, server.localPort)
                else -> once(instrumentation, server.localPort, name)
            }
        } finally {
            server.close()
            serving.join(2_000)
        }
    }

    private fun once(i: Instrumentation, port: Int, name: String): String {
        val a = i.uiAutomation
        val out = i.targetContext.getExternalFilesDir(null)!!
        val host =
            i.startActivitySync(
                Intent(i.targetContext, PreviewHost::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        val browser = PreviewBrowser(Downloads(host)) { host }
        val answer = AtomicReference<String?>(null)
        val args =
            JSONObject()
                .put("url", "http://${previewHost()}:$port/")
                .put("id", "check-$name")
                .put("profileId", "check")
                .put("previewId", "check")
                .toString()
        browser.show(Invoke(1, "previewShow", 1, 2, { _, data -> answer.set(data) }, args, ObjectMapper()))
        try {
            until("page shown") { find(a, "Private preview") != null }
            Thread.sleep(1_000)
            val shot = a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false)
            save(shot, File(out, "preview-$name.png"))
            val density = host.resources.displayMetrics.density
            val side = 40 * density
            val blue = box(shot, 0x00, 0x00, 0xee) ?: error("$name: top left corner not on screen")
            val green = box(shot, 0x00, 0xaa, 0x00) ?: error("$name: bottom right corner not on screen")
            fun whole(b: Rect) = abs(b.width() - side) <= 3 && abs(b.height() - side) <= 3
            check(whole(blue)) { "$name: top left corner cut to $blue" }
            check(whole(green)) { "$name: bottom right corner cut to $green" }
            val close = find(a, "Close preview") ?: error("$name: no X")
            val x = Rect().also { close.getBoundsInScreen(it) }
            check(x.left < 72 * density && x.width() >= 47 * density) { "$name: X at $x" }
            check(blue.top >= x.bottom) { "$name: page under the bar ($blue, X $x)" }
            val bars =
                host.window.decorView.rootWindowInsets.getInsets(
                    WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
                )
            check(green.bottom <= shot.height - bars.bottom && green.right <= shot.width - bars.right) {
                "$name: page under the system bars ($green, bars $bars)"
            }
            click(find(a, "Take picture") ?: error("$name: no Take picture"))
            until("picture saved") { find(a, "Picture saved") != null && find(a, "Annotate") != null }
            Thread.sleep(500)
            save(a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false), File(out, "preview-$name-saved.png"))
            click(close)
            until("closed") { answer.get() != null }
            val result = JSONObject(answer.get()!!)
            val pictures = result.getJSONArray("pictures")
            check(pictures.length() == 1 && result.isNull("annotate")) { "$name: closed with $result" }
            browser.acknowledge(pictures.getJSONObject(0).getString("id"))
            return "$name ${shot.width}x${shot.height}: X $x, corners whole at $blue and $green, bars $bars"
        } finally {
            browser.close()
            host.finish()
        }
    }

    /**
     * A page stays while the phone finds the computer again, one that failed to load loads
     * then by itself, and a stray Back or Close in the middle of play doesn't end it.
     */
    private fun connection(i: Instrumentation, port: Int): String {
        val a = i.uiAutomation
        val out = i.targetContext.getExternalFilesDir(null)!!
        val host =
            i.startActivitySync(
                Intent(i.targetContext, PreviewHost::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        val browser = PreviewBrowser(Downloads(host)) { host }
        val answer = AtomicReference<String?>(null)
        fun open(path: String) {
            answer.set(null)
            val args =
                JSONObject()
                    .put("url", "http://${previewHost()}:$port$path")
                    .put("id", "check-connection")
                    .put("profileId", "check")
                    .put("previewId", "check")
                    .toString()
            browser.show(Invoke(1, "previewShow", 1, 2, { _, data -> answer.set(data) }, args, ObjectMapper()))
            until("page shown") { find(a, "Private preview") != null }
            Thread.sleep(700)
        }
        fun shot(name: String) =
            a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false)
                .also { save(it, File(out, "preview-connection-$name.png")) }
        fun play() = shotSize(a).let { (w, h) -> tapAt(a, w / 2f, h / 2f, "the page") }
        fun back() = i.sendKeyDownUpSync(KeyEvent.KEYCODE_BACK)
        fun x() = Rect().also { find(a, "Close preview")!!.getBoundsInScreen(it) }
        fun closed(what: String) = until(what) { answer.get() != null && find(a, "Close preview") == null }
        fun stays(what: String) {
            Thread.sleep(600)
            check(answer.get() == null && find(a, "Close preview") != null) { "$what closed the preview" }
        }
        try {
            open("/")
            play()
            back()
            stays("Back in the middle of play")
            shot("back")
            back()
            closed("the second Back closes")

            // The same with the finger, where the phone goes back by a swipe from the edge.
            if (Settings.Secure.getInt(i.targetContext.contentResolver, "navigation_mode", 0) == 2) {
                val (w, h) = shotSize(a)
                fun swipe() = drag(a, 1f, h / 2f, w / 2f, h / 2f)
                open("/")
                play()
                swipe()
                stays("A swipe back in the middle of play")
                shot("swipe")
                swipe()
                closed("the second swipe back closes")
                open("/")
                swipe()
                closed("a swipe back closes a page nobody is playing with")
            }

            open("/")
            var at = x()
            play()
            tapAt(a, at.exactCenterX(), at.exactCenterY(), "Close")
            stays("Close in the middle of play")
            shot("close")
            tapAt(a, at.exactCenterX(), at.exactCenterY(), "Close")
            closed("the second Close closes")

            open("/")
            play()
            Thread.sleep(1_700)
            back()
            closed("Back closes once play has paused")

            open("/")
            play()
            Thread.sleep(800)
            at = x()
            tapAt(a, at.exactCenterX(), at.exactCenterY(), "Close")
            closed("Close closes once play has paused")

            open("/")
            browser.link("check-other", "server_stopped")
            browser.link("check-connection", "reconnecting")
            Thread.sleep(500)
            check(find(a, "Private preview") != null) { "a short break was announced" }
            browser.link("check-connection", "open")
            Thread.sleep(1_600)
            check(find(a, "Private preview") != null) { "a break already over was announced" }
            browser.link("check-connection", "reconnecting")
            until("reconnecting said") { find(a, "Reconnecting…") != null }
            check(box(shot("reconnecting"), 0x00, 0x00, 0xee) != null) { "the page went while reconnecting" }
            browser.link("check-connection", "server_stopped")
            until("server stopped said") { find(a, "Server stopped") != null }
            Thread.sleep(300)
            check(box(shot("stopped"), 0x00, 0x00, 0xee) != null) { "the page went with its server" }
            browser.link("check-connection", "open")
            until("connected again") { find(a, "Private preview") != null }
            browser.close("check-connection")
            closed("the app closes it")

            open("/later")
            until("said the page failed") { find(a, "The computer could not open this preview.") != null }
            browser.link("check-connection", "reconnecting")
            until("said it will load") { find(a, "This page loads when it’s back.") != null }
            shot("unloaded")
            browser.link("check-connection", "server_stopped")
            until("said how to start it") { find(a, "tap Open to start it again") != null }
            shot("unloaded-stopped")
            later = true
            browser.link("check-connection", "open")
            until("loaded by itself") { box(a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false), 0x00, 0x00, 0xee) != null }
            until("nothing left to say") { find(a, "tap Open to start it again") == null }
            return "a page stays through a lost connection and a stopped server, loads by itself after one, " +
                "and a stray Back or Close in the middle of play asks again"
        } finally {
            browser.close()
            host.finish()
        }
    }

    private fun shotSize(a: UiAutomation) = a.takeScreenshot().let { it.width to it.height }

    /** Whether the page that isn't there at first is there now. */
    @Volatile private var later = false

    /**
     * The agent's questions sit under the page: an option chosen, the person's
     * own words for the next, and Submit closes the preview with both answers.
     */
    private fun asked(i: Instrumentation, port: Int): String {
        val a = i.uiAutomation
        val out = i.targetContext.getExternalFilesDir(null)!!
        val host =
            i.startActivitySync(
                Intent(i.targetContext, PreviewHost::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        val browser = PreviewBrowser(Downloads(host)) { host }
        val answer = AtomicReference<String?>(null)
        val questions =
            JSONArray()
                .put(
                    JSONObject()
                        .put("header", "Pay button")
                        .put("question", "Where should the Pay button sit?")
                        .put(
                            "options",
                            JSONArray()
                                .put(JSONObject().put("label", "Under the total"))
                                .put(
                                    JSONObject()
                                        .put("label", "Pinned to the bottom")
                                        .put("description", "Always in reach")
                                ),
                        )
                )
                .put(JSONObject().put("question", "Anything else feel off?").put("options", JSONArray()))
        val args =
            JSONObject()
                .put("url", "http://${previewHost()}:$port/")
                .put("id", "check-questions")
                .put("profileId", "check")
                .put("previewId", "check")
                .put("questions", questions)
                .put(
                    "answers",
                    JSONArray()
                        .put(JSONObject().put("labels", JSONArray()).put("own", ""))
                        .put(JSONObject().put("labels", JSONArray()).put("own", "")),
                )
                .toString()
        browser.show(Invoke(1, "previewShow", 1, 2, { _, data -> answer.set(data) }, args, ObjectMapper()))
        try {
            until("questions shown") { find(a, "Where should the Pay button sit?") != null }
            val submit = find(a, "Submit answers") ?: error("questions: no Submit")
            check(!submit.isEnabled) { "questions: Submit before any answer" }
            click(find(a, "Pinned to the bottom") ?: error("questions: no option"))
            // Fields are found through the tree, as a hint isn't searchable text.
            val fields = editable(a.rootInActiveWindow)
            check(fields.size == 2) { "questions: ${fields.size} fields" }
            val own = fields[1]
            check(
                own.performAction(
                    AccessibilityNodeInfo.ACTION_SET_TEXT,
                    Bundle().apply {
                        putCharSequence(
                            AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE,
                            "The total jumps",
                        )
                    },
                )
            ) { "questions: text not set" }
            Thread.sleep(500)
            val shot = a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false)
            save(shot, File(out, "preview-questions.png"))
            val page = box(shot, 0x00, 0xaa, 0x00) ?: error("questions: the page is hidden by them")
            // Minimized, they wait in a small bubble and the page has the screen to the bottom.
            click(find(a, "Minimize questions") ?: error("questions: no Minimize"))
            until("minimized") { find(a, "Show the agent’s 2 questions") != null }
            check(find(a, "Where should the Pay button sit?") == null) { "questions: still shown minimized" }
            Thread.sleep(500)
            val folded = a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false)
            save(folded, File(out, "preview-questions-minimized.png"))
            val density = host.resources.displayMetrics.density
            val bars =
                host.window.decorView.rootWindowInsets.getInsets(
                    WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout()
                )
            val corner = box(folded, 0x00, 0xaa, 0x00) ?: error("questions: page corner hidden minimized")
            check(corner.bottom >= folded.height - bars.bottom - 2 && corner.bottom > page.bottom) {
                "questions: page stops at $corner minimized (was $page, bars $bars)"
            }
            val bubble = find(a, "Show the agent’s 2 questions")!!
            val at = Rect().also { bubble.getBoundsInScreen(it) }
            check(at.width() <= 64 * density && at.height() <= 64 * density && at.right > folded.width / 2) {
                "questions: bubble at $at"
            }
            // Dragged across, it settles against the other side and stays a tap to open.
            drag(a, at.centerX().toFloat(), at.centerY().toFloat(), 40 * density, at.centerY() - 120 * density)
            Thread.sleep(600)
            val moved = Rect().also { find(a, "Show the agent’s 2 questions")!!.getBoundsInScreen(it) }
            check(moved.left < 40 * density + bars.left && moved.top < at.top) { "questions: dragged bubble at $moved (from $at)" }
            save(a.takeScreenshot().copy(Bitmap.Config.ARGB_8888, false), File(out, "preview-questions-moved.png"))
            click(find(a, "Show the agent’s 2 questions")!!)
            until("shown again") { find(a, "Where should the Pay button sit?") != null }
            check(find(a, "Show the agent’s 2 questions") == null) { "questions: bubble left over" }
            click(find(a, "Submit answers") ?: error("questions: no Submit"))
            until("submitted") { answer.get() != null }
            val result = JSONObject(answer.get()!!)
            check(result.getBoolean("submitted")) { "questions: closed with $result" }
            val answers = result.getJSONArray("answers")
            check(
                answers.length() == 2 &&
                    answers.getJSONObject(0).getJSONArray("labels").toString() == "[\"Pinned to the bottom\"]" &&
                    answers.getJSONObject(1).getString("own") == "The total jumps"
            ) { "questions: answered $answers" }
            return "questions ${shot.width}x${shot.height}: page corner at $page, answered $answers"
        } finally {
            browser.close()
            host.finish()
        }
    }

    /** A real WebView checks what an opaque frame sends to the loopback gate. */
    private fun sandboxedFrame(i: Instrumentation): String {
        // No hosts-file or resolver override: WebView must resolve this fresh name itself.
        val name = previewHost()
        val policy = NetworkSecurityPolicy.getInstance()
        check(policy.isCleartextTrafficPermitted(name)) { "App network policy did not allow the preview host" }
        check(!policy.isCleartextTrafficPermitted() && !policy.isCleartextTrafficPermitted("example.invalid")) {
            "App network policy allowed cleartext traffic beyond localhost"
        }
        val host = i.startActivitySync(
            Intent(i.targetContext, PreviewHost::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        val browser = PreviewBrowser(Downloads(host)) { host }
        val requests = ConcurrentHashMap<String, Map<String, String>>()
        val report = AtomicReference<JSONObject?>()
        val answer = AtomicReference<String?>()
        ServerSocket(0, 8, InetAddress.getByName("127.0.0.1")).use { server ->
            val authority = "$name:${server.localPort}"
            val cookie = "preview_${server.localPort}_check=local"
            val serving = thread(name = "sandbox-preview-fixture") { serveSandbox(server, cookie, requests, report) }
            try {
                val args = JSONObject()
                    .put("url", "http://$authority/")
                    .put("id", "check-sandbox")
                    .put("profileId", "check")
                    .put("previewId", "check")
                    .toString()
                browser.show(Invoke(1, "previewShow", 1, 2, { _, data -> answer.set(data) }, args, ObjectMapper()))
                try {
                    until("sandboxed frame ready") { report.get() != null || answer.get() != null }
                } catch (e: IllegalStateException) {
                    error("${e.message}; reached ${requests.keys.sorted()}")
                }
                val result = report.get() ?: error("Preview did not open: ${answer.get()}")
                val autofillModes = mutableListOf<Int>()
                i.runOnMainSync {
                    WindowInspector.getGlobalWindowViews().forEach { root ->
                        root.allViews.filterIsInstance<WebView>().forEach { autofillModes.add(it.importantForAutofill) }
                    }
                }
                check(autofillModes == listOf(View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS)) {
                    "Preview WebView and its fields must be excluded from Android Autofill: $autofillModes"
                }
                check(result.optBoolean("rootSecure") && result.optBoolean("secure")) { "Insecure context: $result" }
                check(result.optString("origin") == "null" && result.optString("messageOrigin") == "null") {
                    "The script-only frame is not opaque: $result"
                }
                check(result.optString("cookieAccess") == "SecurityError" && result.optBoolean("ready")) {
                    "The opaque frame could read cookies or did not complete its relative fetch: $result"
                }
                check(result.optBoolean("includeRejected") && result.optString("rootCookie").isEmpty()) {
                    "The credentialed read succeeded or script could read the gate cookie: $result"
                }
                val root = requests.getValue("/frame/report")
                val frame = requests.getValue("/frame/view")
                val child = requests.getValue("/frame/value")
                val include = requests.getValue("/frame/include")
                check(requests.getValue("/")["host"] == authority) { "Root did not use the private authority" }
                check(root["cookie"] == cookie && frame["cookie"] == cookie) {
                    "Expected the root and the iframe navigation to carry the gate cookie"
                }
                check(frame["sec-fetch-site"] == "same-origin" && frame["sec-fetch-mode"] == "navigate" &&
                    frame["sec-fetch-dest"] == "iframe"
                ) { "Unexpected iframe navigation fetch metadata" }
                for (headers in listOf(child, include)) {
                    check(headers["host"] == authority && headers["origin"] == "null" &&
                        headers["sec-fetch-site"] == "cross-site" && headers["sec-fetch-mode"] == "cors" &&
                        headers["sec-fetch-dest"] == "empty" && headers["cookie"] == null
                    ) { "Unexpected sandboxed fetch metadata or cookie" }
                }
                return "sandboxed frame ready on .localhost with secure root and child, opaque CORS fetch, " +
                    "and gate cookie on root and frame navigation but not frame fetch"
            } finally {
                browser.close()
                host.finish()
                server.close()
                serving.join(2_000)
            }
        }
    }

    private const val SANDBOX_ROOT = """<!doctype html>
<iframe sandbox="allow-scripts" referrerpolicy="no-referrer"></iframe>
<script>
const frame = document.querySelector('iframe');
addEventListener('message', e => {
    if (e.source !== frame.contentWindow || e.data?.fixture !== 'sandbox-frame') return;
    const report = { ...e.data, rootSecure: isSecureContext, rootCookie: document.cookie, messageOrigin: e.origin };
    fetch('/frame/report?' + encodeURIComponent(JSON.stringify(report)));
});
frame.addEventListener('load', () => frame.contentWindow.postMessage('init', '*'), { once: true });
frame.src = '/frame/view';
</script>"""

    private const val SANDBOX_FRAME = """<!doctype html><script>
(async () => {
    const report = { fixture: 'sandbox-frame', secure: isSecureContext, origin: self.origin };
    const init = new Promise(resolve => addEventListener('message', e => {
        if (e.source === parent && e.data === 'init') resolve();
    }));
    try { report.cookieAccess = document.cookie; }
    catch (e) { report.cookieAccess = e.name; }
    try {
        const response = await fetch('./value');
        report.ready = response.ok && await response.text() === 'frame value';
    } catch (e) { report.fetchError = String(e); }
    // Observe that even an explicit request for credentials cannot send the gate cookie.
    try { await fetch('./include', { credentials: 'include' }); }
    catch (e) { report.includeRejected = e instanceof TypeError; }
    await init;
    parent.postMessage(report, '*');
})();
</script>"""

    private fun serveSandbox(
        server: ServerSocket,
        cookie: String,
        requests: ConcurrentHashMap<String, Map<String, String>>,
        report: AtomicReference<JSONObject?>,
    ) {
        while (!server.isClosed) {
            val socket = runCatching { server.accept() }.getOrNull() ?: return
            socket.use {
                // The browser can make a speculative connection without issuing a request.
                it.soTimeout = 1_000
                val reader = it.getInputStream().bufferedReader()
                val target = try {
                    reader.readLine()?.split(' ')?.getOrNull(1)
                } catch (_: SocketTimeoutException) { null } ?: return@use
                val path = target.substringBefore('?')
                val headers = mutableMapOf<String, String>()
                try {
                    while (true) {
                        val line = reader.readLine()?.takeIf(String::isNotEmpty) ?: break
                        headers[line.substringBefore(':').lowercase()] = line.substringAfter(':').trim()
                    }
                } catch (_: SocketTimeoutException) { return@use }
                requests[path] = headers
                val body = when (path) {
                    "/" -> SANDBOX_ROOT
                    "/frame/view" -> SANDBOX_FRAME
                    "/frame/value" -> "frame value"
                    else -> ""
                }.toByteArray()
                val extra = when (path) {
                    "/" -> "Set-Cookie: $cookie; Path=/; HttpOnly; SameSite=Strict; Secure\r\n"
                    "/frame/view" -> "Content-Security-Policy: frame-ancestors 'self'\r\n"
                    "/frame/value", "/frame/include" -> "Access-Control-Allow-Origin: null\r\n"
                    else -> ""
                }
                val contentType = if (path == "/" || path == "/frame/view") "text/html" else "text/plain"
                val head = "HTTP/1.1 200 OK\r\nContent-Type: $contentType; charset=utf-8\r\n" +
                    "Content-Length: ${body.size}\r\nConnection: close\r\nCache-Control: no-store\r\n$extra\r\n"
                it.getOutputStream().apply {
                    write(head.toByteArray())
                    write(body)
                    flush()
                }
                if (path == "/frame/report") {
                    report.set(JSONObject(URLDecoder.decode(target.substringAfter('?'), "UTF-8")))
                }
            }
        }
    }

    /** Use a real preview WebView, with actual emulator sensor changes driven by preview-motion.mjs. */
    private fun motion(i: Instrumentation, mode: String): String {
        val fixture = i.context.assets.open("preview-motion.html").use { it.readBytes() }
        val host = i.startActivitySync(
            Intent(i.targetContext, PreviewHost::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        )
        val browser = PreviewBrowser(Downloads(host)) { host }
        val answer = AtomicReference<String?>()
        ServerSocket(0, 8, InetAddress.getByName("127.0.0.1")).use { server ->
            val serving = thread(name = "motion-preview-fixture") { serveMotion(server, fixture) }
            try {
                val authority = "${previewHost()}:${server.localPort}"
                val args = JSONObject()
                    .put("url", "http://$authority/?mode=${if (mode == "orientation") "orientation" else "motion"}")
                    .put("id", "check-$mode")
                    .put("profileId", "check")
                    .put("previewId", "check")
                    .toString()
                browser.show(Invoke(1, "previewShow", 1, 2, { _, data -> answer.set(data) }, args, ObjectMapper()))
                var view: WebView? = null
                until("motion WebView available") {
                    check(answer.get() == null) { "Preview did not open: ${answer.get()}" }
                    i.runOnMainSync {
                        view = WindowInspector.getGlobalWindowViews().asSequence()
                            .flatMap { it.allViews }.filterIsInstance<WebView>()
                            .firstOrNull { it.url?.startsWith("http://$authority/") == true }
                    }
                    view != null
                }
                val web = checkNotNull(view)
                fun sample(): JSONObject {
                    val result = AtomicReference<String?>()
                    i.runOnMainSync {
                        web.evaluateJavascript("window.previewMotionSample?.() ?? null") { result.set(it) }
                    }
                    until("WebView sample callback") { result.get() != null }
                    return if (result.get() == "null") JSONObject() else JSONObject(result.get()!!)
                }
                return if (mode == "orientation") checkOrientation(i, host, web, answer, ::sample)
                else checkMotion(i, mode == "motion-diagnostic", ::sample)
            } finally {
                browser.close()
                host.finish()
                server.close()
                serving.join(2_000)
            }
        }
    }

    private fun steer(i: Instrumentation, x: Int, y: Double) {
        i.sendStatus(1, Bundle().apply { putString("preview-motion-tilt", "$x:$y:1.2") })
    }

    private fun report(i: Instrumentation, step: String, reading: JSONObject) {
        i.sendStatus(2, Bundle().apply { putString("preview-motion-sample", "$step $reading") })
    }

    private fun motionX(reading: JSONObject?): Double =
        reading?.optJSONObject("motion")?.optJSONArray("values")?.optDouble(0) ?: Double.NaN

    private fun checkMotion(i: Instrumentation, diagnostic: Boolean, sample: () -> JSONObject): String {
        val frames = listOf("noAllow", "standardAllow", "wildcardAllow")
        var readings = JSONObject()
        until("motion fixture and all three frames ready") {
            readings = sample()
            readings.has("top") && frames.all { readings.has(it) }
        }
        report(i, "ready", readings)
        check(readings.getJSONObject("top").optBoolean("secure")) { "Insecure root: $readings" }
        for (frame in frames) {
            val child = readings.getJSONObject(frame)
            check(child.optBoolean("secure") && child.optBoolean("opaque") && child.optString("messageOrigin") == "null") {
                "Frame $frame is not secure with an opaque origin: $child"
            }
        }
        for (direction in listOf(1, -1)) {
            steer(i, direction * 4, 8.8)
            val deadline = SystemClock.elapsedRealtime() + 5_000
            var x: Double
            do {
                Thread.sleep(150)
                readings = sample()
                x = motionX(readings.optJSONObject("top"))
            } while (!(direction * x > 3) && SystemClock.elapsedRealtime() < deadline)
            // Give the equally visible frames time to deliver any readings after the top page.
            Thread.sleep(900)
            readings = sample()
            report(i, "tilt-$direction", readings)
            if (!diagnostic) {
                val top = readings.getJSONObject("top")
                val generic = top.getJSONObject("generic")
                check(top.optBoolean("focused") && direction * motionX(top) > 3 &&
                    top.getJSONObject("orientation").optInt("count") > 0 &&
                    direction * generic.getJSONObject("Accelerometer").getJSONArray("values").optDouble(0) > 3 &&
                    generic.getJSONObject("Gyroscope").optInt("count") > 0
                ) { "The focused preview did not deliver all motion readings: $top" }
                val allowed = readings.getJSONObject("standardAllow")
                check(direction * motionX(allowed) > 3 && allowed.getJSONObject("orientation").optInt("count") > 0) {
                    "The opaque frame with ordinary allow did not receive tilt: $allowed"
                }
                val noAllow = readings.getJSONObject("noAllow")
                val policy = noAllow.optJSONObject("policy")
                check(policy == null || listOf("accelerometer", "gyroscope", "magnetometer").none { policy.optBoolean(it) }) {
                    "The opaque frame without allow gained sensor permissions: $noAllow"
                }
                val blocked = noAllow.optJSONObject("motion")?.optJSONArray("values")
                check(blocked == null || (0 until blocked.length()).all { blocked.isNull(it) }) {
                    "The opaque frame without allow received acceleration values: $noAllow"
                }
            }
        }
        return if (diagnostic) "motion diagnostic snapshots captured; no delivery assertion"
        else "top page received both real emulator tilts; all three opaque frame readings reported"
    }

    private fun checkOrientation(
        i: Instrumentation,
        host: Activity,
        web: WebView,
        answer: AtomicReference<String?>,
        sample: () -> JSONObject,
    ): String {
        val a = i.uiAutomation
        fun nativeOrientation(): Int {
            var orientation = Configuration.ORIENTATION_UNDEFINED
            i.runOnMainSync { orientation = host.resources.configuration.orientation }
            return orientation
        }
        fun page(what: String, matches: (JSONObject) -> Boolean): JSONObject {
            var last = JSONObject()
            try {
                until(what) {
                    last = sample().optJSONObject("top") ?: JSONObject()
                    matches(last)
                }
            } catch (e: IllegalStateException) {
                report(i, "$what: last sample", last)
                throw e
            }
            report(i, what, last)
            return last
        }
        fun oriented(reading: JSONObject, portrait: Boolean): Boolean {
            val axis = if (portrait) "portrait" else "landscape"
            val native = if (portrait) Configuration.ORIENTATION_PORTRAIT else Configuration.ORIENTATION_LANDSCAPE
            return reading.optString("screen").startsWith(axis) && nativeOrientation() == native
        }
        fun tapPage(button: String) {
            val top = page("visible page control $button") {
                it.optJSONObject("targets")?.has(button) == true
            }
            val rect = top.getJSONObject("targets").getJSONArray(button)
            val viewport = top.getJSONArray("viewport")
            val bounds = Rect()
            i.runOnMainSync {
                val location = IntArray(2)
                web.getLocationOnScreen(location)
                bounds.set(location[0], location[1], location[0] + web.width, location[1] + web.height)
            }
            val x = (bounds.left + rect.getDouble(0) * bounds.width() / viewport.getInt(0)).toFloat()
            val y = (bounds.top + rect.getDouble(1) * bounds.height() / viewport.getInt(1)).toFloat()
            tapAt(a, x, y, button)
        }
        fun enter() {
            tapPage("lock")
            val entered = page("page fullscreen and locked") {
                val attempt = it.optJSONObject("enter")
                if (attempt?.has("fullscreen") == true && attempt.optString("fullscreen") !in listOf("ok", "pending")) {
                    error("Fullscreen request failed: $attempt")
                }
                if (attempt?.has("lock") == true && attempt.optString("lock") != "ok") {
                    error("Fullscreen orientation lock failed: $attempt")
                }
                attempt?.optString("lock") == "ok" && it.optString("fullscreen") == "stage" && oriented(it, true)
            }.getJSONObject("enter")
            check(entered.optBoolean("trusted") && entered.optBoolean("activation")) { "No real user activation: $entered" }
        }
        fun heldPortrait(direction: Int) {
            val before = sample().getJSONObject("top").getInt("screenChanges")
            steer(i, direction * 9, 3.5)
            page("sideways motion reaches locked page") { direction * motionX(it) > 7 }
            // Wait long enough for Android's rotation to follow the sensor if not locked.
            Thread.sleep(1_000)
            val reading = sample().getJSONObject("top")
            report(i, "held portrait", reading)
            check(reading.optString("fullscreen") == "stage" && oriented(reading, true) &&
                reading.getInt("screenChanges") == before && direction * motionX(reading) > 7) {
                "The display rotated despite the page lock or lost its motion readings: $reading"
            }
        }
        val outside = page("outside-fullscreen lock completed") {
            it.has("outsideLock") && oriented(it, true)
        }
        check(outside.optBoolean("secure") && outside.optString("lockAPI") == "function" &&
            outside.optString("outsideLock") in listOf("SecurityError", "NotAllowedError")) {
            "Portrait lock did not reject outside fullscreen: $outside"
        }

        enter()
        heldPortrait(1)
        tapPage("unlock")
        page("unlocked page rotates in fullscreen") {
            it.optString("unlock") == "ok" && it.optString("fullscreen") == "stage" && oriented(it, false)
        }
        tapPage("exit")
        page("page exits fullscreen") { it.optString("exit") == "ok" && it.isNull("fullscreen") }
        steer(i, 0, 9.8)
        page("upright again after exit") { oriented(it, true) && abs(motionX(it)) < 2 }

        enter()
        heldPortrait(-1)
        tapPage("exit")
        page("exiting fullscreen releases the lock") { it.isNull("fullscreen") && oriented(it, false) }
        steer(i, 0, 9.8)
        page("upright before back check") { oriented(it, true) }

        enter()
        heldPortrait(1)
        i.sendKeyDownUpSync(KeyEvent.KEYCODE_BACK)
        page("Android Back leaves fullscreen and releases lock") {
            check(answer.get() == null) { "Android Back closed the entire fullscreen preview" }
            it.isNull("fullscreen") && oriented(it, false)
        }
        steer(i, 0, 9.8)
        page("upright before navigating") { oriented(it, true) }

        enter()
        heldPortrait(1)
        tapPage("navigate")
        page("document navigation releases the lock") {
            it.optBoolean("navigated") && it.isNull("fullscreen") && oriented(it, false)
        }
        steer(i, 0, 9.8)
        page("upright before preview close") { oriented(it, true) }

        enter()
        heldPortrait(1)
        tap(a, "Close preview")
        until("locked preview closed") { answer.get() != null && find(a, "Close preview") == null }
        until("closing preview releases the lock") { nativeOrientation() == Configuration.ORIENTATION_LANDSCAPE }
        steer(i, 0, 9.8)
        until("activity rotates back after closing") { nativeOrientation() == Configuration.ORIENTATION_PORTRAIT }
        return "real page tap locked portrait in fullscreen while receiving motion; unlock, exit, Back, navigation and close restored rotation"
    }

    fun tap(a: UiAutomation, label: String) {
        val bounds = Rect()
        until("touch target $label") {
            val node = find(a, label)
            if (node == null || !node.isVisibleToUser) false
            else {
                node.getBoundsInScreen(bounds)
                !bounds.isEmpty
            }
        }
        tapAt(a, bounds.exactCenterX(), bounds.exactCenterY(), label)
    }

    fun tapAt(a: UiAutomation, x: Float, y: Float, label: String) {
        val down = SystemClock.uptimeMillis()
        for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
            val event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0)
            event.source = InputDevice.SOURCE_TOUCHSCREEN
            try { check(a.injectInputEvent(event, true)) { "Touch not injected for $label at $x, $y" } }
            finally { event.recycle() }
        }
    }

    private fun serveMotion(server: ServerSocket, fixture: ByteArray) {
        while (!server.isClosed) {
            val socket = runCatching { server.accept() }.getOrNull() ?: return
            try {
                socket.use {
                    it.soTimeout = 1_000
                    val reader = it.getInputStream().bufferedReader()
                    val path = reader.readLine()?.split(' ')?.getOrNull(1)?.substringBefore('?') ?: return@use
                    while (!reader.readLine().isNullOrEmpty()) { /* discard headers */ }
                    val body = if (path == "/" || path == "/frame/view") fixture else byteArrayOf()
                    val status = if (body.isNotEmpty()) "200 OK" else "404 Not Found"
                    it.getOutputStream().apply {
                        write(("HTTP/1.1 $status\r\nContent-Type: text/html; charset=utf-8\r\n" +
                            "Content-Length: ${body.size}\r\nConnection: close\r\nCache-Control: no-store\r\n\r\n").toByteArray())
                        write(body)
                        flush()
                    }
                }
            } catch (_: java.io.IOException) { /* a speculative or canceled WebView connection */ }
        }
    }

    private fun serve(server: ServerSocket) {
        while (!server.isClosed) {
            val socket = runCatching { server.accept() }.getOrNull() ?: return
            socket.use {
                val path = it.getInputStream().bufferedReader().readLine()?.split(' ')?.getOrNull(1)
                val there = path == "/" || path == "/later" && later
                // The words the phone's relay sends.
                val body = (if (there) PAGE else if (path == "/later") "The computer could not open this preview" else "").toByteArray()
                val status = if (there) "200 OK" else if (path == "/later") "502 Bad Gateway" else "404 Not Found"
                val head =
                    "HTTP/1.1 $status\r\n" +
                        "Content-Type: text/html; charset=utf-8\r\nContent-Length: ${body.size}\r\nConnection: close\r\n\r\n"
                it.getOutputStream().apply {
                    write(head.toByteArray())
                    write(body)
                    flush()
                }
            }
        }
    }

    fun find(a: UiAutomation, text: String): AccessibilityNodeInfo? =
        a.rootInActiveWindow?.findAccessibilityNodeInfosByText(text)?.firstOrNull()

    private fun editable(node: AccessibilityNodeInfo?): List<AccessibilityNodeInfo> =
        when {
            node == null -> emptyList()
            node.isEditable -> listOf(node)
            else -> (0 until node.childCount).flatMap { editable(node.getChild(it)) }
        }

    /** One finger, down at one point, moved in steps to another and lifted. */
    private fun drag(a: UiAutomation, x0: Float, y0: Float, x1: Float, y1: Float) {
        val down = SystemClock.uptimeMillis()
        fun touch(action: Int, x: Float, y: Float, at: Long) {
            val e = MotionEvent.obtain(down, at, action, x, y, 0)
            e.source = InputDevice.SOURCE_TOUCHSCREEN
            check(a.injectInputEvent(e, true)) { "not injected: $action" }
            e.recycle()
        }
        touch(MotionEvent.ACTION_DOWN, x0, y0, down)
        for (step in 1..12) touch(MotionEvent.ACTION_MOVE, x0 + (x1 - x0) * step / 12, y0 + (y1 - y0) * step / 12, down + step * 16L)
        touch(MotionEvent.ACTION_UP, x1, y1, down + 13 * 16L)
    }

    fun click(node: AccessibilityNodeInfo) {
        check(node.performAction(AccessibilityNodeInfo.ACTION_CLICK)) { "not clicked: ${node.contentDescription ?: node.text}" }
    }

    fun until(what: String, done: () -> Boolean) {
        val end = System.currentTimeMillis() + 15_000
        while (!done()) {
            check(System.currentTimeMillis() < end) { "Timed out: $what" }
            Thread.sleep(100)
        }
    }

    /** The bounds of the pixels close to one colour, or null if there are none. */
    private fun box(shot: Bitmap, r: Int, g: Int, b: Int): Rect? {
        val w = shot.width
        val pixels = IntArray(w * shot.height).also { shot.getPixels(it, 0, w, 0, 0, w, shot.height) }
        var found: Rect? = null
        for (n in pixels.indices) {
            val p = pixels[n]
            if (abs((p shr 16 and 0xff) - r) > 16 || abs((p shr 8 and 0xff) - g) > 16 || abs((p and 0xff) - b) > 16) continue
            val x = n % w
            val y = n / w
            found = found?.apply { union(x, y) } ?: Rect(x, y, x, y)
        }
        // Rect.union(x, y) leaves right and bottom on the last pixel; a Rect's lie past it.
        return found?.apply { right += 1; bottom += 1 }
    }

    fun save(bitmap: Bitmap, file: File) {
        file.outputStream().use { check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)) }
    }
}
