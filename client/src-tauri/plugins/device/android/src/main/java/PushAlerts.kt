// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.content.Context
import android.content.SharedPreferences
import app.tauri.plugin.JSObject
import java.util.concurrent.Executors
import org.json.JSONArray
import org.json.JSONObject
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.UnifiedPush
import org.unifiedpush.android.connector.data.PushEndpoint

/** Per-computer UnifiedPush results. Never log a result: the endpoint and auth are secrets. */
internal object PushAlerts {
    private const val PREFERENCES = "alert-push"
    private val io = Executors.newSingleThreadExecutor()
    // A synchronous availability check can select the only installed distributor.
    // Serialize that choice with explicit selections, registering and removing instances.
    private val selection = Any()
    @Volatile private var attached: Context? = null

    // Only AlertWatcher.attach calls this after loading Rust and setting up the shade.
    // A cold start for an endpoint callback doesn't have to load Rust just to save it.
    fun attach(app: Context) {
        attached = app
    }

    private fun prefs(app: Context): SharedPreferences = app.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)

    fun available(): Boolean = attached?.let { app ->
        synchronized(selection) { distributor(app, UnifiedPush.getDistributors(app)) != null }
    } ?: false

    private fun distributor(app: Context, installed: List<String>): String? {
        val saved = UnifiedPush.getSavedDistributor(app)
        val chosen = choosePushDistributor(saved, installed)
        if (chosen != null && chosen != saved) changeDistributor(app, chosen)
        return chosen
    }

    private fun changeDistributor(app: Context, id: String) {
        // Clear any old endpoints before a fresh selection can be read by Rust.
        check(prefs(app).edit().clear().commit())
        UnifiedPush.saveDistributor(app, id)
    }

    fun info(context: Context): JSObject {
        val app = context.applicationContext
        val installed = UnifiedPush.getDistributors(app)
        val chosen = synchronized(selection) { distributor(app, installed) }
        val packages = app.packageManager
        val items = JSONArray()
        for (id in installed) {
            val label = runCatching { packages.getApplicationLabel(packages.getApplicationInfo(id, 0)).toString() }
                .getOrDefault(id)
            items.put(JSONObject().put("id", id).put("name", label))
        }
        return info(items, chosen)
    }

    fun noDistributors(): JSObject = info(JSONArray(), null)

    private fun info(items: JSONArray, chosen: String?): JSObject =
        JSObject().apply {
            // Android has this feature even when the person still needs to install a push app.
            put("available", true)
            put("distributors", items)
            put("distributor", chosen ?: JSONObject.NULL)
        }

    fun select(app: Context, id: String, complete: (Result<Boolean>) -> Unit) {
        io.execute {
            val result = runCatching {
                synchronized(selection) {
                    if (id !in UnifiedPush.getDistributors(app)) return@synchronized false
                    if (id != UnifiedPush.getSavedDistributor(app)) changeDistributor(app, id)
                    true
                }
            }
            if (result.getOrNull() == true) changed()
            complete(result)
        }
    }

    fun registration(instance: String): String? = attached?.let {
        PushRegistrationState.read(prefs(it).getString(instance, null))?.registration()
    }

    fun register(instance: String, vapid: String) = enqueue {
        val app = attached ?: return@enqueue
        val notify = synchronized(selection) {
            if (distributor(app, UnifiedPush.getDistributors(app)) == null) return@synchronized false
            val store = prefs(app)
            val prior = PushRegistrationState.read(store.getString(instance, null))
            val state = PushRegistrationState.registering(vapid)
            if (prior != null && prior.vapid != vapid) {
                // Changing VAPID also replaces the connector's existing subscription.
                unregister(app, listOf(instance))
            }
            check(store.edit().putString(instance, state.saved()).commit())
            try {
                UnifiedPush.register(app, instance, null, vapid)
                false
            } catch (_: UnifiedPush.VapidNotValidException) {
                saveResult(store, instance, prior, state.failed("vapid_required"))
            } catch (_: Exception) {
                saveResult(store, instance, prior, state.failed("internal_error"))
            }
        }
        if (notify) changed()
    }

    fun forget(instance: String) = enqueue {
        val app = attached ?: return@enqueue
        synchronized(selection) {
            val store = prefs(app)
            check(store.edit().remove(instance).commit())
            unregister(app, listOf(instance))
        }
    }

    fun off() = enqueue {
        val app = attached ?: return@enqueue
        synchronized(selection) {
            val store = prefs(app)
            val instances = store.all.keys
            check(store.edit().clear().commit())
            unregister(app, instances)
        }
    }

    private fun unregister(app: Context, instances: Collection<String>) {
        val saved = UnifiedPush.getSavedDistributor(app)
        for (instance in instances) runCatching { UnifiedPush.unregister(app, instance) }
        // The connector clears this setting when the last instance is removed.
        // Keep the person's choice for when they turn away alerts back on.
        if (saved != null && saved != UnifiedPush.getSavedDistributor(app)) UnifiedPush.saveDistributor(app, saved)
    }

    fun endpoint(app: Context, instance: String, endpoint: PushEndpoint) = update(app, instance) { prior ->
        val keys = endpoint.pubKeySet
        if (keys == null) prior.failed("other") else prior.endpoint(endpoint.url, keys.pubKey, keys.auth, endpoint.temporary)
    }

    fun failed(app: Context, instance: String, reason: FailedReason) = update(app, instance) { prior ->
        prior.failed(when (reason) {
            FailedReason.NETWORK -> "network"
            FailedReason.ACTION_REQUIRED -> "action_required"
            FailedReason.VAPID_REQUIRED -> "vapid_required"
            FailedReason.INTERNAL_ERROR -> "internal_error"
        })
    }

    fun unregistered(app: Context, instance: String) = enqueue {
        val removed = synchronized(selection) {
            val store = prefs(app)
            store.contains(instance) && store.edit().remove(instance).commit()
        }
        if (removed) changed()
    }

    // A temporary outage does not invalidate the endpoint. If the connector
    // supplies a replacement it will deliver a separate onNewEndpoint event.
    fun temporarilyUnavailable() = enqueue { changed() }

    private fun update(app: Context, instance: String, result: (PushRegistrationState) -> PushRegistrationState) = enqueue {
        val updated = synchronized(selection) {
            val store = prefs(app)
            // Ignore late callbacks for instances already forgotten or switched away.
            val prior = PushRegistrationState.read(store.getString(instance, null)) ?: return@synchronized false
            saveResult(store, instance, prior, result(prior))
        }
        if (updated) changed()
    }

    private fun saveResult(
        store: SharedPreferences,
        instance: String,
        prior: PushRegistrationState?,
        result: PushRegistrationState,
    ): Boolean = store.edit().putString(instance, result.saved()).commit() && prior?.registration() != result.registration()

    private fun enqueue(task: () -> Unit) {
        io.execute { runCatching(task) }
    }

    private fun changed() {
        if (attached != null) runCatching { AlertWatcher.pushChanged() }
    }
}
