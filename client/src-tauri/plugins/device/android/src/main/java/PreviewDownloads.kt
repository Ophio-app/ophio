// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.app.AlertDialog
import android.app.DownloadManager
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.StatFs
import android.os.SystemClock
import android.system.ErrnoException
import android.system.OsConstants
import android.text.TextUtils
import android.text.format.Formatter
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.CookieManager
import android.webkit.MimeTypeMap
import android.webkit.WebView
import android.widget.Button
import android.widget.ImageButton
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import java.io.IOException
import java.net.SocketTimeoutException
import java.util.Collections
import kotlin.concurrent.thread

/**
 * Saves the files a private preview's page offers into the phone's Downloads, and shows how
 * that is going in [strip], which sits below the page.
 *
 * The preview's address works only inside the app, and only with its cookie, so the phone's
 * own download manager could not fetch from it.
 */
internal class PreviewDownloads(
    private val activity: Activity,
    private val page: WebView,
    private val origin: String,
    private val files: Downloads,
    private val colors: Colors,
    icon: (Int, String) -> ImageButton,
    /** A line for the moment, in the preview's own notice. */
    private val briefly: (String) -> Unit,
    /** The page is still the one that was open: a file was offered instead of a new one. */
    private val settled: () -> Unit,
) {
    class Colors(val surface: Int, val ink: Int, val line: Int, val accent: Int)

    private class Wanted(val url: String, val disposition: String?, val mime: String?, val linked: String?) {
        /** From the page's server, rather than something the page made and holds itself. */
        val fetched get() = url.startsWith("http")
    }

    private class Run(val wanted: Wanted, val source: FileSource, var name: String) {
        @Volatile var stopped = false
    }

    private val main = Handler(Looper.getMainLooper())
    private val made = PreviewPageFiles(page, origin) { offered(it, null, null) }
    private var run: Run? = null
    private var asking: Wanted? = null
    private val waiting = ArrayDeque<Wanted>()
    private var touched = 0L
    private var spent = true
    /** Where the page last sent something, rather than only asked. Filled as requests leave, on their own threads. */
    private val sent = Collections.synchronizedSet(LinkedHashSet<String>())
    private var question: AlertDialog? = null

    private val density = activity.resources.displayMetrics.density
    private fun px(dp: Int) = (dp * density).toInt()

    private val heading = TextView(activity).apply {
        textSize = 15f
        typeface = Typeface.DEFAULT_BOLD
        setTextColor(colors.ink)
        maxLines = 3
        ellipsize = TextUtils.TruncateAt.END
        accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
    }
    private val detail = TextView(activity).apply {
        textSize = 14f
        setTextColor(colors.ink)
    }
    private val action = Button(activity, null, android.R.attr.borderlessButtonStyle).apply {
        isAllCaps = false
        textSize = 16f
        setTextColor(colors.accent)
        minHeight = px(48)
    }
    private val away = icon(R.drawable.preview_close, DISMISS)
    private val progress = ProgressBar(activity, null, android.R.attr.progressBarStyleHorizontal).apply {
        max = 1000
        progressTintList = ColorStateList.valueOf(colors.accent)
        indeterminateTintList = ColorStateList.valueOf(colors.accent)
        progressBackgroundTintList = ColorStateList.valueOf(colors.line)
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    val strip = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        visibility = View.GONE
        val words = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, px(8), 0, px(8))
            addView(heading)
            addView(detail)
        }
        val row = LinearLayout(activity).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = px(56)
            setPadding(px(16), 0, px(4), 0)
            addView(words, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            addView(action)
            addView(away, LinearLayout.LayoutParams(px(48), px(48)))
        }
        addView(
            View(activity).apply { setBackgroundColor(colors.line) },
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 1),
        )
        addView(progress, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, px(4)))
        addView(row)
    }

    init {
        page.setDownloadListener { url, _, disposition, mime, _ -> offered(url, disposition, mime, url.substringBefore('#') in sent) }
    }

    /**
     * A real touch or key in the preview, [begins] when it is a new one. The page cannot make
     * one. The rest of a touch that already started a download doesn't start another.
     */
    fun touched(begins: Boolean) {
        if (begins) spent = false
        if (!spent) touched = SystemClock.elapsedRealtime()
    }

    /** A request the page is making of its own server. Called on any thread. */
    fun requested(url: String, method: String) {
        val address = url.substringBefore('#')
        synchronized(sent) {
            sent.remove(address)
            if (method == "GET" || method == "HEAD") return
            sent.add(address)
            if (sent.size > 32) sent.remove(sent.first())
        }
    }

    private fun offered(url: String, disposition: String?, mime: String?, answersForm: Boolean = false) {
        settled()
        if (!url.startsWith("$origin/") && !url.startsWith("blob:$origin/") && !url.startsWith("data:")) {
            briefly("This file isn’t part of the private preview, so it can’t be saved from here.")
            return
        }
        val wanted = Wanted(url, disposition?.ifBlank { null }, mime?.ifBlank { null }, made.nameFor(url))
        // One tap can make two files, and what a page made it may not make again. So its next
        // one waits its turn, and is asked about.
        val queues = run?.let { !it.wanted.fetched } ?: (asking != null && !fresh())
        if (queues && !answersForm) {
            if (waiting.size < MAX_WAITING) waiting += wanted
            else briefly("This page wants to download too many files at once. Some were skipped.")
            return
        }
        run?.let {
            briefly("One download at a time. ${it.name} is still downloading.")
            return
        }
        // One touch starts one download. Anything more is the page's own doing, so it asks.
        val chosen = fresh()
        touched = 0
        spent = true
        when {
            // The web view reports only the address. Asking it again, without what the form
            // sent, could bring some other file and call it this one.
            answersForm -> show(
                "Couldn’t download ${nameOf(wanted, null)}",
                "The page makes this file from a form, and this app can’t save those yet.",
                "OK", ::next, null,
            )
            chosen -> begin(wanted)
            else -> ask(wanted, null)
        }
    }

    private fun fresh() = touched != 0L && SystemClock.elapsedRealtime() - touched < CHOSEN_MS

    private fun ask(wanted: Wanted, more: String?) {
        // What the page made has no name to show until it is read.
        val what = if (wanted.fetched || wanted.linked != null) nameOf(wanted, null) else if (more == null) "a file it made" else "another file"
        show("This page wants to download $what", more, "Download", { begin(wanted) }, "Don’t download")
        asking = wanted
    }

    /** What is on the strip is done with: the next file waiting, or nothing. */
    private fun next(more: String? = null) {
        val wanted = waiting.removeFirstOrNull()
        if (wanted == null) strip.visibility = View.GONE else ask(wanted, more)
    }

    private fun nameOf(wanted: Wanted, incoming: Incoming?): String {
        val mime = incoming?.mime ?: wanted.mime
        return downloadName(
            incoming?.disposition ?: wanted.disposition,
            incoming?.suggested ?: wanted.linked,
            wanted.url,
            mime,
        ) { if (it == UNKNOWN) null else MimeTypeMap.getSingleton().getExtensionFromMimeType(it) }
    }

    private fun begin(wanted: Wanted) {
        val source =
            if (wanted.fetched) {
                val port = origin.substringAfterLast(':').toInt()
                PreviewFetch(port, origin, page.settings.userAgentString) { CookieManager.getInstance().getCookie(it) }
            } else made.source()
        val started = Run(wanted, source, nameOf(wanted, null)).also { run = it }
        show("Downloading ${started.name}", "Starting…", "Cancel", ::cancel, null, running = true)
        progress.isIndeterminate = true
        thread(name = "preview-download") { save(started) }
    }

    private fun save(run: Run) {
        var id: String? = null
        try {
            val incoming = run.source.open(run.wanted.url)
            val name = nameOf(run.wanted, incoming)
            // The name decides the type: a server that calls an app package plain bytes would
            // otherwise leave it with nothing to open it.
            val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase()) ?: UNKNOWN
            incoming.size?.let {
                if (it > Downloads.MAX_SIZE) throw DownloadFailure(TOO_LARGE)
                if (it > StatFs(Environment.getExternalStorageDirectory().path).availableBytes) throw DownloadFailure(FULL)
            }
            onMain(run) {
                run.name = name
                write(heading, "Downloading $name")
            }
            val opened = storing { files.start(name, type, incoming.size) }.also { id = it }
            val buffer = ByteArray(Downloads.MAX_CHUNK)
            var written = 0L
            var told = 0L
            while (true) {
                val count = incoming.body.read(buffer)
                if (count < 0) break
                written += count
                if (written > Downloads.MAX_SIZE) throw DownloadFailure(TOO_LARGE)
                storing { files.write(opened, if (count == buffer.size) buffer else buffer.copyOf(count)) }
                val now = SystemClock.elapsedRealtime()
                if (now - told >= 200) {
                    told = now
                    val so = written
                    onMain(run) { progressed(so, incoming.size) }
                }
            }
            if (run.stopped) throw IOException("stopped")
            val saved = storing { files.publish(opened) }
            main.post {
                // Cancelled in the instant it was finishing: the person was told it stopped.
                if (run.stopped) thread { runCatching { activity.contentResolver.delete(saved.uri, null, null) } }
                else finished { saved(saved, type, written) }
            }
        } catch (e: Exception) {
            id?.let { runCatching { files.cancel(it) } }
            onMain(run) { finished { failed(run, reason(e)) } }
        } finally {
            run.source.stop()
        }
    }

    private inline fun <T> storing(work: () -> T): T =
        try {
            work()
        } catch (e: Exception) {
            val full = generateSequence<Throwable>(e) { it.cause }.any { it is ErrnoException && it.errno == OsConstants.ENOSPC }
            throw DownloadFailure(if (full) FULL else "This phone couldn’t save it. Try again.")
        }

    private fun reason(e: Exception): String =
        when (e) {
            is DownloadFailure -> e.message.orEmpty()
            is SocketTimeoutException -> "The computer stopped sending it. Check your connection, then try again."
            is IOException -> "The connection to the computer was lost. Check it, then try again."
            else -> "This phone couldn’t save it. Try again."
        }

    private fun onMain(of: Run, work: () -> Unit) {
        main.post { if (run === of && !of.stopped) work() }
    }

    private fun progressed(written: Long, size: Long?) {
        if (size != null && size > 0) {
            progress.isIndeterminate = false
            progress.progress = (written * 1000 / size).toInt()
            detail.text = "${readable(written)} of ${readable(size)}"
        } else detail.text = "${readable(written)} so far"
    }

    private fun readable(bytes: Long) = Formatter.formatShortFileSize(activity, bytes)

    private inline fun finished(next: () -> Unit) {
        run = null
        // Its question no longer has an answer: there is nothing left to stop.
        question?.dismiss()
        next()
    }

    private fun saved(file: Downloads.Saved, type: String, size: Long) {
        if (waiting.isNotEmpty()) return next("${file.name} is saved in Downloads.")
        val where = "In Downloads, ${readable(size)}"
        // Without permission to install apps, opening one would do nothing. Downloads can.
        if (type == APP && BuildConfig.PLAY_CHANNEL) {
            show("${file.name} saved", where, "Show in Downloads", { launch(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)) }, DISMISS)
            return
        }
        val open = Intent(Intent.ACTION_VIEW).setDataAndType(file.uri, type).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        show("${file.name} saved", where, "Open", { launch(open) }, DISMISS)
    }

    private fun launch(intent: Intent) {
        try {
            activity.startActivity(intent)
        } catch (_: ActivityNotFoundException) {
            write(detail, "In Downloads. No app on this phone can open it.")
        } catch (_: SecurityException) {
            write(detail, "In Downloads. This phone wouldn’t open it from here.")
        }
    }

    private fun failed(run: Run, why: String) =
        show("Couldn’t download ${run.name}", why, "Try again", { begin(run.wanted) }, DISMISS)

    private fun show(
        what: String,
        more: String?,
        does: String,
        act: () -> Unit,
        close: String?,
        running: Boolean = false,
    ) {
        asking = null
        // Said once as each stage begins, never at every step of the progress.
        detail.accessibilityLiveRegion =
            if (running) View.ACCESSIBILITY_LIVE_REGION_NONE else View.ACCESSIBILITY_LIVE_REGION_POLITE
        strip.visibility = View.VISIBLE
        write(heading, what)
        write(detail, more)
        detail.visibility = if (more == null) View.GONE else View.VISIBLE
        action.text = does
        action.setOnClickListener { act() }
        away.visibility = if (close == null) View.GONE else View.VISIBLE
        away.contentDescription = close
        away.tooltipText = close
        away.setOnClickListener { if (asking != null) refuse() else next() }
        progress.visibility = if (running) View.VISIBLE else View.GONE
        // A phone that goes to sleep drops the connection the file is coming over.
        strip.keepScreenOn = running
    }

    /**
     * New words that take as many lines as the old ones don't ask to be measured again. If the
     * button beside them then changes width, Android reuses a height from some earlier words,
     * and the last line is cut off.
     */
    private fun write(line: TextView, words: String?) {
        line.text = words
        line.requestLayout()
    }

    /** No to this one is no to the rest the page has lined up. */
    private fun refuse() {
        waiting.clear()
        asking = null
        strip.visibility = View.GONE
    }

    private fun cancel() {
        stop()
        refuse()
        strip.keepScreenOn = false
        briefly("Download canceled.")
    }

    private fun stop() {
        val stopping = run ?: return
        stopping.stopped = true
        run = null
        // Closing a connection can wait on the network, which the main thread must not.
        thread { stopping.source.stop() }
    }

    /** Whether [leave] would ask first. */
    val asks get() = run?.name != null

    /** Runs [close] at once, unless that would lose a file on its way: then it asks first. */
    fun leave(close: () -> Unit) {
        val name = run?.name ?: return close()
        if (question?.isShowing == true) return
        question = AlertDialog.Builder(activity)
            .setTitle("Stop this download?")
            .setMessage("$name is still downloading. Closing the preview stops it.")
            .setNegativeButton("Keep downloading", null)
            .setPositiveButton("Close and stop") { _, _ ->
                stop()
                close()
            }
            .show()
    }

    /** The preview has closed, whatever closed it. */
    fun dispose() {
        question?.dismiss()
        run?.name?.let {
            stop()
            Toast.makeText(activity, "$it wasn’t saved, because the preview closed.", Toast.LENGTH_LONG).show()
        }
        page.setDownloadListener(null)
        made.dispose()
    }

    private companion object {
        /** How long after a touch a download still counts as asked for: a page may prepare it first. */
        const val CHOSEN_MS = 10_000L
        /** With the one under way, as many as the page's script holds on to. */
        const val MAX_WAITING = 3
        const val UNKNOWN = "application/octet-stream"
        const val APP = "application/vnd.android.package-archive"
        const val DISMISS = "Dismiss"
        const val TOO_LARGE = "It’s larger than 1 GB, the most this app can save."
        const val FULL = "There isn’t enough free space on this phone. Free some, then try again."
    }
}
