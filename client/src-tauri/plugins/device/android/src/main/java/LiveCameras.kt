// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.Manifest
import android.app.Activity
import android.content.pm.PackageManager
import android.graphics.ImageFormat
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Size

/** The platform guarantees concurrent operation only for specific ID sets,
 * opened together BEFORE configuring either one's capture session. */
internal class LiveCameras(
    private val activity: Activity,
    private val worker: Handler,
    private val deliver: (LiveFrame) -> Unit,
    private val failed: (String, String) -> Unit,
) {
    private val manager = activity.getSystemService(CameraManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private val lenses = linkedMapOf<String, Lens>()
    private val concurrentError = "This phone couldn’t use both cameras together. Turn one off to use the other."
    private val cameraError = "Android couldn’t open this camera. Check camera access and close other camera apps."

    private data class Choice(val id: String, val size: Size, val sensor: Int)

    private fun choices(source: String): List<Choice> {
        val facing = if (source == "front") CameraCharacteristics.LENS_FACING_FRONT
            else CameraCharacteristics.LENS_FACING_BACK
        return manager.cameraIdList.mapNotNull { id ->
            val info = manager.getCameraCharacteristics(id)
            if (info.get(CameraCharacteristics.LENS_FACING) != facing) return@mapNotNull null
            val sizes = info.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                ?.getOutputSizes(ImageFormat.YUV_420_888).orEmpty()
                .filter { it.width <= 1280 && it.height <= 960 }
            val size = sizes.filter { maxOf(it.width, it.height) <= LIVE_MAX_EDGE }
                .maxByOrNull { it.width * it.height } ?: sizes.minByOrNull { it.width * it.height }
                ?: return@mapNotNull null
            Choice(id, size, info.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0)
        }
    }

    fun start(source: String): String? {
        if (activity.checkSelfPermission(Manifest.permission.CAMERA) != PackageManager.PERMISSION_GRANTED) {
            return "Camera access is off. Allow it in Android settings."
        }
        val previous = lenses.keys.firstOrNull()
        try {
            val available = choices(source)
            if (available.isEmpty()) return "No usable $source camera was found on this phone."
            if (previous == null) {
                lenses[source] = Lens(source, available.first())
            } else {
                if (Build.VERSION.SDK_INT < 30) return concurrentError
                val groups = manager.concurrentCameraIds
                val pair = choices(previous).firstNotNullOfOrNull { first ->
                    available.firstOrNull { second -> groups.any { first.id in it && second.id in it } }
                        ?.let { first to it }
                } ?: return concurrentError
                close()
                lenses[previous] = Lens(previous, pair.first)
                lenses[source] = Lens(source, pair.second)
            }
            for (lens in lenses.values) lens.open()
            return null
        } catch (_: Exception) {
            if (previous == null || source in lenses || previous !in lenses) {
                close()
                if (previous != null) start(previous)?.let { failed(previous, it) }
            }
            return if (previous == null) cameraError else concurrentError
        }
    }

    fun stop(source: String) {
        lenses.remove(source)?.close()
        configure()
    }

    fun rotate() { lenses.values.forEach { it.rotate() } }

    fun close() {
        val old = lenses.values.toList()
        lenses.clear()
        old.forEach { it.close() }
    }

    private fun configure() {
        if (lenses.values.any { it.device == null }) return
        for (lens in lenses.values.toList()) lens.configure()
    }

    private inner class Lens(val source: String, val choice: Choice) : CameraDevice.StateCallback() {
        private var configuring = false
        var device: CameraDevice? = null
        private var session: CameraCaptureSession? = null
        private var images: LiveImages? = null
        private val timeout = Runnable { fail() }
        private fun owned() = lenses[source] === this

        fun open() {
            check(activity.checkSelfPermission(Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED)
            manager.openCamera(choice.id, this, main)
            main.postDelayed(timeout, 8_000)
        }

        override fun onOpened(camera: CameraDevice) {
            if (!owned()) return camera.close()
            device = camera
            this@LiveCameras.configure()
        }

        override fun onDisconnected(camera: CameraDevice) { camera.close(); fail() }
        override fun onError(camera: CameraDevice, error: Int) { camera.close(); fail() }

        fun rotate() {
            val degrees = (activity.window.decorView.display?.rotation ?: 0) * 90
            images?.rotation = (choice.sensor + (if (source == "front") degrees else -degrees) + 360) % 360
        }

        @Suppress("DEPRECATION")
        fun configure() {
            val camera = device ?: return
            if (configuring || !owned()) return
            configuring = true
            try {
                val reader = LiveImages(source, choice.size.width, choice.size.height, worker, { frame ->
                    if (owned()) {
                        main.removeCallbacks(timeout)
                        deliver(frame)
                    }
                }, ::fail)
                images = reader
                rotate()
                val output = reader.surface
                camera.createCaptureSession(listOf(output), object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(capture: CameraCaptureSession) {
                        if (!owned()) return capture.close()
                        session = capture
                        try {
                            val request = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                                addTarget(output)
                                set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                            }.build()
                            capture.setRepeatingRequest(request, null, main)
                        } catch (_: Exception) { fail() }
                    }
                    override fun onConfigureFailed(capture: CameraCaptureSession) { fail() }
                }, main)
            } catch (_: Exception) { fail() }
        }

        private fun fail() {
            if (!owned()) return
            if (lenses.size == 2) {
                val (first, second) = lenses.keys.toList()
                this@LiveCameras.close()
                failed(second, concurrentError)
                start(first)?.let { failed(first, it) }
            } else failed(source, cameraError)
        }

        fun close() {
            main.removeCallbacks(timeout)
            runCatching { session?.close() }
            runCatching { device?.close() }
            images?.close()
        }
    }
}
