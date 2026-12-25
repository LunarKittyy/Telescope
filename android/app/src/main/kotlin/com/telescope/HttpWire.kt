package com.telescope

import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import javax.net.ServerSocketFactory
import kotlin.concurrent.thread
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

// Shared HTTP/1.1 subset: read request/body, check bearer token, write response
object HttpWire {
    const val MAX_HEADER_BYTES = 16 * 1024
    const val MAX_BODY_BYTES = 4 * 1024
    const val MAX_CONTROL_BODY_BYTES = 1024 * 1024  // /v1/control carries the notes and the steps to draw, read only after the token check
    // The whole request, not each read: a peer trickling a byte at a time still gets cut off.
    const val REQUEST_DEADLINE_MS = 5_000
    private const val ACCEPT_RETRY_MS = 200L
    private const val BEARER_PREFIX = "Bearer "

    data class Request(
        val method: String,
        val path: String,
        val query: String,
        val headers: Map<String, String>,
        val leftoverBody: ByteArray,
        val deadlineAtMs: Long = Long.MAX_VALUE,
    )

    // A bound listening socket; SO_REUSEADDR goes on first, so a quick restart doesn't hit EADDRINUSE
    fun listen(factory: ServerSocketFactory, host: String, port: Int, backlog: Int): ServerSocket {
        val socket = factory.createServerSocket()
        try {
            socket.reuseAddress = true
            socket.bind(InetSocketAddress(InetAddress.getByName(host), port), backlog)
        } catch (e: Exception) {
            socket.close()
            throw e
        }
        return socket
    }

    // Hands every connection to serve while running and server is still current(); onDead, once, when it went away underneath
    fun acceptLoop(name: String, server: ServerSocket, running: AtomicBoolean, current: () -> ServerSocket?,
                   onDead: () -> Unit = {}, serve: (Socket) -> Unit) {
        thread(name = name, isDaemon = true) {
            while (running.get() && current() === server) {
                try {
                    serve(server.accept())
                } catch (e: Exception) {
                    if (!running.get() || current() !== server) break
                    runCatching { android.util.Log.e("HttpWire", "$name error", e) }  // unit tests have no Log
                    if (SessionServer.wentAway(server, e)) { onDead(); break }
                    Thread.sleep(ACCEPT_RETRY_MS)  // out of files, say: don't spin
                }
            }
        }
    }

    // Reads and parses request line/headers, bounded by MAX_HEADER_BYTES; returns null on error. The buffered read can overshoot into the body, so leftoverBody carries those bytes forward for readBody() to prepend.
    fun readRequest(socket: Socket, deadlineMs: Int = REQUEST_DEADLINE_MS): Request? {
        val deadlineAtMs = IntervalClock.nowMs() + deadlineMs
        return closingAfter(socket, deadlineMs.toLong()) { readRequestUntil(socket, deadlineAtMs) }
    }

    // The read timeout restarts with every byte of a TLS handshake or record, so the deadline also closes the socket.
    private fun <T> closingAfter(socket: Socket, ms: Long, read: () -> T): T {
        val guard = deadlines.schedule({ try { socket.close() } catch (_: Exception) {} }, ms, TimeUnit.MILLISECONDS)
        try {
            return read()
        } finally {
            guard.cancel(false)
        }
    }

    private val deadlines = Executors.newSingleThreadScheduledExecutor { r -> Thread(r, "http-deadline").apply { isDaemon = true } }

    private fun readRequestUntil(socket: Socket, deadlineAtMs: Long): Request? {
        val inp = socket.getInputStream()
        val buf = ByteArray(4096)
        val sb = StringBuilder()
        while (!sb.contains("\r\n\r\n") && !sb.contains("\n\n")) {
            if (sb.length >= MAX_HEADER_BYTES) {
                sendError(socket.getOutputStream(), 431, "Request Header Fields Too Large")
                socket.close()
                return null
            }
            if (!armTimeout(socket, deadlineAtMs)) { socket.close(); return null }
            val n = inp.read(buf)
            if (n <= 0) { socket.close(); return null }
            sb.append(String(buf, 0, n, Charsets.ISO_8859_1))
        }
        val raw = sb.toString()
        val term = if (raw.contains("\r\n\r\n")) "\r\n\r\n" else "\n\n"
        val termIdx = raw.indexOf(term)
        val headerPart = raw.substring(0, termIdx)
        val leftover = raw.substring(termIdx + term.length)

        val lines = headerPart.split("\r\n", "\n")
        val requestLine = lines.firstOrNull() ?: ""
        val parts = requestLine.split(" ")
        if (parts.size < 2 || (parts[0] != "GET" && parts[0] != "POST")) {
            sendError(socket.getOutputStream(), 400, "Bad Request")
            socket.close()
            return null
        }
        val method = parts[0]
        val fullPath = parts[1]
        val path = fullPath.substringBefore("?")
        val query = fullPath.substringAfter("?", "")

        val headers = mutableMapOf<String, String>()
        for (line in lines.drop(1)) {
            if (line.isBlank()) continue
            val idx = line.indexOf(':')
            if (idx <= 0) continue
            headers[line.substring(0, idx).trim().lowercase()] = line.substring(idx + 1).trim()
        }

        return Request(method, path, query, headers, leftover.toByteArray(Charsets.ISO_8859_1), deadlineAtMs)
    }

