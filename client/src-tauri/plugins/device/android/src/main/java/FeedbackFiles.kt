// SPDX-License-Identifier: Apache-2.0
package app.ophio.device

import java.io.File
import java.io.RandomAccessFile
import java.nio.file.Files
import java.security.MessageDigest
import java.util.UUID

/** Short-lived files in the app's private cache. A handle is issued here, never
 * interpreted as a path. The next process cannot reopen an earlier recording. */
internal class FeedbackFiles(private val root: File) {
    private val entries = mutableMapOf<String, FeedbackCapture.Output>()
    private val pending = mutableSetOf<File>()

    // The recorder writes one flat directory. Never recurse through a link
    // or infer which folder to delete from the path of an encoder output.
    private fun delete(dir: File): Boolean {
        check(dir.parentFile == root)
        if (!Files.isSymbolicLink(dir.toPath())) dir.listFiles()?.forEach { it.delete() }
        return dir.delete() || !dir.exists()
    }

    @Synchronized
    fun cleanUp() {
        root.listFiles()?.forEach { dir ->
            if (dir !in pending && dir.name !in entries) delete(dir)
        }
    }

    @Synchronized
    fun reserve(): File? {
        if (entries.size + pending.size >= 4) return null
        return File(root, UUID.randomUUID().toString()).also { pending.add(it) }
    }

    @Synchronized
    fun failed(dir: File) {
        if (pending.remove(dir)) delete(dir)
    }

    /** Hash once, off the UI thread, after the muxer has closed the file. */
    fun publish(dir: File, output: FeedbackCapture.Output): Map<String, Any> {
        synchronized(this) { check(dir in pending) }
        fun sizeOf(file: File): Long {
            check(file.parentFile == dir && file.isFile && !Files.isSymbolicLink(file.toPath()))
            return file.length().also { check(it > 0) }
        }
        val size = sizeOf(output.video)
        check(size <= FEEDBACK_VIDEO_BYTES && output.frames.size in 1..24)
        val digest = MessageDigest.getInstance("SHA-256")
        output.video.inputStream().use { input ->
            val buffer = ByteArray(64 * 1024)
            var total = 0L
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                digest.update(buffer, 0, count)
                total += count
            }
            check(total == size)
        }
        val result = mapOf(
            "id" to dir.name,
            "startedAtMs" to output.startedAtMs,
            "durationMs" to output.durationMs,
            "width" to output.width,
            "height" to output.height,
            "videoBytes" to size,
            "videoSha256" to digest.digest().joinToString("") { "%02x".format(it) },
            // If Android evicts the audio sidecar, don't present an MP4 that
            // includes narration as silent. Only an intentional mute has no WAV.
            "voiceBytes" to (output.voice?.let(::sizeOf) ?: 0L),
            "frames" to output.frames.map {
                mapOf("atMs" to it.atMs, "width" to it.width, "height" to it.height, "bytes" to sizeOf(it.file))
            },
        )
        synchronized(this) {
            check(pending.remove(dir))
            entries[dir.name] = output
        }
        return result
    }

    @Synchronized
    fun read(id: String, part: Any, offset: Long, length: Int): ByteArray {
        require(offset >= 0 && length in 1..(256 * 1024))
        val output = requireNotNull(entries[id])
        val file = requireNotNull(when (part) {
            "video" -> output.video
            "voice" -> output.voice
            is Int -> output.frames.getOrNull(part)?.file
            else -> null
        })
        return RandomAccessFile(file, "r").use { reader ->
            val size = reader.length()
            require(offset < size)
            reader.seek(offset)
            ByteArray(minOf(length.toLong(), size - offset).toInt()).also { reader.readFully(it) }
        }
    }

    @Synchronized
    fun video(id: String): File? = entries[id]?.video

    @Synchronized
    fun discard(id: String) {
        if (id !in entries) return
        check(delete(File(root, id)))
        entries.remove(id)
    }

    /** Forget handles immediately on screen replacement, delete off the UI thread. */
    @Synchronized
    fun forget() {
        entries.clear()
    }
}
