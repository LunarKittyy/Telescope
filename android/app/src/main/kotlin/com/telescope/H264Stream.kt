package com.telescope

import java.nio.ByteBuffer
import java.util.ArrayDeque
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

// Pure pieces of the H.264 stream, kept free of Android so they run as JVM tests.
object H264Stream {
    const val CODEC_MJPEG = "mjpeg"
    const val CODEC_H264 = "h264"
    const val CODEC_H265 = "h265"  // only in the state's list of what the phone encodes: a Light stream is "h264" in both formats

    const val MIN_BPS = 1_000_000
    const val DYNAMIC_MIN_BPS = 300_000  // Dynamic on a link thinner than MIN_BPS: a softer picture beats skipped frames
    const val MAX_BPS = 100_000_000       // what the desktop's slider goes up to
    const val AUTO_MAX_BPS = 30_000_000   // Auto stays at most this, as it always has
    const val DYNAMIC = -1  // the bitrate control's value for DynamicBitrate
    const val STEADY = -2   // Auto's bitrate that stays put over Wi-Fi too
    const val LATENCY_BUDGET_MS = 1_000L  // the oldest a waiting packet may get, in every bitrate mode; past it the viewer skips ahead

    // Roughly 8 Mbps for 1080p30, scaled by pixels per second.
    internal fun sized(width: Int, height: Int, fps: Int): Long = width.toLong() * height * fps.coerceAtLeast(1) * 13 / 100

    fun defaultBitrate(width: Int, height: Int, fps: Int): Int =
        sized(width, height, fps).coerceIn(MIN_BPS.toLong(), AUTO_MAX_BPS.toLong()).toInt()

    /** Most Dynamic sends at this size and rate: past about 2.5 times Auto's sizing the extra data doesn't show.
     *  [encoderMax] is what this phone's encoder takes. Whole 0.1 Mbps, like the bitrates Dynamic picks. */
    fun dynamicCeiling(width: Int, height: Int, fps: Int, encoderMax: Int = MAX_BPS): Int {
        val top = minOf(MAX_BPS, encoderMax).coerceAtLeast(MIN_BPS).toLong()
        return (sized(width, height, fps) * 5 / 2 / 100_000 * 100_000).coerceIn(MIN_BPS.toLong(), top).toInt()
    }

    /** Most Dynamic sends for cleaner video: as much as the encoder takes, up to the slider's top. */
    fun cleanCeiling(encoderMax: Int = MAX_BPS): Int = minOf(MAX_BPS, encoderMax).coerceAtLeast(MIN_BPS)

    // An access unit delimiter. Sent after each frame's packet: a decoder only knows a frame has
    // ended when the next one starts, so without it every frame would wait for the one after.
    val AUD = byteArrayOf(0, 0, 0, 1, 0x09, 0xF0.toByte())

    // "TELESCOPE-TIME11": the user_data_unregistered UUID that marks the capture time SEI
    private val TIME_UUID = "TELESCOPE-TIME11".toByteArray(Charsets.US_ASCII)
    // "TELESCOPE-CROP11": the one that marks the crop the camera reported for the picture, a second message in the same SEI
    private val CROP_UUID = "TELESCOPE-CROP11".toByteArray(Charsets.US_ASCII)
    // "TELESCOPE-LENS11": the id of the lens that took the picture and the computer's switch it came from, a third message in the same SEI
    private val LENS_UUID = "TELESCOPE-LENS11".toByteArray(Charsets.US_ASCII)
    // Far past any camera id, and short enough for the message's one size byte
    private const val LENS_BYTES = 64
    private val EMPTY_BYTES = ByteArray(0)
    // Max RBSP: 27 (time) + 34 (crop) + 23 + 64 (lens) + 1 (rbsp trailing) = 149 bytes
    private const val MAX_RBSP = 160
    // Worst-case escaped SEI: 6 (header) + 149 + 75 (0x03 bytes) = 230 bytes
    private const val MAX_SEI = 256
    private val seiScratch = ThreadLocal.withInitial { Array(2) { i -> ByteArray(if (i == 0) MAX_RBSP else MAX_SEI) } }

