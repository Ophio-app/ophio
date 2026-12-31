// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import java.util.UUID

/** Only the in-memory handoff from a fresh consent result can start sharing.
 * Neither the start nor Stop intent carries the grant or the Live session ID.
 * Service callbacks and ownership changes all run on the main thread. */
class LiveSharingService : Service() {
    internal class Grant(
        var description: String,
        var ready: (() -> Unit)?,
        val stop: () -> Unit,
    ) {
        val key = UUID.randomUUID().toString()
        var service: LiveSharingService? = null

        fun launch(context: Context) {
            check(current == null)
            current = this
            context.startForegroundService(Intent(context, LiveSharingService::class.java).setAction(key))
        }

        fun update(text: String) {
            if (current !== this || description == text) return
            description = text
            service?.show(this)
        }

        fun close() {
            if (current !== this) return
            current = null
            ready = null
            service?.let {
                it.stopForeground(STOP_FOREGROUND_REMOVE)
                it.stopSelf()
            }
            service = null
        }
    }

    override fun onBind(intent: Intent?) = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val grant = current
        when {
            grant == null -> stopSelf(startId)
            intent?.action == "stop.${grant.key}" -> grant.stop()
            intent?.action == grant.key && grant.service == null -> {
                grant.service = this
                try {
                    show(grant)
                    val ready = checkNotNull(grant.ready)
                    grant.ready = null // release the single-use Android result after connecting
                    ready()
                } catch (_: Exception) { grant.stop() }
            }
        }
        return START_NOT_STICKY
    }

    private fun show(grant: Grant) {
        check(canShowStop(this))
        val stop = PendingIntent.getService(this, 0,
            Intent(this, LiveSharingService::class.java).setAction("stop.${grant.key}"), PendingIntent.FLAG_IMMUTABLE)
        val notice = Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_ophio)
            .setContentTitle("Øphio Live")
            .setContentText(grant.description)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setDeleteIntent(stop)
            .addAction(Notification.Action.Builder(null, "Stop Live", stop).build())
        if (Build.VERSION.SDK_INT >= 31) notice.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        startForeground(NOTICE, notice.build(), ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
    }

    override fun onDestroy() {
        current?.takeIf { it.service === this }?.stop?.invoke()
        super.onDestroy()
    }

    internal companion object {
        private const val CHANNEL = "live-sharing"
        private const val NOTICE = 0x4c495645
        private var current: Grant? = null

        fun canShowStop(context: Context): Boolean {
            val manager = context.getSystemService(NotificationManager::class.java)
            if (!manager.areNotificationsEnabled()) return false
            val channel = manager.getNotificationChannel(CHANNEL)
            if (channel == null) manager.createNotificationChannel(
                NotificationChannel(CHANNEL, "Live sharing", NotificationManager.IMPORTANCE_LOW),
            )
            return (manager.getNotificationChannel(CHANNEL)?.importance ?: NotificationManager.IMPORTANCE_NONE) >
                NotificationManager.IMPORTANCE_NONE
        }
    }
}
