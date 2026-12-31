// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.webkit.WebView
import androidx.activity.result.ActivityResult
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.lifecycle.Lifecycle
import app.tauri.PermissionState
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.Permission
import app.tauri.annotation.PermissionCallback
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.util.UUID
import java.util.concurrent.Executors

@InvokeArg
internal class EventArgs {
    lateinit var events: Channel
}

@TauriPlugin(
    permissions =
        [
            Permission(strings = [Manifest.permission.RECORD_AUDIO], alias = "microphone"),
            Permission(strings = [Manifest.permission.POST_NOTIFICATIONS], alias = "notifications"),
            Permission(strings = [Manifest.permission.CAMERA], alias = "camera"),
        ]
)
class DevicePlugin(first: Activity) : Plugin(first) {
    // Tauri keeps this plugin for the whole process, while Android can replace
    // the screen under it: after a configuration change it cannot absorb, such
    // as the first moments after the phone starts, or when the app reopens
    // while the alert service kept the process. Window work follows the newest
    // screen, and nothing the process needs closes with an old one.
    @Volatile private var activity: Activity = first
    private var handled: Intent? = null
    private val io = Executors.newFixedThreadPool(2)
    private val microphone = Microphone()
    private val shares = SharedFiles(activity)
    private val downloads = Downloads(activity)
    private val clips = ClipTrimmer(activity)
    private val previews = PreviewBrowser(downloads) { activity }
    private val live: LiveMedia = LiveMedia(
        microphone, { foreground }, { it === activity && appLock.allowsLiveMedia() }, { web },
    )
    private val feedback: FeedbackRecorder = FeedbackRecorder(first.cacheDir, io, microphone) { screen ->
        screen === activity && foreground && !appLock.state().optBoolean("locked")
    }
    private val reports: Reports = Reports({ activity }, { foreground && !appLock.state().optBoolean("locked") }, io)
    private val notifications = Notifications(activity)
    private val links = AppLinks()
    private val update = if (BuildConfig.PLAY_CHANNEL) null else AppUpdate(activity.applicationContext)
    private var updateOpened: String? = null
    private val appLock: AppLock =
        AppLock(
            activity,
            { event ->
                val locked = event.optJSONObject("state")?.optBoolean("locked") == true
                if (locked) {
                    live.close()
                    reports.pause()
                    feedback.pause()
                    previews.close()
                } else reports.resume()
                // Locked, the screen shows no alerts: the watcher raises them.
                AlertWatcher.screen = foreground && !locked
                events?.send(event)
            },
            { invoke, intent -> startActivityForResult(invoke, intent, "lockCredential") },
            // Paced, it can take some seconds: on its own thread, and again
            // later should the process end first.
            {
                AlertRedaction.schedule(activity)
                Thread { runCatching { notifications.redact() } }.start()
            },
        )
    private var shell: Shell? = null
    private var web: WebView? = null
    private var events: Channel? = null
    private val windowLayout = WindowLayout { event -> events?.send(event) }
    @Volatile private var foreground = true
    // Both fields belong to the current activity and are only used on the UI thread.
    private data class LocalNetworkRequest(val invoke: Invoke, val hadRationale: Boolean)
    private var localNetworkPrompt: LocalNetworkRequest? = null
    private var localNetworkLauncher: ActivityResultLauncher<Array<String>>? = null
    private var notificationPrompt = false
    private var notificationHadRationale = false
    private val preferences =
        activity.getSharedPreferences("device-preferences", Activity.MODE_PRIVATE)
    // The scan waiting for the scanner's result, and whether this screen has
    // left the front since the scanner was launched.
    private var scanning: Invoke? = null
    private var scannerShown = false
    private var microphonePermissionRequest: Invoke? = null
    private var microphonePermissionReady = false