    // Writes the escaped SEI NAL unit into `dst` and returns its byte length.
    private fun encodeSei(dst: ByteArray, rbsp: ByteArray, realtime: Boolean, timeNs: Long, share: FloatArray?, lens: String?, switch: Long, format: LightFormat): Int {
        var r = 0
        // Payload type 5 (user data unregistered), size 25: the UUID, the clock byte and the time
        rbsp[r++] = 5
        rbsp[r++] = 25
        TIME_UUID.copyInto(rbsp, r); r += TIME_UUID.size
        rbsp[r++] = if (realtime) 0 else 1
        rbsp[r++] = (timeNs ushr 56).toByte()
        rbsp[r++] = (timeNs ushr 48).toByte()
        rbsp[r++] = (timeNs ushr 40).toByte()
        rbsp[r++] = (timeNs ushr 32).toByte()
        rbsp[r++] = (timeNs ushr 24).toByte()
        rbsp[r++] = (timeNs ushr 16).toByte()
        rbsp[r++] = (timeNs ushr 8).toByte()
        rbsp[r++] = timeNs.toByte()
        if (share != null && share.size == 4) {
            rbsp[r++] = 5
            rbsp[r++] = 32
            CROP_UUID.copyInto(rbsp, r); r += CROP_UUID.size
            for (v in share) {
                val bits = v.toRawBits()
                rbsp[r++] = (bits ushr 24).toByte()
                rbsp[r++] = (bits ushr 16).toByte()
                rbsp[r++] = (bits ushr 8).toByte()
                rbsp[r++] = bits.toByte()
            }
        }
        if (lens != null && lens.isNotEmpty()) {
            var ascii = lens.length <= LENS_BYTES
            if (ascii) {
                for (i in 0 until lens.length) {
                    if (lens[i].code >= 0x80) { ascii = false; break }
                }
            }
            if (ascii) {
                val idLen = lens.length
                rbsp[r++] = 5
                rbsp[r++] = (16 + idLen + 5).toByte()
                LENS_UUID.copyInto(rbsp, r); r += LENS_UUID.size
                for (i in 0 until idLen) rbsp[r++] = lens[i].code.toByte()
                // A NUL ends the id, then the switch number as 4 bytes
                rbsp[r++] = 0
                rbsp[r++] = (switch ushr 24).toByte()
                rbsp[r++] = (switch ushr 16).toByte()
                rbsp[r++] = (switch ushr 8).toByte()
                rbsp[r++] = switch.toByte()
            } else {
                val id = lens.toByteArray(Charsets.UTF_8)
                if (id.size in 1..LENS_BYTES) {
                    rbsp[r++] = 5
                    rbsp[r++] = (16 + id.size + 5).toByte()
                    LENS_UUID.copyInto(rbsp, r); r += LENS_UUID.size
                    id.copyInto(rbsp, r); r += id.size
                    rbsp[r++] = 0
                    rbsp[r++] = (switch ushr 24).toByte()
                    rbsp[r++] = (switch ushr 16).toByte()
                    rbsp[r++] = (switch ushr 8).toByte()
                    rbsp[r++] = switch.toByte()
                }
            }
        }
        rbsp[r++] = 0x80.toByte()
        // Emulation prevention: an 03 goes in after each 00 00 that a 00..03 follows, so nothing in it looks like a start code
        val head = format.sei
        head.copyInto(dst, 0)
        var w = head.size
        var zeros = 0
        for (i in 0 until r) {
            val b = rbsp[i]
            val u = b.toInt() and 0xFF
            if (zeros >= 2 && u <= 3) {
                dst[w++] = 3
                zeros = 0
            }
            dst[w++] = b
            zeros = if (u == 0) zeros + 1 else 0
        }
        return w
    }

