// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import android.graphics.Bitmap
import android.opengl.EGL14 as EGL
import android.opengl.EGLExt
import android.opengl.GLES20 as GL
import android.opengl.GLUtils
import android.view.Surface
import java.io.Closeable
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * MediaCodec's input surface expects a GPU producer, not lockCanvas(). Use the
 * capture clock for presentation times, even when a frame or two had to be skipped.
 * Owned entirely by the recording thread, including partial initialization cleanup.
 */
internal class FeedbackCaptureSurface(private val surface: Surface) : Closeable {
    private var display = EGL.EGL_NO_DISPLAY
    private var context = EGL.EGL_NO_CONTEXT
    private var target = EGL.EGL_NO_SURFACE
    private var width = 0
    private var height = 0
    // Clip-space position, then texture coordinates. Android bitmaps start at the top.
    private val quad = ByteBuffer.allocateDirect(16 * 4).order(ByteOrder.nativeOrder()).asFloatBuffer().apply {
        put(floatArrayOf(-1f, 1f, 0f, 0f, -1f, -1f, 0f, 1f, 1f, 1f, 1f, 0f, 1f, -1f, 1f, 1f))
        rewind()
    }

    fun open() {
        display = EGL.eglGetDisplay(EGL.EGL_DEFAULT_DISPLAY)
        val version = IntArray(2)
        check(display != EGL.EGL_NO_DISPLAY && EGL.eglInitialize(display, version, 0, version, 1))
        val attributes = intArrayOf(
            EGL.EGL_RED_SIZE, 8, EGL.EGL_GREEN_SIZE, 8, EGL.EGL_BLUE_SIZE, 8,
            EGL.EGL_RENDERABLE_TYPE, EGL.EGL_OPENGL_ES2_BIT,
            EGL.EGL_SURFACE_TYPE, EGL.EGL_WINDOW_BIT, EGLExt.EGL_RECORDABLE_ANDROID, 1, EGL.EGL_NONE,
        )
        val configs = arrayOfNulls<android.opengl.EGLConfig>(1)
        check(EGL.eglChooseConfig(display, attributes, 0, configs, 0, 1, IntArray(1), 0))
        val config = checkNotNull(configs[0])
        context = EGL.eglCreateContext(
            display, config, EGL.EGL_NO_CONTEXT, intArrayOf(EGL.EGL_CONTEXT_CLIENT_VERSION, 2, EGL.EGL_NONE), 0,
        )
        check(context != EGL.EGL_NO_CONTEXT)
        target = EGL.eglCreateWindowSurface(display, config, surface, intArrayOf(EGL.EGL_NONE), 0)
        check(target != EGL.EGL_NO_SURFACE && EGL.eglMakeCurrent(display, target, target, context))

        val program = GL.glCreateProgram()
        fun attach(type: Int, code: String) {
            val shader = GL.glCreateShader(type)
            GL.glShaderSource(shader, code)
            GL.glCompileShader(shader)
            GL.glAttachShader(program, shader)
            GL.glDeleteShader(shader)
        }
        attach(GL.GL_VERTEX_SHADER,
            "attribute vec4 point; varying vec2 uv; void main() { gl_Position=vec4(point.xy,0.,1.); uv=point.zw; }")
        attach(GL.GL_FRAGMENT_SHADER,
            "precision mediump float; varying vec2 uv; uniform sampler2D frame; void main() { gl_FragColor=texture2D(frame,uv); }")
        GL.glLinkProgram(program)
        val linked = IntArray(1)
        GL.glGetProgramiv(program, GL.GL_LINK_STATUS, linked, 0)
        check(linked[0] == GL.GL_TRUE)
        GL.glUseProgram(program)
        val point = GL.glGetAttribLocation(program, "point")
        GL.glEnableVertexAttribArray(point)
        GL.glVertexAttribPointer(point, 4, GL.GL_FLOAT, false, 0, quad)
        val texture = IntArray(1)
        GL.glGenTextures(1, texture, 0)
        GL.glBindTexture(GL.GL_TEXTURE_2D, texture[0])
        GL.glTexParameteri(GL.GL_TEXTURE_2D, GL.GL_TEXTURE_MIN_FILTER, GL.GL_LINEAR)
        GL.glTexParameteri(GL.GL_TEXTURE_2D, GL.GL_TEXTURE_MAG_FILTER, GL.GL_LINEAR)
        GL.glTexParameteri(GL.GL_TEXTURE_2D, GL.GL_TEXTURE_WRAP_S, GL.GL_CLAMP_TO_EDGE)
        GL.glTexParameteri(GL.GL_TEXTURE_2D, GL.GL_TEXTURE_WRAP_T, GL.GL_CLAMP_TO_EDGE)
        check(GL.glGetError() == GL.GL_NO_ERROR)
    }

    fun draw(bitmap: Bitmap, atMs: Long, videoWidth: Int, videoHeight: Int) {
        if (width != bitmap.width || height != bitmap.height) {
            width = bitmap.width
            height = bitmap.height
            GLUtils.texImage2D(GL.GL_TEXTURE_2D, 0, bitmap, 0)
            // If the window turns or resizes, keep the whole picture without stretching it.
            val scale = minOf(videoWidth.toFloat() / width, videoHeight.toFloat() / height)
            val w = (width * scale).toInt()
            val h = (height * scale).toInt()
            GL.glViewport((videoWidth - w) / 2, (videoHeight - h) / 2, w, h)
        } else {
            GLUtils.texSubImage2D(GL.GL_TEXTURE_2D, 0, 0, 0, bitmap)
        }
        GL.glClear(GL.GL_COLOR_BUFFER_BIT)
        GL.glDrawArrays(GL.GL_TRIANGLE_STRIP, 0, 4)
        check(GL.glGetError() == GL.GL_NO_ERROR)
        check(EGLExt.eglPresentationTimeANDROID(display, target, atMs * 1_000_000L))
        check(EGL.eglSwapBuffers(display, target))
    }

    override fun close() {
        if (display != EGL.EGL_NO_DISPLAY) {
            EGL.eglMakeCurrent(display, EGL.EGL_NO_SURFACE, EGL.EGL_NO_SURFACE, EGL.EGL_NO_CONTEXT)
            if (target != EGL.EGL_NO_SURFACE) EGL.eglDestroySurface(display, target)
            if (context != EGL.EGL_NO_CONTEXT) EGL.eglDestroyContext(display, context)
            EGL.eglReleaseThread()
            EGL.eglTerminate(display)
        }
        surface.release()
    }
}
