// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.app.Activity
import android.app.AlertDialog
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.SystemClock
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.Button
import android.widget.LinearLayout
import android.widget.PopupWindow
import android.widget.TextView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

private const val SURFACE = 0xff120c0a.toInt()
private const val INK = 0xfff1eee6.toInt()
private const val ACCENT = 0xffc3ff24.toInt()
private const val LAVENDER = 0xffdfbeff.toInt()
private const val ROSE = 0xffffaaa2.toInt()
private fun View.px(dp: Int) = (dp * resources.displayMetrics.density).toInt()

private fun View.rounded(fill: Int, border: Int = fill) = GradientDrawable().apply {
    setColor(fill)
    cornerRadius = px(16).toFloat()
    setStroke(px(1), border)
}

/** Android permissions are never the first explanation or the only choice. */
internal fun feedbackPrompt(
    activity: Activity,
    preview: Boolean,
    silentReason: String?,
    choose: (Boolean?) -> Unit,
): AlertDialog {
    val content = LinearLayout(activity).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(px(22), px(20), px(22), px(10))
        setBackgroundColor(SURFACE)
    }
    val dialog = AlertDialog.Builder(activity, android.R.style.Theme_DeviceDefault_Dialog_Alert)
        .setView(android.widget.ScrollView(activity).apply { addView(content) })
        .setOnCancelListener { choose(null) }
        .create()
    content.addView(TextView(activity).apply {
        text = if (silentReason == null) "Record video?" else "Record without sound?"
        textSize = 21f
        setTextColor(INK)
        setTypeface(typeface, Typeface.BOLD)
        isAccessibilityHeading = true
    })
    content.addView(TextView(activity).apply {
        val where = if (preview) "this preview" else "the Ophio app"
        text = silentReason ?: "Record only $where and your taps for up to 5 minutes. " +
            "Use the microphone to explain what you see, or leave it off. " +
            "Tap the timer to move it. You can review before sending."
        textSize = 16f
        setTextColor(INK)
        setPadding(0, px(8), 0, px(16))
    })
    fun option(label: String, sound: Boolean?, primary: Boolean) {
        content.addView(Button(activity, null, android.R.attr.borderlessButtonStyle).apply {
            text = label
            isAllCaps = false
            textSize = 16f
            minHeight = px(48)
            filterTouchesWhenObscured = true
            setTextColor(if (primary) SURFACE else LAVENDER)
            if (primary) background = rounded(ACCENT)
            setOnClickListener {
                dialog.dismiss()
                choose(sound)
            }
        })
    }
    if (silentReason == null) option("Record with voice", true, true)
    option("Record without sound", false, silentReason != null)
    option("Cancel", null, false)
    return dialog
}

/** A non-focusable child window, not part of the recorded window's pixels.
 * Tapping the timer moves it out of the way of the currently needed controls. */
internal class FeedbackControls(
    private val root: View,
    private val voice: Boolean,
    preview: Boolean,
    private val onTick: () -> Unit,
    private val stop: () -> Unit,
) {
    private val panel = LinearLayout(root.context).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(px(6), px(4), px(4), px(4))
        background = rounded(SURFACE, 0xff815d94.toInt())
        elevation = px(8).toFloat()
        keepScreenOn = true
    }
    private val timer = TextView(root.context).apply {
        gravity = Gravity.CENTER
        textSize = 16f
        typeface = Typeface.MONOSPACE
        setTextColor(INK)
    }
    private val mode = TextView(root.context).apply {
        gravity = Gravity.CENTER
        textSize = 13f
        setTextColor(LAVENDER)
        text = if (voice) "Mic on" else "Muted"
    }
    private val move = LinearLayout(root.context).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER
        minimumHeight = px(48)
        tooltipText = "Move recording controls"
        addView(timer)
        addView(mode)
        setOnClickListener { dockedLow = !dockedLow; position() }
    }
    private val finish = Button(root.context).apply {
        text = "Stop"
        isAllCaps = false
        textSize = 16f
        setTextColor(SURFACE)
        setTypeface(typeface, Typeface.BOLD)
        minWidth = px(72)
        minHeight = px(48)
        setPadding(px(12), 0, px(12), 0)
        background = rounded(ROSE)
        setOnClickListener { stop() }
    }
    private val popup = PopupWindow(panel, WRAP_CONTENT, WRAP_CONTENT, false).apply {
        isOutsideTouchable = false
        isTouchable = true
        elevation = panel.elevation
        animationStyle = 0
        setOnDismissListener { stop() }
    }
    // Keep the preview's trusted title and toolbar clear. The app instead
    // starts high so the message composer and navigation stay within reach.
    private var dockedLow = preview
    private var started = 0L
    private var warning = false
    private val reposition = View.OnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> position() }
    private val clock = Runnable { update() }

    fun show() {
        panel.addView(move, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        panel.addView(finish)
        started = SystemClock.elapsedRealtime()
        root.addOnLayoutChangeListener(reposition)
        update()
    }

    private fun position() {
        val safe = ViewCompat.getRootWindowInsets(root)?.getInsets(
            WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime()
        )
        val width = root.width - (safe?.left ?: 0) - (safe?.right ?: 0) - root.px(12)
        val target = root.px(210) * root.resources.configuration.fontScale.coerceIn(1f, 1.75f)
        popup.width = minOf(width, target.toInt()).coerceAtLeast(1)
        panel.measure(View.MeasureSpec.makeMeasureSpec(popup.width, View.MeasureSpec.EXACTLY),
            View.MeasureSpec.makeMeasureSpec(0, View.MeasureSpec.UNSPECIFIED))
        val top = (safe?.top ?: 0) + root.px(8)
        val low = root.height - (safe?.bottom ?: 0) - panel.measuredHeight - root.px(8)
        val y = if (dockedLow) maxOf(top, low) else top
        val x = ((safe?.left ?: 0) - (safe?.right ?: 0)) / 2
        if (popup.isShowing) popup.update(x, y, popup.width, WRAP_CONTENT)
        else popup.showAtLocation(root, Gravity.TOP or Gravity.CENTER_HORIZONTAL, x, y)
    }

    private fun update() {
        val elapsed = SystemClock.elapsedRealtime() - started
        if (elapsed >= FEEDBACK_LIMIT_MS) return stop()
        onTick()
        val seconds = elapsed / 1000
        val remaining = (FEEDBACK_LIMIT_MS - elapsed + 999) / 1000
        val warn = remaining <= 30
        val time = "${seconds / 60}:${(seconds % 60).toString().padStart(2, '0')}"
        timer.text = "● $time"
        timer.setTextColor(if (warn) ROSE else ACCENT)
        val mic = if (voice) "Mic on" else "Muted"
        mode.text = if (warn) "$mic · ${remaining}s left" else mic
        move.contentDescription = "Recording $time. ${mode.text}. Move recording controls"
        if (warn && !warning) {
            warning = true
            mode.accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        } else if (warn) mode.accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_NONE
        position()
        root.postDelayed(clock, 1000 - elapsed % 1000)
    }

    fun stopping() {
        root.removeCallbacks(clock)
        finish.isEnabled = false
        finish.setTextColor(Color.DKGRAY)
        timer.text = "Saving…"
        mode.visibility = View.GONE
    }

    fun close() {
        root.removeCallbacks(clock)
        root.removeOnLayoutChangeListener(reposition)
        popup.setOnDismissListener(null)
        popup.dismiss()
    }
}
