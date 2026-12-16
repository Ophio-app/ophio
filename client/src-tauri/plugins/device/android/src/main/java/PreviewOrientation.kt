// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.net.Uri
import android.view.Surface
import android.view.View
import android.view.ViewGroup
import android.webkit.ConsoleMessage
import android.webkit.WebChromeClient
import android.webkit.WebView
import android.widget.FrameLayout
import androidx.webkit.WebMessageCompat
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature

/** The preview can fill its own stage and request rotation, never cover the native controls. */
internal class PreviewOrientation(
    private val activity: Activity,
    private val page: WebView,
    private val stage: FrameLayout,
    origin: String,
) : WebChromeClient() {
    private var fullscreen: View? = null
    private var exit: CustomViewCallback? = null
    private var previous: Int? = null
    private val script = if (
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
            if (wire.length > 40) return@addWebMessageListener
            val id = wire.substringBefore(':').toIntOrNull() ?: return@addWebMessageListener
            val request = wire.substringAfter(':', "")
            val result = when {
                request == "unlock" -> { restore(); "ok" }
                fullscreen == null || !stage.isShown || !stage.hasWindowFocus() -> "SecurityError"
                else -> lock(request)
            }
            reply.postMessage("$id:$result")
        }
        WebViewCompat.addDocumentStartJavaScript(page, SCRIPT, setOf(origin))
    } else null

    // Chrome's default logging includes the private host and initial bootstrap token.
    override fun onConsoleMessage(consoleMessage: ConsoleMessage): Boolean = true

    override fun onShowCustomView(view: View, callback: CustomViewCallback) {
        if (!stage.isShown || fullscreen != null) {
            callback.onCustomViewHidden()
            return
        }
        fullscreen = view
        exit = callback
        view.importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
        // Above the page, below native controls that share its stage.
        stage.addView(view, 1, FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT,
        ))
    }

    override fun onHideCustomView() {
        restore()
        val view = fullscreen ?: return
        val callback = exit
        fullscreen = null
        exit = null
        stage.removeView(view)
        callback?.onCustomViewHidden()
    }

    fun exitFullscreen(): Boolean {
        if (fullscreen == null) return false
        onHideCustomView()
        return true
    }

    fun captureView(): View = fullscreen ?: page

    fun dispose() {
        onHideCustomView()
        script?.remove()
        if (script != null) WebViewCompat.removeWebMessageListener(page, BRIDGE)
    }

    private fun lock(request: String): String {
        val mode = if (request == "natural") naturalDirection() else request
        val orientation = when (mode) {
            "any" -> ActivityInfo.SCREEN_ORIENTATION_FULL_SENSOR
            "portrait" -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            "landscape" -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            "portrait-primary" -> ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
            "portrait-secondary" -> ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT
            "landscape-primary" -> ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
            "landscape-secondary" -> ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
            else -> return "NotSupportedError"
        }
        val before = activity.requestedOrientation
        if (runCatching { activity.requestedOrientation = orientation }.isFailure) return "NotSupportedError"
        if (previous == null) previous = before
        return mode
    }

    private fun naturalDirection(): String {
        val rotation = activity.window.decorView.display?.rotation
        val sideways = rotation == Surface.ROTATION_90 || rotation == Surface.ROTATION_270
        val landscape = activity.resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
        return if (landscape != sideways) "landscape-primary" else "portrait-primary"
    }

    private fun restore() {
        val saved = previous ?: return
        previous = null
        activity.requestedOrientation = saved
    }

    private companion object {
        const val BRIDGE = "__ophioPreviewOrientation"
        // Use the browser API first: it validates the enum and honors restrictions such as
        // CSP sandbox, and an engine that implements lock natively needs no fallback.
        val SCRIPT = """
            (() => {
              if (window !== top) return;
              const bridge = window.$BRIDGE;
              const prototype = window.ScreenOrientation?.prototype;
              if (!bridge || !prototype?.lock || !prototype.unlock) return;
              const nativeLock = prototype.lock;
              const nativeUnlock = prototype.unlock;
              let version = 0, nextId = 0;
              const pending = new Map();
              bridge.onmessage = ({ data }) => {
                const [id, value] = data.split(':');
                pending.get(Number(id))?.(value);
              };
              function send(command) {
                return new Promise((resolve) => {
                  const id = ++nextId;
                  const finish = (value) => {
                    clearTimeout(timer);
                    pending.delete(id);
                    resolve(value);
                  };
                  const timer = setTimeout(() => finish('NotSupportedError'), 2000);
                  pending.set(id, finish);
                  bridge.postMessage(id + ':' + command);
                });
              }
              prototype.lock = async function (mode) {
                const request = ++version;
                const type = String(mode);
                try {
                  await nativeLock.call(this, type);
                  return;
                } catch (error) {
                  if (error.name !== 'NotSupportedError') throw error;
                }
                if (request !== version) throw new DOMException('Lock superseded.', 'AbortError');
                if (!document.fullscreenElement) {
                  throw new DOMException('Enter fullscreen before locking orientation.', 'SecurityError');
                }
                const applied = await send(type);
                if (applied.endsWith('Error')) throw new DOMException('Unable to lock orientation.', applied);
                const matches = () => applied === 'any' || this.type === applied ||
                  ((applied === 'portrait' || applied === 'landscape') && this.type.startsWith(applied + '-'));
                const deadline = performance.now() + 2000;
                while (request === version && document.fullscreenElement) {
                  if (matches()) return;
                  if (performance.now() >= deadline) {
                    void send('unlock');
                    throw new DOMException('Android did not change orientation.', 'NotSupportedError');
                  }
                  await new Promise(resolve => setTimeout(resolve, 50));
                }
                throw new DOMException('Lock superseded or fullscreen closed.', 'AbortError');
              };
              prototype.unlock = function () {
                nativeUnlock.call(this);
                ++version;
                void send('unlock');
              };
            })();
        """.trimIndent()
    }
}