    override fun load(webView: WebView) {
        loaded = this
        if (!BuildConfig.PLAY_CHANNEL) {
            AppUpdate.listener = { event -> activity.runOnUiThread { events?.send(JSObject(event.toString())) } }
        }
        bind(activity, webView)
        // The plugin may load after the screen's first onResume.
        AlertWatcher.screen =
            (activity as? AppCompatActivity)?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.RESUMED) == true &&
                !appLock.state().optBoolean("locked")
        AlertWatcher.screenAlive = true
        // Notifications come from the watcher whenever the app runs; the
        // service keeps it running once the app closes.
        if (AlertService.wanted(activity)) AlertService.start(activity)
        AlertWatcher.startHere(activity)
        AlertCheck.schedule(activity)
    }

    private fun bind(screen: Activity, webView: WebView) {
        if (activity !== screen || web !== webView) live.close()
        if (activity !== screen) releaseLocalNetworkRequest()
        AlertWatcher.attach(screen)
        reports.pause()
        if (activity !== screen) cancelMicRequest()
        if (web != null && web !== webView) feedback.destroy()
        activity = screen
        web = webView
        shell = Shell(screen, webView)
        windowLayout.attach(screen, webView)
        foreground = (screen as? AppCompatActivity)?.lifecycle?.currentState?.isAtLeast(Lifecycle.State.RESUMED) == true
        appLock.attach(screen)
        reports.resume()
        // A relaunched screen keeps the intent its predecessor already handled.
        if (screen.intent !== handled) receive(screen.intent)
    }

    override fun onNewIntent(intent: Intent) {
        receive(intent)
    }

    private fun receive(intent: Intent) {
        handled = intent
        links.accept(intent)
        notifications.accept(intent)
        if (!BuildConfig.PLAY_CHANNEL) {
            intent.getStringExtra(AppUpdate.OPEN)?.let {
                intent.removeExtra(AppUpdate.OPEN)
                updateOpened = it
            }
        }
        io.execute {
            shares.accept(intent)
            activity.runOnUiThread { flushEvents() }
        }
    }

    private fun flushEvents() {
        val target = events ?: return
        for (url in links.drain()) target.send(JSObject().put("type", "appLink").put("url", url) as JSObject)
        val pending = shares.pending()
        if (pending.length() > 0)
            target.send(JSObject().put("type", "shared").put("items", pending) as JSObject)
        notifications.takeOpen()?.let {
            target.send(
                JSObject().put("type", "notificationOpen").put("notification", it) as JSObject
            )
        }
        updateOpened?.let {
            updateOpened = null
            val route = JSObject().put("kind", "app_update").put("profileId", it)
            val note = JSObject().put("id", "app-update").put("route", route)
            target.send(JSObject().put("type", "notificationOpen").put("notification", note) as JSObject)
        }
    }

    override fun onPause(activity: AppCompatActivity) {
        if (activity !== this.activity) return
        if (scanning != null) scannerShown = true
        foreground = false
        live.pause()
        feedback.pause(allowPermission = true)
        reports.pause()
        appLock.pause()
        AlertWatcher.screen = false
        shell?.awake(false)
        events?.send(JSObject().put("type", "background") as JSObject)
    }

    override fun onResume(activity: AppCompatActivity) {
        if (activity !== this.activity) return
        // The scanner's result reaches this screen before it resumes. Back in
        // front after the scanner showed, with no result, the scanner is gone:
        // it isn't left marked open, and the scan doesn't wait for ever.
        scanning?.takeIf { scannerShown }?.let {
            scanning = null
            it.reject("The scanner closed without reading a code. Scan again.")
        }
        appLock.resume()
        foreground = true
        live.resume()
        feedback.resume()
        reports.resume()
        AlertWatcher.screen = !appLock.state().optBoolean("locked")
        // Without Unrestricted battery use, Android stops the service soon
        // after the app leaves the screen; it runs again while the app is open.
        if (AlertService.wanted(activity) && !AlertWatcher.running()) AlertService.start(activity)
        if (!AlertWatcher.running()) AlertWatcher.startHere(activity)
        // Also retry after the person grants Local Network in Android Settings.
        if (AlertWatcher.localNetworkAllowed()) clearLocalNetworkPromptBlock()
        AlertWatcher.retry()
        shell?.apply()
        windowLayout.refresh()
        events?.send(JSObject().put("type", "foreground") as JSObject)
        if (microphonePermissionReady) finishMicRequest(Microphone.hasPermission(activity))
    }

    override fun onStop(activity: AppCompatActivity) {
        if (activity !== this.activity) return
        // A permission or system dialog can pause an activity without stopping it.
        // A stopped activity is no longer watching the computer or recording.
        feedback.pause()
        microphone.interrupt("Recording stopped when the app left the foreground.")
        microphone.cancelPending()
        events?.send(JSObject().put("type", "stopped") as JSObject)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        live.rotate()
        shell?.configure(newConfig)
        windowLayout.refresh()
    }

    override fun onDestroy(activity: AppCompatActivity) {
        // A screen that was already replaced takes nothing of its successor's with it.
        if (activity !== this.activity) return
        foreground = false
        live.close()
        feedback.destroy()
        releaseLocalNetworkRequest()
        reports.pause()
        previews.close()
        io.execute { clips.close() }
        appLock.destroy()
        microphone.shutdown()
        cancelMicRequest()
        AlertWatcher.screenAlive = false
        // The next screen's app registers its own listener.
        windowLayout.detach()
        events = null
    }

    private fun work(invoke: Invoke, message: String, action: () -> Any?) {
        io.execute {
            try {
                val result = action()
                if (result == null) invoke.resolve() else invoke.resolveObject(result)
            } catch (_: Exception) {
                invoke.reject(message)
            }
        }
    }

    @Command
    fun keyCreate(invoke: Invoke) =
        work(invoke, "The phone could not create a protected device key.") {
            mapOf("publicKey" to Keys.create(invoke.getArgs().getString("alias")))
        }

    @Command
    fun keySign(invoke: Invoke) =
        work(invoke, "The phone could not sign with its protected device key.") {
            val a = invoke.getArgs()
            mapOf(
                "signature" to
                    Keys.sign(a.getString("alias"), Keys.decode(a.getString("transcript")))
            )
        }

    @Command
    fun keyWrap(invoke: Invoke) =
        work(invoke, "Android Keystore could not protect the device key.") {
            val a = invoke.getArgs()
            mapOf("sealed" to Keys.wrap(a.getString("alias"), Keys.decode(a.getString("seed"))))
        }

    @Command
    fun keyUnwrap(invoke: Invoke) =
        work(invoke, "The protected device key is unavailable. Pair again on the computer.") {
            val a = invoke.getArgs()
            val seed = Keys.unwrap(a.getString("alias"), Keys.decode(a.getString("sealed")))
            try {
                mapOf("seed" to Keys.encode(seed))
            } finally {
                seed.fill(0)
            }
        }

    @Command
    fun keyDelete(invoke: Invoke) =
        work(invoke, "The phone could not remove its device key.") {
            Keys.delete(invoke.getArgs().getString("alias"))
            null
        }

    @Command
    fun micRequest(invoke: Invoke) {
        activity.runOnUiThread {
            when {
                !foreground -> invoke.reject("Open the app before requesting microphone access.")
                microphonePermissionRequest != null ->
                    invoke.reject("Finish the current microphone permission request first.")
                Microphone.hasPermission(activity) -> invoke.resolveObject(mapOf("granted" to true))
                else -> {
                    microphonePermissionRequest = invoke
                    try {
                        requestPermissionForAlias("microphone", invoke, "micPermission")
                    } catch (_: Exception) {
                        cancelMicRequest()
                    }
                }
            }
        }
    }

    @PermissionCallback
    fun micPermission(invoke: Invoke) {
        if (microphonePermissionRequest !== invoke) return
        val granted = Microphone.hasPermission(activity)
        // Android may deliver the permission result before onResume. Don't let the app begin
        // a control session while the permission prompt still has it paused.
        if (!foreground) microphonePermissionReady = true
        else finishMicRequest(granted)
    }

    private fun finishMicRequest(granted: Boolean) {
        val request = microphonePermissionRequest
        microphonePermissionRequest = null
        microphonePermissionReady = false
        request?.resolveObject(mapOf("granted" to granted))
    }

    private fun cancelMicRequest() {
        val request = microphonePermissionRequest
        microphonePermissionRequest = null
        microphonePermissionReady = false
        request?.reject("The phone could not finish requesting microphone access.")
    }

    @Command
    fun micStart(invoke: Invoke) {
        if (!foreground) {
            invoke.reject("Open the app before recording.")
            return
        }
        val context = activity.applicationContext
        if (!Microphone.hasPermission(context)) {
            invoke.reject("Microphone permission was denied. Typing is still available.")
            return
        }
        val expected = microphone.prepare()
        if (expected == null) {
            invoke.reject("Stop the other recording before starting live speech.")
            return
        }
        work(
            invoke,
            "The microphone could not start. Check its permission and whether another app is recording.",
        ) {
            check(foreground)
            microphone.start(context, invoke.getArgs().getLong("linkId"), expected)
            null
        }
    }

    @Command
    fun micRead(invoke: Invoke) =
        work(invoke, "The microphone was interrupted.") {
            microphone.read(invoke.getArgs().getLong("linkId"))
        }

    @Command
    fun micStop(invoke: Invoke) =
        work(invoke, "The microphone could not finish recording.") {
            val a = invoke.getArgs()
            mapOf(
                "pcm" to
                    Keys.encode(microphone.stop(a.getLong("linkId"), a.optBoolean("drain", false)))
            )
        }

    @Command
    fun shareText(invoke: Invoke) {
        val text = invoke.getArgs().getString("text")
        activity.runOnUiThread {
            try {
                val intent = Intent(Intent.ACTION_SEND).apply {
                    type = "text/plain"
                    putExtra(Intent.EXTRA_TEXT, text)
                }
                activity.startActivity(Intent.createChooser(intent, "Send steps to your computer"))
                invoke.resolve()
            } catch (_: Exception) {
                invoke.reject("The phone could not open the share sheet.")
            }
        }
    }

    @Command
    fun windowLayout(invoke: Invoke) {
        activity.runOnUiThread { windowLayout.snapshot { invoke.resolve(it) } }
    }

    @Command
    fun events(invoke: Invoke) {
        val channel = invoke.parseArgs(EventArgs::class.java).events
        activity.runOnUiThread {
            events = channel
            shares.ready()
            shell?.apply()
            windowLayout.replay()
            flushEvents()
            invoke.resolve()
        }
    }

    @Command
    fun sharedRead(invoke: Invoke) =
        work(invoke, "The shared file is no longer available.") {
            val a = invoke.getArgs()
            mapOf("bytes" to Keys.encode(shares.read(a.getString("id"), a.getLong("offset"))))
        }

    @Command
    fun sharedAck(invoke: Invoke) =
        work(invoke, "The phone could not finish importing this shared item.") {
            shares.acknowledge(invoke.getArgs().getString("id"))
            null
        }

    @Command
    fun saveBegin(invoke: Invoke) =
        work(
            invoke,
            "The phone could not create this download. Check its name and available storage.",
        ) {
            val a = invoke.getArgs()
            mapOf(
                "id" to downloads.begin(a.getString("name"), a.getString("mime"), a.getLong("size"))
            )
        }

    @Command
    fun saveChunk(invoke: Invoke) =
        work(invoke, "The phone could not write this download.") {
            val a = invoke.getArgs()
            downloads.write(a.getString("id"), Keys.decode(a.getString("bytes")))
            null
        }

    @Command
    fun saveFinish(invoke: Invoke) =
        work(invoke, "The download is incomplete or could not be saved.") {
            mapOf("savedAs" to downloads.finish(invoke.getArgs().getString("id")))
        }

    @Command
    fun saveCancel(invoke: Invoke) =
        work(invoke, "The phone could not remove the incomplete download.") {
            downloads.cancel(invoke.getArgs().getString("id"))
            null
        }

    /**
     * Which of a computer's offered apps this one can update to, if any, and
     * what Android will ask first. With `openSettings`, a phone that doesn't
     * yet let this app install apps opens Android's setting for it, so no
     * install starts before the person has allowed it.
     */
    @Command
    fun appUpdateCheck(invoke: Invoke) {
        if (BuildConfig.PLAY_CHANNEL) {
            invoke.reject("Google Play updates this app.")
            return
        }
        val args = invoke.getArgs()
        if (args.optBoolean("openSettings", false) && !AppUpdate.allowed(activity)) {
            if (!foreground) {
                invoke.reject("Open the app before allowing it to install updates.")
                return
            }
            try {
                activity.startActivity(
                    Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES)
                        .setData(Uri.parse("package:${activity.packageName}"))
                )
            } catch (_: Exception) {
                invoke.reject("Android’s Install unknown apps setting could not be opened.")
                return
            }
        }
        io.execute {
            try {
                val offers = args.optJSONArray("offers") ?: org.json.JSONArray()
                invoke.resolve(
                    JSObject()
                        .put("offer", AppUpdate.matching(activity, offers) ?: org.json.JSONObject.NULL)
                        .put("version", AppUpdate.identity(activity).getString("version"))
                        .put("allowed", AppUpdate.allowed(activity))
                        .put("asks", AppUpdate.confirms(activity)) as JSObject
                )
            } catch (_: Exception) {
                invoke.reject("The phone couldn’t check this app’s version.")
            }
        }
    }

    private fun updateWork(invoke: Invoke, action: (AppUpdate) -> Any?) {
        val updater = update
        if (updater == null) {
            invoke.reject("Google Play updates this app.")
            return
        }
        io.execute {
            try { val result = action(updater); if (result == null) invoke.resolve() else invoke.resolveObject(result) }
            catch (error: UpdateFailure) { invoke.reject(error.message) }
            catch (_: Exception) { invoke.reject("The phone couldn’t take the update. Check its free storage and try again.") }
        }
    }
    @Command fun appUpdateBegin(invoke: Invoke) = updateWork(invoke) { update ->
        val args = invoke.getArgs()
        update.begin(args.getLong("size"), args.getString("sha256"))
        AppUpdate.from(activity, args.getString("profileId"))
        null
    }
    @Command fun appUpdateChunk(invoke: Invoke) = updateWork(invoke) { update ->
        update.write(Keys.decode(invoke.getArgs().getString("bytes")))
        null
    }
    @Command fun appUpdateCommit(invoke: Invoke) = updateWork(invoke) { update ->
        update.commit()
        null
    }
    @Command fun appUpdateCancel(invoke: Invoke) = updateWork(invoke) { update ->
        update.cancel()
        null
    }

    @Command
    fun notify(invoke: Invoke) {
        if (notificationState() != "granted") {
            invoke.reject("Task alerts are off.")
            return
        }
        showNotification(invoke)
    }

    /** Clears alerts answered elsewhere, whichever of the app and the watcher raised them. */
    @Command
    fun cancelNotifications(invoke: Invoke) {
        val ids = invoke.getArgs().optJSONArray("ids")
        for (i in 0 until (ids?.length() ?: 0)) ids?.optString(i)?.takeIf { it.isNotEmpty() }?.let(notifications::cancel)
        invoke.resolve()
    }

    private fun notificationState(): String {
        if (Build.VERSION.SDK_INT >= 33) {
            val permission = getPermissionState("notifications")
            if (permission != PermissionState.GRANTED) {
                val rationale = ActivityCompat.shouldShowRequestPermissionRationale(
                    activity, Manifest.permission.POST_NOTIFICATIONS,
                )
                // Tauri caches DENIED even when the first prompt is swiped away.
                // Preserve that distinction; a second denial removes the rationale.
                val blocked = preferences.getBoolean(
                    "notificationPromptBlocked", permission == PermissionState.DENIED,
                )
                return if (rationale || permission == PermissionState.PROMPT || !blocked) "promptable" else "blocked"
            }
        }
        return if (notifications.enabled()) "granted" else "blocked"
    }

    private fun localNetworkRationale(screen: Activity): Boolean =
        ActivityCompat.shouldShowRequestPermissionRationale(screen, Manifest.permission.ACCESS_LOCAL_NETWORK)

    private fun clearLocalNetworkPromptBlock() {
        if (preferences.contains(LOCAL_NETWORK_PROMPT_BLOCKED)) {
            preferences.edit().remove(LOCAL_NETWORK_PROMPT_BLOCKED).apply()
        }
    }

    private fun localNetworkBlocked(screen: Activity, rationale: Boolean): Boolean {
        // Android reports no rationale both before the first request and after
        // the last refusal. Only remember blocking after a confirmed refusal.
        if (rationale) clearLocalNetworkPromptBlock()
        return screen.packageManager.isPermissionRevokedByPolicy(
            Manifest.permission.ACCESS_LOCAL_NETWORK, screen.packageName,
        ) || (!rationale && preferences.getBoolean(LOCAL_NETWORK_PROMPT_BLOCKED, false))
    }

    @Command
    fun localNetworkPromptState(invoke: Invoke) {
        activity.runOnUiThread {
            val screen = activity
            val state = when {
                AlertWatcher.localNetworkAllowed() -> {
                    clearLocalNetworkPromptBlock()
                    "granted"
                }
                localNetworkBlocked(screen, localNetworkRationale(screen)) -> "blocked"
                else -> "promptable"
            }
            invoke.resolveObject(state)
        }
    }

    @Command
    fun requestLocalNetwork(invoke: Invoke) {
        val screen = activity as? AppCompatActivity
        if (screen == null) {
            invoke.resolveObject(if (AlertWatcher.localNetworkAllowed()) "granted" else "not_shown")
            return
        }
        screen.runOnUiThread {
            if (localNetworkPrompt != null || !foreground || screen !== activity ||
                !screen.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED) || screen.isFinishing || screen.isDestroyed
            ) {
                invoke.resolveObject("not_shown")
                return@runOnUiThread
            }
            if (AlertWatcher.localNetworkAllowed()) {
                clearLocalNetworkPromptBlock()
                invoke.resolveObject("granted")
                return@runOnUiThread
            }
            try {
                val hadRationale = localNetworkRationale(screen)
                if (localNetworkBlocked(screen, hadRationale)) {
                    invoke.resolveObject("not_shown")
                    return@runOnUiThread
                }
                // Tauri's permission callback drops the raw result and is shared
                // with other permissions. Keep our own launcher and key, scoped
                // to this Activity; a result for a destroyed screen is not ours.
                val launcher = localNetworkLauncher ?: screen.activityResultRegistry.register(
                    "ophio.local-network.${UUID.randomUUID()}",
                    ActivityResultContracts.RequestMultiplePermissions(),
                ) { result ->
                    finishLocalNetworkRequest(screen, result[Manifest.permission.ACCESS_LOCAL_NETWORK])
                }.also { localNetworkLauncher = it }
                localNetworkPrompt = LocalNetworkRequest(invoke, hadRationale)
                launcher.launch(arrayOf(Manifest.permission.ACCESS_LOCAL_NETWORK))
            } catch (_: Exception) {
                localNetworkPrompt = null
                invoke.resolveObject("not_shown")
            }
        }
    }

    private fun finishLocalNetworkRequest(screen: Activity, raw: Boolean?) {
        if (screen !== activity) return
        val request = localNetworkPrompt ?: return
        localNetworkPrompt = null
        if (screen.isFinishing || screen.isDestroyed) {
            request.invoke.resolveObject("not_shown")
            return
        }
        val granted = AlertWatcher.localNetworkAllowed()
        val rationale = !granted && localNetworkRationale(screen)
        val result = localNetworkRequestResult(granted, raw, request.hadRationale, rationale)
        when (result) {
            "granted" -> {
                clearLocalNetworkPromptBlock()
                AlertWatcher.retry()
            }
            "denied" -> if (!rationale) {
                preferences.edit().putBoolean(LOCAL_NETWORK_PROMPT_BLOCKED, true).apply()
            }
        }
        request.invoke.resolveObject(result)
    }

    private fun releaseLocalNetworkRequest() {
        localNetworkLauncher?.unregister()
        localNetworkLauncher = null
        val request = localNetworkPrompt
        localNetworkPrompt = null
        request?.invoke?.resolveObject("not_shown")
    }

    @Command
    fun localNetworkSettings(invoke: Invoke) {
        val screen = activity
        screen.runOnUiThread {
            if (!foreground || screen !== activity || screen.isFinishing || screen.isDestroyed) {
                invoke.reject("Open the app before changing local network access.")
                return@runOnUiThread
            }
            try {
                screen.startActivity(
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", screen.packageName, null))
                )
                invoke.resolve()
            } catch (_: Exception) {
                invoke.reject("Android’s app settings could not be opened.")
            }
        }
    }

    @Command
    fun notificationState(invoke: Invoke) {
        invoke.resolveObject(notificationState())
    }

    @Command
    fun notificationSettings(invoke: Invoke) {
        if (!foreground) {
            invoke.reject("Open the app before changing task alerts.")
            return
        }
        try {
            activity.startActivity(
                Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, activity.packageName)
            )
            invoke.resolve()
        } catch (_: Exception) {
            invoke.reject("Android’s notification settings could not be opened.")
        }
    }

    @Command
    fun requestNotifications(invoke: Invoke) {
        if (!foreground || notificationPrompt) {
            invoke.reject("Open the app and finish the current permission request first.")
            return
        }
        when (notificationState()) {
            "granted" -> { invoke.resolve(); return }
            "blocked" -> {
                invoke.reject("Task alerts are blocked in Android settings.")
                return
            }
        }
        // Every way in has already said why, so Android's own prompt comes next.
        notificationPrompt = true
        notificationHadRationale = ActivityCompat.shouldShowRequestPermissionRationale(
            activity, Manifest.permission.POST_NOTIFICATIONS,
        )
        requestPermissionForAlias("notifications", invoke, "notificationPermission")
    }

    @PermissionCallback
    fun notificationPermission(invoke: Invoke) {
        notificationPrompt = false
        val blocked = notificationHadRationale &&
            getPermissionState("notifications") != PermissionState.GRANTED &&
            !ActivityCompat.shouldShowRequestPermissionRationale(
                activity, Manifest.permission.POST_NOTIFICATIONS,
            )
        preferences.edit().putBoolean("notificationPromptBlocked", blocked).apply()
        // A declined or dismissed prompt is a permission state, not a delivery error.
        invoke.resolve()
    }

    /**
     * The app's own alerts stop where the shade has no room, as the
     * watcher's wait for it: both take room in turn. One answered while it
     * waits to post is not posted, and the app is told it was cleared.
     */
    private fun showNotification(invoke: Invoke) {
        val since = notifications.clears()
        io.execute {
            val posted =
                try {
                    val a = invoke.getArgs()
                    check(notifications.enabled())
                    notifications.show(
                        a.getString("id"),
                        a.getString("title"),
                        a.getString("body"),
                        a.opt("route"),
                        a.opt("category") as? String,
                        a.opt("group") as? String,
                        a.opt("groupTitle") as? String,
                        since,
                        silent = a.optBoolean("silent", false),
                        alertType = (a.opt("alertType") as? String)?.takeIf { it.isNotEmpty() },
                        want = (a.opt("want") as? String)?.takeIf { it.isNotEmpty() },
                    )
                } catch (_: Exception) {
                    invoke.reject("The phone could not show this notification.")
                    return@execute
                }
            when (posted) {
                Notifications.Posted.SHOWN, Notifications.Posted.SOUNDED, Notifications.Posted.OFF -> invoke.resolve()
                Notifications.Posted.CLEARED -> invoke.resolveObject(mapOf("cleared" to true))
                Notifications.Posted.FULL -> invoke.reject("Android has no room for more alerts.")
            }
        }
    }

    /** Turns the background alert service on or off. */
    @Command
    fun alertsService(invoke: Invoke) {
        val run = invoke.getArgs().optBoolean("run", false)
        if (!AlertService.want(activity, run)) {
            invoke.reject("The phone could not save your alert choice.")
            return
        }
        AlertCheck.schedule(activity)
        if (!run) {
            activity.stopService(Intent(activity, AlertService::class.java))
            AlertWatcher.startHere(activity)
        } else if (!AlertService.start(activity)) {
            invoke.reject("Android did not let alerts start. Open the app and try again.")
            return
        }
        invoke.resolve()
    }

    @Command
    fun alertsInfo(invoke: Invoke) {
        val app = activity
        io.execute {
            val power = app.getSystemService(PowerManager::class.java)
            val push = runCatching { PushAlerts.info(app) }.getOrElse { PushAlerts.noDistributors() }
            invoke.resolve(
                JSObject()
                    .put("running", AlertWatcher.running())
                    .put("unrestricted", power.isIgnoringBatteryOptimizations(app.packageName))
                    .put("tiers", Channels.tiers(app))
                    .put("push", push) as JSObject
            )
        }
    }

    @Command
    fun pushDistributor(invoke: Invoke) {
        val app = activity.applicationContext
        val id = invoke.getArgs().optString("id")
        PushAlerts.select(app, id) { result ->
            when (result.getOrNull()) {
                true -> invoke.resolve()
                false -> invoke.reject("That push app is not installed or does not support UnifiedPush.")
                null -> invoke.reject("The phone could not choose that push app.")
            }
        }
    }

    /** Sets this phone's choice for one notification type, at once. */
    @Command
    fun alertsTier(invoke: Invoke) {
        val args = invoke.getArgs()
        val type = args.optString("type")
        val tier = args.optString("tier")
        if (tier !in listOf("alert", "silent", "off") || Channels.types().none { it.id == type }) {
            invoke.reject("Unknown notification type.")
            return
        }
        io.execute {
            try {
                val showing = notifications.onChannel(Channels.id(activity, type))
                val before = Channels.set(activity, type, tier)
                val now = Channels.id(activity, type)
                if (tier == "off") {
                    // Off clears what shows of it, here only: each device's
                    // choices are its own, and nobody handled them.
                    if (before != null) notifications.cancelChannel(before)
                } else if (before != null && before != now) {
                    // Raised: the old category went, and its notifications
                    // with it. They go back, silently, in the new one.
                    notifications.repost(showing, now)
                }
                invoke.resolve()
            } catch (_: Exception) {
                invoke.reject("The phone could not change this notification setting.")
            }
        }
    }

    /** Asks Android to let alerts run without battery limits. */
    @Command
    fun alertsBattery(invoke: Invoke) {
        if (!foreground) {
            invoke.reject("Open the app before changing battery settings.")
            return
        }
        val ask =
            Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS)
                .setData(Uri.parse("package:${activity.packageName}"))
        try {
            activity.startActivity(ask)
            invoke.resolve()
        } catch (_: Exception) {
            try {
                activity.startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
                invoke.resolve()
            } catch (_: Exception) {
                invoke.reject("Android’s battery settings could not be opened.")
            }
        }
    }

    /** Opens Android's settings for one of the app's notification categories. */
    @Command
    fun alertsChannel(invoke: Invoke) {
        val asked = invoke.getArgs().optString("channel")
        val channel = when {
            asked == Channels.FOLLOW -> Channels.FOLLOW
            asked == Channels.PAUSED -> Channels.PAUSED
            Channels.types().any { it.id == asked } -> Channels.id(activity, asked)
            else -> {
                invoke.reject("Unknown notification category.")
                return
            }
        }
        if (!foreground) {
            invoke.reject("Open the app before changing notification settings.")
            return
        }
        try {
            activity.startActivity(
                Intent(Settings.ACTION_CHANNEL_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, activity.packageName)
                    .putExtra(Settings.EXTRA_CHANNEL_ID, channel)
            )
            invoke.resolve()
        } catch (_: Exception) {
            invoke.reject("Android’s notification settings could not be opened.")
        }
    }

    @Command
    fun keepAwake(invoke: Invoke) {
        shell?.awake(invoke.getArgs().optBoolean("on", false) && foreground)
        invoke.resolve()
    }

    @Command
    fun immersive(invoke: Invoke) {
        shell?.immersive(invoke.getArgs().optBoolean("on", false))
        invoke.resolve()
    }

    @Command
    fun theme(invoke: Invoke) {
        shell?.theme(invoke.getArgs().optBoolean("dark", false))
        invoke.resolve()
    }

    @Command
    fun haptic(invoke: Invoke) {
        web?.performHapticFeedback(android.view.HapticFeedbackConstants.CONTEXT_CLICK)
        invoke.resolve()
    }

    @Command
    fun info(invoke: Invoke) {
        val info = activity.packageManager.getPackageInfo(activity.packageName, 0)
        invoke.resolveObject(
            mapOf("version" to info.versionName, "build" to info.longVersionCode.toString(),
                "installerPackage" to installerPackage(), "deviceName" to deviceName())
        )
    }

    /** The device name the person set in Settings, or the model when there is none. */
    private fun deviceName(): String {
        val named = try {
            Settings.Global.getString(activity.contentResolver, Settings.Global.DEVICE_NAME)
        } catch (_: Exception) { null }
        return named?.takeIf { it.isNotBlank() } ?: Build.MODEL
    }

    @Command
    fun scan(invoke: Invoke) {
        if (scanning != null) {
            invoke.reject("The camera scanner is already open.")
            return
        }
        if (getPermissionState("camera") != PermissionState.GRANTED)
            requestPermissionForAlias("camera", invoke, "cameraPermission")
        else startScanner(invoke)
    }

    @PermissionCallback
    fun cameraPermission(invoke: Invoke) {
        if (getPermissionState("camera") == PermissionState.GRANTED) startScanner(invoke)
        else invoke.reject("Camera permission was denied. Allow camera access to scan a code.")
    }

    private fun startScanner(invoke: Invoke) {
        scanning = invoke
        scannerShown = false
        try {
            startActivityForResult(invoke, Intent(activity, ScannerActivity::class.java), "scanned")
        } catch (_: Exception) {
            // Nothing opened, so nothing will close it.
            scanning = null
            invoke.reject("The camera scanner could not open. Try again.")
        }
    }

    @ActivityCallback
    fun scanned(invoke: Invoke, result: ActivityResult) {
        if (scanning === invoke) scanning = null
        val error = result.data?.getStringExtra("error")
        if (error != null) invoke.reject(error)
        else {
            val content = result.data?.getStringExtra("content")
            if (content == null) invoke.resolve() else invoke.resolveObject(content)
        }
    }

    @Suppress("DEPRECATION")
    private fun installerPackage(): String? = try {
        if (Build.VERSION.SDK_INT >= 30) activity.packageManager.getInstallSourceInfo(activity.packageName).installingPackageName
        else activity.packageManager.getInstallerPackageName(activity.packageName)
    } catch (_: Exception) { null }

    @Command fun lockState(invoke: Invoke) { invoke.resolve(appLock.state()) }
    @Command fun lockConfigure(invoke: Invoke) { appLock.configure(invoke) }
    @Command fun unlock(invoke: Invoke) { appLock.unlock(invoke) }
    @Command fun confirm(invoke: Invoke) { appLock.confirm(invoke) }
    @Command fun lock(invoke: Invoke) { appLock.lock(invoke) }
    @Command fun lockScreenReady(invoke: Invoke) { appLock.screenReady(invoke) }
    @ActivityCallback fun lockCredential(invoke: Invoke, result: ActivityResult) {
        appLock.credentialResult(invoke, result.resultCode == Activity.RESULT_OK)
    }

    @Command fun liveMedia(invoke: Invoke) = live.command(activity, invoke)

    @Command
    fun feedbackRecord(invoke: Invoke) {
        val screen = activity
        screen.runOnUiThread {
            feedback.record(screen, screen.window) { result ->
                result.fold(
                    { if (it == null) invoke.resolve() else invoke.resolveObject(it) },
                    { invoke.reject(it.message ?: "Android couldn’t record this window.") },
                )
            }
        }
    }

    @Command
    fun feedbackStop(invoke: Invoke) {
        val screen = activity
        screen.runOnUiThread {
            feedback.stop(screen.window)
            invoke.resolve()
        }
    }

    @Command
    fun feedbackPlay(invoke: Invoke) {
        val screen = activity
        screen.runOnUiThread {
            feedback.play(screen, invoke.getArgs().getString("id")) { error ->
                if (error == null) invoke.resolve() else invoke.reject(error)
            }
        }
    }

    @Command
    fun feedbackRead(invoke: Invoke) = work(invoke, "The recording is unavailable. Open and unlock the app to try again.") {
        check(foreground && !appLock.state().optBoolean("locked"))
        val args = invoke.getArgs()
        val bytes = feedback.files.read(args.getString("id"), args.get("part"), args.getLong("offset"), args.getInt("length"))
        mapOf("bytes" to Keys.encode(bytes))
    }

    @Command
    fun feedbackDiscard(invoke: Invoke) {
        activity.runOnUiThread {
            val id = invoke.getArgs().getString("id")
            feedback.closeReview(id)
            work(invoke, "The private recording couldn’t be removed.") {
                feedback.files.discard(id)
                null
            }
        }
    }

    @Command
    fun previewShow(invoke: Invoke) {
        if (!foreground || appLock.state().optBoolean("locked")) {
            invoke.reject("Unlock the app before opening a preview.")
            return
        }
        previews.show(invoke, feedback, live::previewStop) { id ->
            if (foreground && !appLock.state().optBoolean("locked")) {
                events?.send(JSObject().put("type", "preview_activity").put("id", id) as JSObject)
            }
        }
    }

    @Command
    fun previewClose(invoke: Invoke) {
        previews.close(invoke.getArgs().getString("id"))
        invoke.resolve()
    }

    @Command
    fun previewLink(invoke: Invoke) {
        val args = invoke.getArgs()
        previews.link(args.getString("id"), args.getString("state"))
        invoke.resolve()
    }

    @Command
    fun previewPending(invoke: Invoke) =
        work(invoke, "Saved preview pictures could not be read.") {
            val args = invoke.getArgs()
            mapOf(
                "pictures" to
                    previews.pending(args.getString("profileId"), args.getString("previewId"))
            )
        }

    @Command
    fun previewPictureRead(invoke: Invoke) =
        work(invoke, "The preview picture is unavailable.") {
            val args = invoke.getArgs()
            mapOf(
                "bytes" to Keys.encode(previews.read(args.getString("id"), args.getLong("offset")))
            )
        }

    @Command
    fun previewPictureAck(invoke: Invoke) =
        work(invoke, "The preview picture could not be removed.") {
            previews.acknowledge(invoke.getArgs().getString("id"))
            null
        }
    private fun clipWork(invoke: Invoke, action: () -> Any?) {
        if (!foreground || appLock.state().optBoolean("locked")) {
            invoke.reject("Unlock the app before preparing a clip.")
            return
        }
        io.execute {
            try { val result = action(); if (result == null) invoke.resolve() else invoke.resolveObject(result) }
            catch (error: ClipFailure) { invoke.reject(error.message ?: "The clip could not be prepared.") }
            catch (_: Exception) { invoke.reject("The clip could not be prepared. Check available device storage.") }
        }
    }
    @Command fun clipBegin(invoke: Invoke) = clipWork(invoke) {
        val args = invoke.getArgs()
        clips.begin(args.getLong("size"), args.getString("sha256"))
    }
    @Command fun clipWrite(invoke: Invoke) = clipWork(invoke) {
        val args = invoke.getArgs()
        clips.write(args.getString("id"), Keys.decode(args.getString("bytes")))
        null
    }
    @Command fun clipTrim(invoke: Invoke) = clipWork(invoke) {
        val args = invoke.getArgs()
        clips.trim(args.getString("id"), args.getLong("startMs"), args.getLong("endMs"))
    }
    @Command fun clipRead(invoke: Invoke) = clipWork(invoke) {
        val args = invoke.getArgs()
        mapOf("bytes" to Keys.encode(clips.read(args.getString("id"), args.getLong("offset"))))
    }
    @Command fun clipDiscard(invoke: Invoke) = work(invoke, "The temporary clip could not be removed.") {
        clips.discard(invoke.getArgs().getString("id"))
        null
    }


    @Command fun screenshotSupported(invoke: Invoke) = reports.supported(invoke)
    @Command fun startScreenshotWatch(invoke: Invoke) = reports.start(invoke)
    @Command fun stopScreenshotWatch(invoke: Invoke) = reports.stop(invoke)
    @Command fun takeNativeCrashes(invoke: Invoke) = reports.takeCrashes(invoke)
    @Command fun captureOwnView(invoke: Invoke) = reports.capture(invoke)

    companion object {
        private const val LOCAL_NETWORK_PROMPT_BLOCKED = "localNetworkPromptBlocked"
        @Volatile private var loaded: DevicePlugin? = null

        /** A new screen made its WebView. The first one arrives through [load]. */
        @JvmStatic
        fun webViewCreated(screen: Activity, webView: WebView) {
            val plugin = loaded ?: return
            if (plugin.web !== webView) plugin.bind(screen, webView)
        }
    }
}
