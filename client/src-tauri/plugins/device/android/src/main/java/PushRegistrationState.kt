// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import org.json.JSONObject

/** The app stores one complete record per instance, including its in-flight VAPID key. */
internal class PushRegistrationState private constructor(private val fields: JSONObject) {
    val vapid: String get() = fields.getString("vapid")

    fun endpoint(url: String, key: String, auth: String, temporary: Boolean): PushRegistrationState =
        PushRegistrationState(JSONObject().put("endpoint", url).put("key", key).put("auth", auth)
            .put("vapid", vapid).put("temporary", temporary))

    fun failed(reason: String): PushRegistrationState =
        PushRegistrationState(JSONObject().put("failed", reason).put("vapid", vapid))

    fun saved(): String = fields.toString()

    /** Rust sees no result while only the VAPID key is known. */
    fun registration(): String? = if (fields.has("endpoint") || fields.has("failed")) saved() else null

    companion object {
        fun registering(vapid: String) = PushRegistrationState(JSONObject().put("vapid", vapid))

        fun read(saved: String?): PushRegistrationState? = saved?.let {
            runCatching {
                PushRegistrationState(JSONObject(it)).also { state -> state.vapid }
            }.getOrNull()
        }
    }
}

internal fun choosePushDistributor(saved: String?, installed: List<String>): String? =
    saved?.takeIf { it in installed } ?: installed.distinct().singleOrNull()
