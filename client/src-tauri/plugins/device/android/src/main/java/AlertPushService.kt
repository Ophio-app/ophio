// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.os.PowerManager
import java.util.concurrent.Executors
import org.unifiedpush.android.connector.FailedReason
import org.unifiedpush.android.connector.PushService
import org.unifiedpush.android.connector.data.PushEndpoint
import org.unifiedpush.android.connector.data.PushMessage

class AlertPushService : PushService() {
    override fun onNewEndpoint(endpoint: PushEndpoint, instance: String) {
        PushAlerts.endpoint(applicationContext, instance, endpoint)
    }

    override fun onRegistrationFailed(reason: FailedReason, instance: String) {
        PushAlerts.failed(applicationContext, instance, reason)
    }

    override fun onUnregistered(instance: String) {
        PushAlerts.unregistered(applicationContext, instance)
    }

    override fun onTempUnavailable(instance: String) {
        PushAlerts.temporarilyUnavailable()
    }

    override fun onMessage(message: PushMessage, instance: String) {
        val content = message.content
        if (!message.decrypted) {
            content.fill(0)
            return
        }
        val app = applicationContext
        // The connector keeps the service bound briefly after delivery. Keep
        // the CPU awake through the handoff as the receiver's own lock ends
        // when this callback returns. In a cold start this callback may be on
        // the main thread, so do not open the app's alert state on it.
        val wake = runCatching {
            app.getSystemService(PowerManager::class.java)
                ?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "ophio:push-alert")
                ?.apply { acquire(10_000L) }
        }.getOrNull()
        fun finish() {
            content.fill(0)
            runCatching { if (wake?.isHeld == true) wake.release() }
        }
        try {
            delivery.execute {
                try {
                    AlertWatcher.attach(app)
                    AlertWatcher.pushed(app.dataDir.absolutePath, instance, content)
                } catch (_: Throwable) {
                    // Rejected alerts and a missing native entry point are harmless.
                } finally {
                    finish()
                }
            }
        } catch (_: Throwable) {
            finish()
        }
    }

    private companion object {
        val delivery = Executors.newSingleThreadExecutor()
    }
}
