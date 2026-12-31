// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.webkit.WebView
import androidx.webkit.JavaScriptReplyProxy
import androidx.webkit.ScriptHandler
import androidx.webkit.WebMessageCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.io.EOFException
import java.io.InputStream
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import org.json.JSONObject

/**
 * The files a preview's page makes itself: an export, a drawing, anything behind a blob: or
 * data: address. Only the page can read those, so a small script in it hands them over in
 * pieces, one at a time as they are asked for. Everything it says is the page's word: it can
 * name and fill the file it was asked for, and nothing else.
 */
internal class PreviewPageFiles(
    private val page: WebView,
    origin: String,
    /** A download link to the preview's own server was followed. Its name is in [nameFor]. */
    private val followed: (String) -> Unit,
) {
    private val main = Handler(Looper.getMainLooper())
    private var channel: JavaScriptReplyProxy? = null
    private var linked: Pair<String, String>? = null
    private var asked = 0
    @Volatile private var transfer: Transfer? = null

    private val script: ScriptHandler? = if (
        WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER) &&
        WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)
    ) {
        val address = Uri.parse(origin)
        WebViewCompat.addWebMessageListener(page, BRIDGE, setOf(origin)) { view, message, source, main, reply ->
            // The exact preview, never an iframe, the app WebView or an external origin.
            if (view !== page || !main || source.scheme != address.scheme ||
                source.encodedAuthority != address.encodedAuthority || message.type != WebMessageCompat.TYPE_STRING)
                return@addWebMessageListener
            val wire = message.data ?: return@addWebMessageListener
            if (wire.length > MAX_WIRE) return@addWebMessageListener
            val said = runCatching { JSONObject(wire) }.getOrNull() ?: return@addWebMessageListener
            when {
                said.has("hello") -> {
                    channel = reply
                    linked = null
                    // The page that had the file is gone, and the file with it.
                    transfer?.lost()
                }
                said.has("link") -> {
                    val url = said.optString("link")
                    linked = url to said.optString("name").take(MAX_NAME)
                    followed(url)
                }
                else -> transfer?.takeIf { it.id == said.optInt("id", -1) }?.answers?.offer(said)
            }
        }
        WebViewCompat.addDocumentStartJavaScript(page, SCRIPT, setOf(origin))
    } else null

    /** The name the page's link gives this address, when the person followed that link. */
    fun nameFor(url: String): String? = linked?.takeIf { it.first == url }?.second?.takeIf { it.isNotBlank() }

    fun source(): FileSource = Transfer(++asked).also { transfer = it }

    fun dispose() {
        transfer?.lost()
        script?.remove()
        if (script != null) WebViewCompat.removeWebMessageListener(page, BRIDGE)
        channel = null
    }

    private inner class Transfer(val id: Int) : FileSource {
        val answers = LinkedBlockingQueue<JSONObject>()

        fun lost() {
            answers.offer(JSONObject().put("gone", true))
        }

        override fun stop() = lost()

        override fun open(url: String): Incoming {
            if (script == null) throw DownloadFailure(
                "This phone’s Android System WebView is too old to save files a page makes. Update it in the Play Store, then try again."
            )
            val file = ask(JSONObject().put("want", url))
            val size = file.optLong("size", -1)
            if (size < 0) throw DownloadFailure(GONE)
            return Incoming(
                size = size,
                disposition = null,
                mime = file.optString("type").substringBefore(';').trim().take(MAX_NAME).ifEmpty { null },
                suggested = file.optString("name").take(MAX_NAME).ifEmpty { null },
                body = Pieces(size),
            )
        }

        private fun ask(message: JSONObject): JSONObject {
            message.put("id", id)
            main.post {
                val open = channel
                if (open == null || runCatching { open.postMessage(message.toString()) }.isFailure) lost()
            }
            val answer = answers.poll(ANSWER_SECONDS, TimeUnit.SECONDS)
                ?: throw DownloadFailure("The page stopped sending it. Try again.")
            if (answer.has("gone")) throw DownloadFailure(GONE)
            return answer
        }

        private inner class Pieces(private val size: Long) : InputStream() {
            private var piece = ByteArray(0)
            private var used = 0
            private var from = 0L

            override fun read(): Int = ByteArray(1).let { if (read(it, 0, 1) < 0) -1 else it[0].toInt() and 0xff }

            override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
                if (used == piece.size) {
                    if (from == size) return -1
                    val answer = ask(JSONObject().put("at", from))
                    piece = runCatching { Base64.decode(answer.getString("data"), Base64.DEFAULT) }.getOrNull()
                        ?.takeIf { answer.optLong("at", -1) == from && it.size.toLong() == minOf(PIECE.toLong(), size - from) }
                        ?: throw EOFException()
                    from += piece.size
                    used = 0
                }
                val count = minOf(length, piece.size - used)
                piece.copyInto(bytes, offset, used, used + count)
                used += count
                return count
            }
        }
    }

    private companion object {
        const val BRIDGE = "__ophioPreviewFiles"
        const val PIECE = 192 * 1024
        const val MAX_NAME = 1000
        const val MAX_WIRE = 512 * 1024
        const val ANSWER_SECONDS = 30L
        const val GONE = "The page no longer has this file. Make it again on the page, then download it."

        // Pages commonly make a file, click a link to it that is not even in the page, and
        // withdraw its address in the same moment. So the file is kept with the link clicked.
        val SCRIPT = """
            (() => {
              if (window !== top) return;
              const bridge = window.$BRIDGE;
              if (!bridge) return;
              const send = (message) => bridge.postMessage(JSON.stringify(message));
              const files = new Map();
              // The last few links clicked, each as it was then: a page may point one link at
              // the next file as soon as it has clicked it for the first.
              let links = [], open = null;

              const look = () => {
                for (const link of links) {
                  if (!link.anchor) continue;
                  const { href, download } = link.anchor;
                  if (href !== link.href) link.file = files.get(href);
                  link.href = href;
                  link.name = download;
                }
              };
              // The click is over, so what the page does to the link now is for another one.
              const settle = (anchor) => {
                look();
                for (const link of links) if (link.anchor === anchor) link.anchor = null;
              };
              // A WebView drops a linked file its server refuses, or can't be asked for, without
              // a word. So these are fetched by the app, which can say what went wrong.
              const take = (event, anchor) => {
                const { href, download } = anchor;
                if (event.defaultPrevented || !anchor.hasAttribute('download') ||
                  !href.startsWith(location.origin + '/') || href.length > 8192) return;
                event.preventDefault();
                send({ link: href, name: download.slice(0, 1000) });
              };
              const follow = (anchor) => {
                if (!(anchor instanceof HTMLAnchorElement)) return;
                for (const link of links) if (link.anchor === anchor) link.anchor = null;
                const link = { anchor };
                links = [...links.slice(-3), link];
                look();
                // The page's own click handlers may only now give the link its address and name.
                setTimeout(() => { if (link.anchor) settle(anchor); });
                if (!anchor.isConnected) anchor.addEventListener('click', (event) => take(event, anchor), { once: true });
              };
              const clicked = (event) => event.composedPath().find((node) => node instanceof HTMLAnchorElement);
              addEventListener('click', (event) => follow(clicked(event)), true);
              addEventListener('click', (event) => {
                const anchor = clicked(event);
                if (anchor?.isConnected) take(event, anchor);
              });
              const { click } = HTMLElement.prototype;
              HTMLElement.prototype.click = function () {
                if (!this.isConnected) follow(this);
                click.call(this);
                settle(this);
              };
              const { dispatchEvent } = EventTarget.prototype;
              EventTarget.prototype.dispatchEvent = function (event) {
                const clicks = event?.type === 'click' && this instanceof HTMLAnchorElement;
                if (clicks && !this.isConnected) follow(this);
                const result = dispatchEvent.call(this, event);
                if (clicks) settle(this);
                return result;
              };

              const { createObjectURL, revokeObjectURL } = URL;
              URL.createObjectURL = function (object) {
                const url = createObjectURL.call(URL, object);
                if (object instanceof Blob) files.set(url, object);
                return url;
              };
              URL.revokeObjectURL = function (url) {
                look();
                files.delete(String(url));
                return revokeObjectURL.call(URL, url);
              };

              // The address is the browser's own writing of it, so what isn't escaped is ASCII.
              const written = (url) => {
                const comma = url.indexOf(',');
                if (comma < 0) return null;
                const kind = url.slice(5, comma);
                const text = url.slice(comma + 1).split('#')[0]
                  .replace(/%([0-9a-f]{2})/gi, (_, code) => String.fromCharCode(parseInt(code, 16)));
                const encoded = /;\s*base64\s*$/i;
                const bytes = encoded.test(kind) ? atob(text) : text;
                return new Blob([Uint8Array.from(bytes, (c) => c.charCodeAt(0))], { type: kind.replace(encoded, '') });
              };
              const find = (url) => {
                look();
                const link = links.filter((link) => link.href === url).pop();
                const file = url.startsWith('data:') ? written(url) : link?.file ?? files.get(url);
                return file && { file, name: link?.name ?? '' };
              };

              bridge.onmessage = ({ data }) => {
                const ask = JSON.parse(data);
                if (ask.want !== undefined) {
                  let found = null;
                  try { found = find(ask.want); } catch { /* not readable, so gone */ }
                  open = found && { id: ask.id, file: found.file };
                  if (!found) return send({ id: ask.id, gone: true });
                  return send({ id: ask.id, size: found.file.size, type: found.file.type, name: found.name.slice(0, 1000) });
                }
                if (open?.id !== ask.id) return send({ id: ask.id, gone: true });
                const reader = new FileReader();
                reader.onload = () => send({ id: ask.id, at: ask.at, data: reader.result.slice(reader.result.indexOf(',') + 1) });
                reader.onerror = () => send({ id: ask.id, gone: true });
                reader.readAsDataURL(open.file.slice(ask.at, ask.at + $PIECE));
              };
              send({ hello: true });
            })();
        """.trimIndent()
    }
}