    /**
     * An SEI NAL unit carrying the frame's capture time, to go in front of its packet. [realtime] says which clock
     * [timeNs] is on: true = elapsed realtime (clock byte 0), false = System.nanoTime (1); null sends none. [share] is the
     * crop the camera reported for the frame as the `zoom` control's ratio, crop, x and y; a computer finds the frame by its time, so it goes only with one,
     * as does [lens], the id `/v1/state` lists the lens that took it under, with [switch] after it: the number of the computer's last
     * `camera` control the camera had carried out, 0 before any.
     */
    fun captureTimeSei(realtime: Boolean?, timeNs: Long, share: FloatArray? = null, lens: String? = null, switch: Long = 0,
                       format: LightFormat = LightFormat.H264): ByteArray {
        if (realtime == null) return EMPTY_BYTES
        val scratch = seiScratch.get()!!
        val len = encodeSei(scratch[1], scratch[0], realtime, timeNs, share, lens, switch, format)
        return scratch[1].copyOf(len)
    }

    // Read the codec bytes straight into the packet, between its capture time and delimiter
    fun packet(codec: ByteBuffer, realtime: Boolean?, timeNs: Long, share: FloatArray? = null, lens: String? = null, switch: Long = 0,
               format: LightFormat = LightFormat.H264): ByteArray {
        val size = codec.remaining()
        val aud = format.aud
        if (realtime == null) {
            val packet = ByteArray(size + aud.size)
            codec.get(packet, 0, size)
            aud.copyInto(packet, size)
            return packet
        }
        val scratch = seiScratch.get()!!
        val seiBuf = scratch[1]
        val seiLen = encodeSei(seiBuf, scratch[0], realtime, timeNs, share, lens, switch, format)
        val packet = ByteArray(seiLen + size + aud.size)
        seiBuf.copyInto(packet, 0, 0, seiLen)
        codec.get(packet, seiLen, size)
        aud.copyInto(packet, seiLen + size)
        return packet
    }

    // 0 asks for the default; anything else is clamped to what the desktop's slider offers.
    fun bitrateFor(requested: Int, width: Int, height: Int, fps: Int): Int =
        if (requested <= 0) defaultBitrate(width, height, fps) else requested.coerceIn(MIN_BPS, MAX_BPS)
}

/**
 * One viewer's backlog of Annex-B packets. A decoder can only start at a keyframe, and after the
 * backlog overflows it has to start over at one too, so non-key packets are dropped until the next
 * keyframe arrives. [offer] returns true when the encoder should be asked for a keyframe.
 *
 * It also measures the link for [DynamicBitrate]: how long packets wait to go out ([takeQueueMs]) and how much
 * the socket took ([takeSentBytes]); the sender reports what it writes with [written].
 */
