// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.app.Dialog
import android.graphics.Color
import android.view.Gravity
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowManager
import android.widget.Button
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.MediaController
import android.widget.VideoView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import java.io.File

/** The private path stays in this app; no external player or shared file URI. */
internal class FeedbackReview(
    activity: Activity,
    val id: String,
    private val done: (String?) -> Unit,
) {
    private val dialog = Dialog(activity, android.R.style.Theme_DeviceDefault_NoActionBar)
    private val player = VideoView(activity)
    private val controls = MediaController(activity)
    private var failed = false
    private var closed = false

    init {
        val content = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.BLACK)
        }
        content.addView(Button(activity, null, android.R.attr.borderlessButtonStyle).apply {
            text = "Close video"
            isAllCaps = false
            minHeight = (48 * resources.displayMetrics.density).toInt()
            setTextColor(0xffc3ff24.toInt())
            setOnClickListener { dismiss() }
        }, LinearLayout.LayoutParams(WRAP_CONTENT, WRAP_CONTENT).apply { gravity = Gravity.END })
        val stage = FrameLayout(activity)
        stage.addView(player, FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT, Gravity.CENTER))
        content.addView(stage, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
            val safe = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            view.setPadding(safe.left, safe.top, safe.right, safe.bottom)
            WindowInsetsCompat.CONSUMED
        }
        dialog.setContentView(content)
        dialog.window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
        dialog.setOnDismissListener { release() }
        player.setSecure(true)
        player.setMediaController(controls)
        player.setOnErrorListener { _, _, _ -> failed = true; dismiss(); true }
        player.setOnPreparedListener {
            if (!closed && dialog.isShowing) {
                player.start()
                controls.show(2_500)
            }
        }
        player.setOnCompletionListener { if (!closed && dialog.isShowing) controls.show(0) }
    }

    fun show(file: File) {
        try {
            dialog.show()
            dialog.window?.setLayout(MATCH_PARENT, MATCH_PARENT)
            player.setVideoPath(file.absolutePath)
        } catch (_: Exception) {
            failed = true
            dismiss()
        }
    }

    fun dismiss() {
        dialog.dismiss()
        release()
    }

    private fun release() {
        if (closed) return
        closed = true
        controls.hide()
        player.stopPlayback()
        done(if (failed) "Android couldn’t play the recording. Try recording again." else null)
    }
}