    // Sets the socket timeout to what's left before the deadline; false once it has passed.
    private fun armTimeout(socket: Socket, deadlineAtMs: Long): Boolean {
        val remaining = deadlineAtMs - IntervalClock.nowMs()
        if (remaining <= 0) return false
        socket.soTimeout = minOf(remaining, Int.MAX_VALUE.toLong()).toInt()
        return true
    }

    // Reads Content-Length bytes bounded by maxBytes; null on error (response already sent)
    fun readBody(socket: Socket, request: Request, maxBytes: Int = MAX_BODY_BYTES): ByteArray? {
        val length = request.headers["content-length"]?.toIntOrNull()
        if (length == null || length < 0) {
            sendError(socket.getOutputStream(), 400, "Bad Request")
            return null
        }
        if (length > maxBytes) {
            sendError(socket.getOutputStream(), 413, "Payload Too Large")
            return null
        }
        val out = ByteArray(length)
        val fromLeftover = minOf(request.leftoverBody.size, length)
        System.arraycopy(request.leftoverBody, 0, out, 0, fromLeftover)
        var read = fromLeftover
        if (read == length) return out
        val remaining = request.deadlineAtMs - IntervalClock.nowMs()
        if (remaining <= 0) { sendError(socket.getOutputStream(), 408, "Request Timeout"); return null }
        return closingAfter(socket, remaining) {
            val inp = socket.getInputStream()
            while (read < length) {
                if (!armTimeout(socket, request.deadlineAtMs)) { sendError(socket.getOutputStream(), 408, "Request Timeout"); return@closingAfter null }
                val n = inp.read(out, read, length - read)
                if (n <= 0) { sendError(socket.getOutputStream(), 400, "Bad Request"); return@closingAfter null }
                read += n
            }
            out
        }
    }

    fun isJsonBody(request: Request): Boolean =
        request.headers["content-type"]?.startsWith("application/json") == true

    // Parses flat JSON object to string-keyed map; numeric 1 and string "1" both collapse to "1" since the camera-control parser downstream expects stringified values either way.
    fun parseJsonParams(body: ByteArray): Map<String, String>? {
        // Anything but an object is refused unparsed: a body of nested arrays would recurse the parser off the stack
        if (body.firstOrNull { it.toInt().toChar() !in JSON_SPACE } != '{'.code.toByte()) return null
        return try {
            Json.parseToJsonElement(String(body, Charsets.UTF_8))
                .jsonObject
                .mapValues { (_, v) -> v.jsonPrimitive.content }
        } catch (_: Exception) {
            null
        } catch (_: StackOverflowError) {
            // Nesting inside the object still recurses; an Error escaping this thread would end the whole app
            null
        }
    }

    private const val JSON_SPACE = " \t\r\n"

    // The bearer token a request carries, or null when it has none.
    fun bearerToken(request: Request): String? {
        val header = request.headers["authorization"] ?: return null
        if (!header.startsWith(BEARER_PREFIX)) return null
        return header.substring(BEARER_PREFIX.length)
    }

    // Constant-time check against every paired computer's token; an empty list fails closed.
    fun bearerMatchesAny(tokens: List<String>, request: Request): Boolean {
        val provided = bearerToken(request)?.toByteArray(Charsets.UTF_8) ?: return false
        var ok = false
        for (token in tokens) {
            if (MessageDigest.isEqual(token.toByteArray(Charsets.UTF_8), provided)) ok = true
        }
        return ok
    }

    // Device-to-desktop only; no CORS header needed.
    fun sendJson(out: OutputStream, json: String) {
        val body = json.toByteArray(Charsets.UTF_8)
        val hdr = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n" +
            "Content-Length: ${body.size}\r\n\r\n"
        out.write(hdr.toByteArray(Charsets.UTF_8))
        out.write(body)
        out.flush()
    }

    fun sendError(out: OutputStream, code: Int, reason: String, errorCode: String? = null) {
        try {
            val body = Json.encodeToString(ApiError.serializer(), ApiError(reason, errorCode)).toByteArray(Charsets.UTF_8)
            val hdr = "HTTP/1.1 $code $reason\r\nContent-Type: application/json\r\n" +
                "Content-Length: ${body.size}\r\nConnection: close\r\n\r\n"
            out.write(hdr.toByteArray(Charsets.UTF_8))
            out.write(body)
            out.flush()
        } catch (_: Exception) {}
    }
}
