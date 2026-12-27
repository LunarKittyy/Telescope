package com.telescope

import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.os.Build

// The two formats a Light stream comes in. A viewer tells them apart by their parameter sets, so one stream can go from one to the other.
enum class LightFormat(val mime: String, val sei: ByteArray, val aud: ByteArray) {
    H264("video/avc", byteArrayOf(0, 0, 0, 1, 0x06), H264Stream.AUD),
    H265("video/hevc", byteArrayOf(0, 0, 0, 1, 0x4E, 0x01), byteArrayOf(0, 0, 0, 1, 0x46, 0x01, 0x50)),
}

/**
 * When a Light stream runs in H.265, and when it goes back. Every stream starts in H.264. H.265 takes over where it shows: once the
 * bitrate has been at most half of what Auto gives the size and rate for [SCARCE_MS], because the link carries no more, because Auto stops
 * at 30 Mbps or because a low one was picked. With more bits a phone's two encoders look alike. The H.264 before it is also what it is
 * measured against: it goes back when its pictures come out later, fewer or not at all.
 *
 * Fed by the camera's results ([cameraFrame]) and the encoder's packets ([packet]) on their own threads.
 */
class H265Choice {
    enum class Step { STAY, TRY, BACK }

    private class Out(val atMs: Long, val delayMs: Double?)

    /** Why H.265 was given up in this run, for the state: one of the codes below, or null. */
    @Volatile var failure: String? = null
        private set
    /** Whether the encoder that runs now is the H.265 one. */
    @Volatile var running = false
        private set
    /** Whether the bitrate has been low enough for long enough that H.265 shows, whoever may take it. */
    @Volatile var helps = false
        private set
    private var allowed = false
    private val taken = ArrayDeque<Long>()  // when the camera's results came
    private val out = ArrayDeque<Out>()
    private var sinceMs = -1L       // the first result since the encoder that runs now began
    private var scarceSinceMs = -1L
    private var triedMs = -SCARCE_MS
    private var framesUnanswered = 0  // camera frames since the last packet
    private var lastCapFps: Int? = null
    private var usualMs: Double? = null  // H.264's delay from the camera to the packet, from just before H.265 took over
    private var usualGapMs = 0L  // and the time between the camera's frames then

    /** The computer takes H.265 or doesn't. Told yes again after a failure, it's tried once more. */
    @Synchronized
    fun allow(on: Boolean) {
        allowed = on
        if (on) failure = null
    }

    /** The stream stays H.264 for now, whatever its bitrate. */
    @Synchronized
    fun rest() {
        scarceSinceMs = -1
        helps = false
    }

    /** Another encoder runs from now on. */
    @Synchronized
    fun began(h265: Boolean) {
        running = h265
        restart()
        if (!h265) usualMs = null
    }

    // What the encoder did so far no longer counts
    private fun restart() {
        taken.clear(); out.clear()
        sinceMs = -1; framesUnanswered = 0
    }

    @Synchronized
    fun failed(why: String) {
        failure = why
    }

    @Synchronized
    fun packet(nowMs: Long, delayMs: Double?) {
        framesUnanswered = 0
        out.addLast(Out(nowMs, delayMs))
        while (nowMs - out.first().atMs > WINDOW_MS) out.removeFirst()
    }

    /**
     * The camera took a frame; what to do now. [capFps]: the rate the encoder drops frames down to, null when it takes them all.
     * [alone]: only one computer watches and it said it takes H.265.
     */
    @Synchronized
    fun cameraFrame(nowMs: Long, width: Int, height: Int, fps: Int, bitrate: Int, capFps: Int?, alone: Boolean): Step {
        // A pause (a photo, the camera off) says nothing about the encoder
        if (taken.isNotEmpty() && nowMs - taken.last() > PAUSE_MS) restart()
        // Neither do frames that were dropped for a cap that no longer counts
        if (capFps != lastCapFps) restart()
        lastCapFps = capFps
        taken.addLast(nowMs)
        framesUnanswered++
        while (nowMs - taken.first() > WINDOW_MS) taken.removeFirst()
        if (sinceMs < 0) sinceMs = nowMs
        val wanted = allowed && alone && failure == null
        if (!scarce(width, height, fps, bitrate)) scarceSinceMs = -1 else if (scarceSinceMs < 0) scarceSinceMs = nowMs
        helps = scarceSinceMs >= 0 && nowMs - scarceSinceMs >= SCARCE_MS
        if (running) {
            if (!wanted) return Step.BACK
            trouble(nowMs, fps, capFps)?.let { failure = it; return Step.BACK }
            return Step.STAY
        }
        if (!wanted || !helps || nowMs < triedMs + SCARCE_MS || nowMs - sinceMs < WINDOW_MS) return Step.STAY
        usualMs = delay() ?: return Step.STAY
        usualGapMs = gap()
        triedMs = nowMs  // one that can't be tried right now is asked for again later
        return Step.TRY
    }