class H264ClientQueue(
    private val capacity: Int = 90,
    private val clock: () -> Long = PhoneStats::monotonicMs,
    private val onWaited: (Long) -> Unit = {},  // how long each packet waited, for the Stats card
) {
    private val lock = ReentrantLock()
    private val ready = lock.newCondition()
    private val packets = ArrayDeque<ByteArray>()
    private val queuedAt = ArrayDeque<Long>()
    private val isKey = ArrayDeque<Boolean>()
    private var config: ByteArray? = null
    private var waitingForKey = true

    /** A backlog whose oldest packet waited longer than this also overflows: every mode skips ahead rather than lag. */
    @Volatile var maxWaitMs: Long = H264Stream.LATENCY_BUDGET_MS

    private var shortestWaitMs = -1L  // since the last takeQueueMs(); -1 = nothing went out
    private var writingSinceMs = -1L  // a packet handed to the sender and not yet written
    private var sentBytes = 0L
    private var keyWriting = false  // a keyframe is going out: on a thin link it can take a second, which isn't lag
    private var keyDoneMs = Long.MIN_VALUE

    /** Codec config (SPS/PPS): sent ahead of the next keyframe. A new one replaces what's queued. */
    fun offerConfig(bytes: ByteArray) = lock.withLock {
        config = bytes
        clear()
    }

    fun offer(packet: ByteArray, key: Boolean): Boolean = lock.withLock {
        val now = clock()
        if (waitingForKey) {
            if (!key) return false
            waitingForKey = false
            config?.let { add(it, now, true) }
        } else if (packets.size >= capacity || (queuedAt.isNotEmpty() && !keyWriting && now - maxOf(queuedAt.first(), keyDoneMs) > maxWaitMs)) {
            clear()
            if (!key) return true
            // The overflowing frame is itself a keyframe: restart from it rather than drop it and ask for another
            waitingForKey = false
            config?.let { add(it, now, true) }
        }
        add(packet, now, key)
        ready.signal()
        false
    }

    fun poll(timeoutMs: Long): ByteArray? = lock.withLock {
        var waitNs = TimeUnit.MILLISECONDS.toNanos(timeoutMs)
        while (packets.isEmpty()) {
            if (waitNs <= 0) return null
            waitNs = ready.awaitNanos(waitNs)
        }
        val now = clock()
        val waited = now - queuedAt.remove()
        onWaited(waited)
        if (shortestWaitMs < 0 || waited < shortestWaitMs) shortestWaitMs = waited
        writingSinceMs = now
        if (isKey.poll() == true) keyWriting = true
        packets.poll()
    }

    /** [bytes] more of the packet poll() last returned went into the socket; [done] once all of it has. */
    fun written(bytes: Int, done: Boolean) = lock.withLock {
        if (done) {
            writingSinceMs = -1
            if (keyWriting) { keyWriting = false; keyDoneMs = clock() }
        }
        sentBytes += bytes
    }

    /**
     * The shortest wait a packet had since the last call: a queue that stays, not a keyframe's burst that clears.
     * When nothing went out at all, how long the oldest is waiting, or the write in progress has taken.
     */
    fun takeQueueMs(): Long = lock.withLock {
        val now = clock()
        val shortest = shortestWaitMs
        shortestWaitMs = -1
        if (shortest >= 0) return shortest
        maxOf(queuedAt.peek()?.let { now - it } ?: 0L, if (writingSinceMs >= 0) now - writingSinceMs else 0L)
    }

    /** Bytes written since the last call. */
    fun takeSentBytes(): Long = lock.withLock { sentBytes.also { sentBytes = 0 } }

    fun size(): Int = lock.withLock { packets.size }

    private fun add(packet: ByteArray, now: Long, key: Boolean) {
        packets.add(packet)
        queuedAt.add(now)
        isKey.add(key)
    }

    private fun clear() {
        packets.clear()
        queuedAt.clear()
        isKey.clear()
        waitingForKey = true
    }
}

/** What a capture request remembers: the computer's switch it was built after, and the preview recovery it belongs to. */
data class RequestTag(val switch: Long, val recovery: Long?)

class SwitchStamp {
    @Volatile var number = 0L
    fun tag(recovery: Long?) = RequestTag(number, recovery)
}

/** What a frame is tagged with: the crop its camera reported, that camera's lens id and the computer's switch it came from. */
class FrameTag(val share: FloatArray, val lens: String?, val switch: Long = 0)

/**
 * The crop the camera reported for each recent frame and its lens, by its sensor time in microseconds, for the encoder to tag
 * the frame with. A frame gets what was logged at its own time, give or take TOLERANCE_US (a time cut to microseconds, an offset between
 * clocks sampled a little off), which is far less than a frame at any rate, so it never gets its neighbour's. The encoder's
 * time is on one of a few clocks ([begin]): the likeliest is tried first and waited for a little, as the camera's result now
 * and then comes a few ms after the frame; a clock that keeps matching when the likeliest doesn't becomes the likeliest.
 */
class CropLog(private val capacity: Int = 64) {
    private val lock = ReentrantLock()
    private val arrived = lock.newCondition()
    private val shares = java.util.TreeMap<Long, FrameTag>()
    // What to add to an encoder time to put it on the camera's clock, likeliest first
    private var offsets = longArrayOf(0L)
    // Frames in a row found on a clock other than the likeliest
    private var elsewhere = 0

    fun put(timeUs: Long, share: FloatArray, lens: String? = null, switch: Long = 0) = lock.withLock {
        shares[timeUs] = FrameTag(share, lens, switch)
        while (shares.size > capacity) shares.pollFirstEntry()
        arrived.signalAll()
    }

