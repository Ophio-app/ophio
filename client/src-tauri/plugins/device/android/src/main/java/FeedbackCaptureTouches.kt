// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Paint
import android.os.SystemClock
import android.view.MotionEvent

/** Draw only onto the copy. The browser still sees the untouched original MotionEvent. */
internal class FeedbackCaptureTouches {
    private class Finger(val startX: Float, val startY: Float) {
        var x = startX
        var y = startY
        var until = Long.MAX_VALUE
    }
    private val active = mutableMapOf<Int, Finger>()
    private var serial = 0L
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        strokeCap = Paint.Cap.ROUND
    }

    fun touch(event: MotionEvent, width: Int, height: Int) {
        if (width <= 0 || height <= 0) return
        val action = event.actionMasked
        if (action == MotionEvent.ACTION_CANCEL || action == MotionEvent.ACTION_DOWN) active.clear()
        for (index in 0 until event.pointerCount) {
            val id = event.getPointerId(index)
            val x = event.getX(index) / width
            val y = event.getY(index) / height
            if (index == event.actionIndex) {
                when (action) {
                    MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                        active[id] = Finger(x, y)
                        serial++
                    }
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> active[id]?.until = event.eventTime + 350
                }
            }
            active[id]?.let { it.x = x; it.y = y }
        }
    }

    fun draw(bitmap: Bitmap): Long {
        val now = SystemClock.uptimeMillis()
        active.values.removeAll { it.until < now }
        if (active.isEmpty()) return 0
        val canvas = Canvas(bitmap)
        val scale = maxOf(bitmap.width, bitmap.height) / 960f
        for (finger in active.values) {
            val x = finger.x * bitmap.width
            val y = finger.y * bitmap.height
            fun mark(color: Int, thickness: Float) {
                paint.color = color
                paint.strokeWidth = thickness * scale
                canvas.drawLine(finger.startX * bitmap.width, finger.startY * bitmap.height, x, y, paint)
                canvas.drawCircle(x, y, 16f * scale, paint)
            }
            // A dark outline keeps the bright ring readable even over white pages.
            mark(0xba211526.toInt(), 6f)
            mark(0xffC3FF24.toInt(), 3f)
        }
        return serial
    }
}