    private fun trouble(nowMs: Long, fps: Int, capFps: Int?): String? {
        val quietMs = nowMs - (out.lastOrNull()?.atMs ?: sinceMs)
        if (framesUnanswered >= SILENT_FRAMES && quietMs >= SILENT_MS) return SILENT
        if (nowMs - sinceMs < WINDOW_MS + SETTLE_MS) return null
        val asked = minOf(taken.size, (capFps ?: Int.MAX_VALUE / WINDOW_MS.toInt()) * WINDOW_MS.toInt() / 1000)
        if (out.size < asked * KEEPS_UP) return SLOW
        val usual = usualMs ?: return null
        val now = delay() ?: return null
        val late = usual + maxOf(LATE_MS, 1000.0 / fps.coerceAtLeast(1))
        if (now <= late) return null
        // Slower frames (in the dark, or for heat) are exposed for longer and as many are on their way: that much later is the camera's doing
        val slower = if (usualGapMs > 0) maxOf(1.0, gap().toDouble() / usualGapMs) else 1.0
        return LATE.takeIf { now > late * slower }
    }

    /** The time between the camera's frames lately: a longer one of them, so a change of pace isn't held against the encoder halfway. */
    private fun gap(): Long = taken.zipWithNext { a, b -> b - a }.sorted().let { if (it.isEmpty()) 0L else it[it.size * 3 / 4] }

    /** The middle one of the delays lately, null with too few to say. */
    private fun delay(): Double? = out.mapNotNull { it.delayMs }.sorted().takeIf { it.size >= DELAYS }?.let { it[it.size / 2] }

    companion object {
        const val SCARCE_MS = 5_000L
        const val WINDOW_MS = 3_000L
        const val SETTLE_MS = 1_000L     // the first pictures wait for the encoder to get going
        const val PAUSE_MS = 700L        // longer than the slowest exposure of a stream
        const val SILENT_MS = 600L
        const val SILENT_FRAMES = 8
        const val KEEPS_UP = 0.85        // of the frames it was given
        const val LATE_MS = 20.0         // or a frame, whichever is longer
        const val DELAYS = 15

        // The state's h265_error; the computer remembers it for this phone
        const val REFUSED = "refused"    // no encoder took the size, or it wouldn't start
        const val STOPPED = "stopped"
        const val SILENT = "silent"
        const val SLOW = "slow"
        const val LATE = "late"
        const val REORDERS = "reorders"  // pictures out of order, which a viewer would have to hold back

        fun scarce(width: Int, height: Int, fps: Int, bitrate: Int): Boolean = bitrate in 1..H264Stream.sized(width, height, fps) / 2

        /** The name of the phone's hardware H.265 encoder that takes this size and rate by its own account, or null. */
        fun encoder(width: Int, height: Int, fps: Int): String? = hardware.firstOrNull { info ->
            runCatching {
                val video = info.getCapabilitiesForType(LightFormat.H265.mime).videoCapabilities
                video != null && video.getSupportedFrameRatesFor(width, height).upper >= fps
            }.getOrDefault(false)
        }?.name

        /** Whether the phone has one at all. */
        val available: Boolean get() = hardware.isNotEmpty()

        // Android 10 on, which can say what is hardware and can be asked for no B-pictures
        private val hardware: List<MediaCodecInfo> by lazy {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) emptyList()
            else runCatching {
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.filter { info ->
                    info.isEncoder && info.isHardwareAccelerated && info.supportedTypes.any { it.equals(LightFormat.H265.mime, ignoreCase = true) } &&
                        info.getCapabilitiesForType(LightFormat.H265.mime).profileLevels.any { it.profile == MediaCodecInfo.CodecProfileLevel.HEVCProfileMain }
                }
            }.getOrDefault(emptyList())
        }
    }
}
