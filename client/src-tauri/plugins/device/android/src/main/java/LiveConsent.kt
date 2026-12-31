// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import java.util.UUID

/** One enable operation. A unique registry key per launch means late grants
 * after cancellation can never be delivered to a different toggle or session. */
internal class LiveConsent(
    private val activity: ComponentActivity,
    val source: String,
    val started: Long,
    private val sharing: LiveProjection,
    private val inFront: () -> Boolean,
    private val complete: (String?) -> Unit,
) {
    private var launcher: ActivityResultLauncher<*>? = null
    private var denied: String? = null
    private var approval: Intent? = null
    private var connecting = false
    private var cancelled = false
    private val projecting = source == "phone" || source == "screen"
    private val needStop = "Allow Live sharing notifications so you can stop sharing outside Øphio."
    private val startFailed = "Android couldn’t start sharing. Open Øphio and try again."

    fun cancel() {
        cancelled = true
        launcher?.unregister()
        launcher = null
        approval = null
    }

    private fun key() = "ophio.live.${UUID.randomUUID()}"

    private fun permission(name: String, reason: String): Boolean {
        if (activity.checkSelfPermission(name) == PackageManager.PERMISSION_GRANTED) return true
        val request = activity.activityResultRegistry.register(key(), ActivityResultContracts.RequestPermission()) { ok ->
            if (cancelled) return@register
            launcher?.unregister()
            launcher = null
            if (!ok || activity.checkSelfPermission(name) != PackageManager.PERMISSION_GRANTED) denied = reason
            advance()
        }
        launcher = request
        request.launch(name)
        return false
    }

    private fun requestProjection() {
        val request = activity.activityResultRegistry.register(key(), ActivityResultContracts.StartActivityForResult()) { result ->
            if (cancelled) return@register
            launcher?.unregister()
            launcher = null
            approval = result.data.takeIf { result.resultCode == Activity.RESULT_OK }
            if (approval == null) denied = "Sharing was cancelled. Nothing new is being captured."
            advance()
        }
        launcher = request
        request.launch(sharing.request())
    }

    /** Android often delivers a result before onResume and window focus. */
    fun advance() {
        if (cancelled || launcher != null || connecting || !inFront()) return
        denied?.let { return complete(it) }
        try {
            if (source == "mic" || source == "phone") {
                if (!permission(Manifest.permission.RECORD_AUDIO, "Android audio permission is off. Allow it in app settings.")) return
            } else if (source != "screen") {
                if (!permission(Manifest.permission.CAMERA, "Camera access is off. Allow it in Android settings.")) return
            }
            if (projecting) {
                if (Build.VERSION.SDK_INT >= 33 && !permission(Manifest.permission.POST_NOTIFICATIONS, needStop)) return
                if (!LiveSharingService.canShowStop(activity)) return complete(needStop)
                if (sharing.projection == null) {
                    val grant = approval ?: return requestProjection()
                    approval = null
                    connecting = true
                    sharing.connect(grant, source) { ok ->
                        if (!cancelled) complete(if (ok && inFront()) null else startFailed)
                    }
                    return
                }
            }
            complete(null)
        } catch (_: Exception) {
            if (!cancelled) complete(startFailed)
        }
    }
}