    // Preview uses the sensor clock and must not wait for a late result or change the encoder's clock selection.
    fun forPreview(timeUs: Long): FloatArray? = lock.withLock {
        shares.floorEntry(timeUs + TOLERANCE_US)?.takeIf { timeUs - it.key <= MAX_GAP_US }?.value?.share
    }

    /** A new encoder, whose times are on the camera's clock once [offsetsUs] (likeliest first) is added. */
    fun begin(offsetsUs: LongArray) = lock.withLock {
        shares.clear()
        offsets = offsetsUs.distinct().toLongArray().takeIf { it.isNotEmpty() } ?: longArrayOf(0L)
        elsewhere = 0
    }

    /**
     * The crop of the frame the encoder stamped [encoderUs], or null when its result hasn't come. Waits up to [waitMs], only
     * while that frame's result on the likeliest clock is the next one due, so a lost result or a wrong clock never holds the caller long.
     */
    fun take(encoderUs: Long, waitMs: Long): FloatArray? = takeTag(encoderUs, waitMs)?.share

    /** [take], with the lens that took the frame. */
    fun takeTag(encoderUs: Long, waitMs: Long): FrameTag? = lock.withLock {
        val deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(waitMs)
        // Only the likeliest clock until the wait is over: on another, an earlier frame's result can sit at this one's time
        var share = at(encoderUs + offsets[0])?.also { found(0) }
        while (share == null && due(encoderUs)) {
            val left = deadline - System.nanoTime()
            if (left <= 0) break
            arrived.awaitNanos(left)
            share = at(encoderUs + offsets[0])?.also { found(0) }
        }
        share ?: find(encoderUs)
    }

    private fun find(encoderUs: Long): FrameTag? {
        for (i in offsets.indices) {
            val share = at(encoderUs + offsets[i]) ?: continue
            found(i)
            return share
        }
        return null
    }

    // The frame's result on the likeliest clock hasn't come and is the next one due
    private fun due(encoderUs: Long): Boolean {
        if (shares.isEmpty()) return false
        val first = encoderUs + offsets[0]
        val newest = shares.lastKey()
        return first > newest && first - newest <= MAX_GAP_US
    }

    // The frame matched on clock i: three in a row on the same other clock make that one the likeliest
    private fun found(i: Int) {
        if (i == 0) { elsewhere = 0; return }
        if (++elsewhere < PROMOTE) return
        val o = offsets[i]; offsets[i] = offsets[0]; offsets[0] = o
        elsewhere = 0
    }

    // The crop logged within TOLERANCE_US of timeUs
    private fun at(timeUs: Long): FrameTag? {
        val best = listOfNotNull(shares.floorEntry(timeUs), shares.ceilingEntry(timeUs)).minByOrNull { kotlin.math.abs(it.key - timeUs) } ?: return null
        return best.value.takeIf { kotlin.math.abs(best.key - timeUs) <= TOLERANCE_US }
    }

    companion object {
        // Well under a frame at 240 fps (4.2 ms)
        const val TOLERANCE_US = 1_000L
        // A result this far past the newest one is still the next due: a frame at the slowest rate a camera runs (a few fps)
        private const val MAX_GAP_US = 500_000L
        private const val PROMOTE = 3

        /**
         * The offsets for [begin]: an encoder's times are on the monotonic clock unless the camera stamps on the realtime one
         * ([realtime]) and the encoder's output is set to keep the sensor's own clock ([sensorBase], Android 13 on), in which case
         * they are its own. The camera's results are on its own clock, ahead of the monotonic one by the time asleep ([asleepUs]).
         * The other clock comes second, for a camera that does otherwise.
         */
        fun offsetsUs(realtime: Boolean?, sensorBase: Boolean, asleepUs: Long): LongArray = when {
            realtime == false -> longArrayOf(0L)
            realtime == true && !sensorBase -> longArrayOf(asleepUs, 0L)
            else -> longArrayOf(0L, asleepUs)
        }

        // One camera streams H.264 at a time: its session writes here and its encoder reads
        val shared = CropLog()
    }
}
