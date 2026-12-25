package com.telescope

import java.io.DataInputStream
import java.io.FileInputStream
import java.security.KeyStore
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import kotlin.concurrent.thread

// The phone's own server for the smoothness benchmark (automation/smoothness/phone.py): encoded frames come in on stdin, what the encoder is asked for goes out on stdout
object BenchPhone {
    // args: port, token, PKCS12 file (password "bench"), width, height, fps, the bitrate control's value
    @JvmStatic fun main(args: Array<String>) {
        val (width, height, fps) = args.slice(3..5).map { it.toInt() }
        val dynamic = if (args[6].toInt() == H264Stream.DYNAMIC) {
            DynamicBitrate(H264Stream.defaultBitrate(width, height, fps), H264Stream.dynamicCeiling(width, height, fps))
        } else null
        val say = { line: String -> synchronized(System.out) { println(line); System.out.flush() } }
        val keys = KeyStore.getInstance("PKCS12").apply { FileInputStream(args[2]).use { load(it, PASSWORD) } }
        val managers = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply { init(keys, PASSWORD) }
        val tls = SSLContext.getInstance("TLS").apply { init(managers.keyManagers, null, null) }
        val server = MjpegServer(
            args[0].toInt(), { "{}" }, { asked -> if (asked["action"] == "keyframe") say("key"); "{\"ok\":true}" }, tokens = { listOf(args[1]) },
            requestKeyFrame = { say("key") },
            onH264Link = { sample -> dynamic?.update(sample)?.let { say("bitrate $it") } },
            dynamicBitrate = { dynamic?.bitrate ?: 0 },
            dynamicFull = { dynamic?.full == true },
            socketFactory = tls.serverSocketFactory,
        )
        server.dynamicH264 = dynamic != null
        server.start()
        say("bitrate ${dynamic?.bitrate ?: H264Stream.bitrateFor(args[6].toInt(), width, height, fps)}")
        say("ready")
        val input = DataInputStream(System.`in`.buffered(1 shl 20))
        while (true) {
            val size = try { input.readInt() } catch (_: java.io.EOFException) { break }
            val key = input.readByte().toInt() != 0
            server.sendH264(ByteArray(size).also { input.readFully(it) }, key, config = false)
        }
        thread(isDaemon = true) { server.stop() }.join(1000)
        kotlin.system.exitProcess(0)
    }

    private val PASSWORD = "bench".toCharArray()
}
