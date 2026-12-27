package com.telescope

import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.security.SecureRandom
import java.util.concurrent.TimeUnit
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

// The UDP video's datagrams, shared with the desktop's udp_reader.py (see docs/development/protocol.md)
object UdpWire {
    const val MAX_PAYLOAD = 1100  // a fragment's bytes: with the headers and the tag a datagram stays under 1200
    const val HEADER = 9          // frame (u32), index (u16), count (u16), flags (u8)
    const val FLAG_KEY = 1
    const val FLAG_SPARE = 2      // spare data for a group of pieces rather than a piece (writeSpare)
    const val SPARE_HEADER = 4    // groups (u16), the pieces' lengths XORed (u16)
    const val FLAGS_AT = 8        // where the flags are in a fragment (after the frame, index and count)
    const val TO_DESKTOP: Byte = 1
    const val TO_PHONE: Byte = 2
    const val NACK: Byte = 1      // + frame (u32) + indexes (u16 each); none means the whole frame
    const val KEYFRAME: Byte = 2
    const val HELLO: Byte = 3     // the desktop's keepalive, which also keeps its firewall open for the replies
    const val REPORT: Byte = 4    // what got through, for Dynamic (UdpReport)
    const val KNOCK: Byte = 1     // after HELLO: nothing from this phone reaches the desktop any more
    const val BYE: Byte = 5       // the desktop is done: the session ends now rather than once it has been quiet for a while

    fun fragmentCount(size: Int): Int {
        val count = maxOf(1, size / MAX_PAYLOAD + if (size % MAX_PAYLOAD == 0) 0 else 1)
        require(count <= 0xFFFF) { "frame too big" }
        return count
    }

    fun fragmentSize(frame: UdpFrame, index: Int): Int {
        require(index in 0 until frame.count)
        return HEADER + minOf(MAX_PAYLOAD, frame.data.size - index * MAX_PAYLOAD)
    }

    // Write one fragment into the sender's buffer, with the same big-endian header as before
    fun writeFragment(frame: UdpFrame, index: Int, out: ByteArray): Int {
        val length = fragmentSize(frame, index)
        require(out.size >= length)
        out[0] = (frame.seq ushr 24).toByte()
        out[1] = (frame.seq ushr 16).toByte()
        out[2] = (frame.seq ushr 8).toByte()
        out[3] = frame.seq.toByte()
        out[4] = (index ushr 8).toByte()
        out[5] = index.toByte()
        out[6] = (frame.count ushr 8).toByte()
        out[7] = frame.count.toByte()
        out[FLAGS_AT] = (if (frame.key) FLAG_KEY else 0).toByte()
        val from = index * MAX_PAYLOAD
        frame.data.copyInto(out, HEADER, from, from + length - HEADER)
        return length
    }

    // Spare data for the pieces whose index leaves [group] when divided by [groups], XORed together: the desktop makes any one of them
    // from it and the others. As many groups as pieces is every piece a second time
    fun writeSpare(frame: UdpFrame, group: Int, groups: Int, out: ByteArray): Int {
        require(group in 0 until groups && groups <= frame.count)
        ByteBuffer.wrap(out).putInt(frame.seq).putShort(group.toShort()).putShort(frame.count.toShort())
            .put((FLAG_SPARE or if (frame.key) FLAG_KEY else 0).toByte()).putShort(groups.toShort())
        val start = HEADER + SPARE_HEADER
        val longest = fragmentSize(frame, group) - HEADER  // only a frame's last piece is shorter, and it's never the first of several
        out.fill(0, start, start + longest)
        var lengths = 0
        for (index in group until frame.count step groups) {
            val size = fragmentSize(frame, index) - HEADER
            val from = index * MAX_PAYLOAD
            lengths = lengths xor size
            for (i in 0 until size) out[start + i] = (out[start + i].toInt() xor frame.data[from + i].toInt()).toByte()
        }
        out[HEADER + 2] = (lengths ushr 8).toByte()
        out[HEADER + 3] = lengths.toByte()
        return start + longest
    }

    fun nonce(direction: Byte, counter: Long): ByteArray =
        ByteBuffer.allocate(12).put(direction).put(0).put(0).put(0).putLong(counter).array()
}

// Retain the frame once; repairs only need a reference to it and a fragment index
class UdpFrame(val seq: Int, val data: ByteArray, val key: Boolean, val madeMs: Long = System.nanoTime() / 1_000_000) {
    val count = UdpWire.fragmentCount(data.size)
}

// The desktop's report on what got through. Its counts only ever grow (wrapping at 32 bits), so a lost report costs nothing.
data class UdpReport(
    val received: Long,  // datagrams it took
    val highest: Long,   // the highest datagram counter it saw, low 32 bits: received short of this were lost
    val bytes: Long,     // bytes of video it took
    val clockMs: Long,   // its own clock, for the rate those bytes came in at
    val frame: Int,      // the newest frame it has whole
    val sinceMs: Int,    // how long ago that frame became whole
    val gaveUp: Int,     // frames it gave up on (16 bits)
) {
    companion object {
        const val SIZE = 25
        private const val U32 = 0xFFFFFFFFL

        // A report, or null for anything else; longer ones are fine (fields added later go at the end)
        fun parse(plain: ByteArray): UdpReport? {
            if (plain.size < SIZE || plain[0] != UdpWire.REPORT) return null
            val b = ByteBuffer.wrap(plain, 1, SIZE - 1)
            return UdpReport(b.int.toLong() and U32, b.int.toLong() and U32, b.int.toLong() and U32, b.int.toLong() and U32,
                b.int, b.short.toInt() and 0xFFFF, b.short.toInt() and 0xFFFF)
        }
    }
}

// What one desktop's reports say about the UDP link (lost datagrams, slower trips), taken each link sample; pure, so a JVM test
class UdpLink {
    data class Take(val queueMs: Long, val sentBytes: Long, val loss: Double, val routerMs: Long = 0, val lossLately: Double = loss, val overrun: Boolean = false)

    companion object {
        const val FLOOR_MS = 10_000L  // a frame's usual trip is the quickest one over this long
        const val GAVE_UP_LOSS = 0.1  // a frame given up on counts as at least this much loss
        const val LOSS_DATAGRAMS = 50  // loss counts once this many were sent: at low bitrates one lost in 8 isn't 12%
        const val GAP_MS = 500L        // no report for this long: nothing gets through, like a stall over TCP
        const val LATELY_MS = 2_000L   // lossLately is over this long
        const val SPARE_FROM = 0.01    // from this share lost lately, spare data goes along...
        const val SPARE_PER_LOSS = 3.0 // ...this many times the share lost, since losses come in runs...
        const val SPARE_LEAST = 0.2    // ...at least this much and at most every piece twice
        const val SPARE_MS = 5_000L    // and for this long after: a microwave oven or a busy channel comes back
        const val SPARE_HOLES = 3      // this many pieces of a frame missing before one that came, and this share of it, starts it at once
        const val SPARE_HOLES_SHARE = 0.3
        const val SPARE_START_MS = 500L  // ...for this long, by when the reports say whether datagrams get lost or only come out of order
        const val SPARE_QUEUE_MS = 30L // with a queue this long on the way the link is full, and more data would only lose more
        const val OVERRUN_MS = 100L    // a queue this long on the way and loss that severe: the router is full, and whatever is sent now is lost or late
        const val OVERRUN_GAP_MS = 1_000L  // starting over takes this long to show
        const val REPAIR_MS = 150L     // having pieces sent again takes a frame less than this: what takes longer queued
        const val PEAK_MS = 5_000L     // peakBps is the fastest the video came in over this long...
        const val PEAK_QUEUE_MS = 20L  // ...while every frame that came in meanwhile queued at least this long on the way
        const val PEAK_SPAN_MS = 250L  // over at least this long, so a report that came late doesn't read as a burst
        private const val U32 = 0xFFFFFFFFL
        private const val KEEP = 120  // frames whose send time is kept, for the reports about them
    }

    private val asked = HashSet<Int>()  // those of sentAt that the desktop asked for pieces of again
    private val sentAt = object : LinkedHashMap<Int, Long>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Int, Long>) = (size > KEEP).also { if (it) asked.remove(eldest.key) }
    }
    private var last: UdpReport? = null
    private val trips = ArrayDeque<LongArray>()  // (when, trip ms), rising: its first is the quickest lately
    // Since the last take
    private var expected = 0L
    private var got = 0L
    private var bytes = 0L
    private var clockMs = 0L
    private var gaveUp = 0
    private var fresh = false
    private var extraMs = Long.MAX_VALUE  // the shortest a trip took past the quickest one
    private var waitMs = Long.MAX_VALUE   // the shortest a frame waited on the phone
    private var staleMs = 0L              // the longest a frame waited before the phone dropped it, unsent
    private var lastTakeMs = -1L
    private var lastReportMs = 0L
    private var batchExpected = 0L  // datagrams towards the next loss share (LOSS_DATAGRAMS)
    private var batchGot = 0L
    private val batches = ArrayDeque<LongArray>()  // (when, sent, got) per loss share, for lossLately
    private var batchLoss = 0.0  // the last loss share, which samples carry until the next one (or LATELY_MS)
    private var batchLossMs = Long.MIN_VALUE / 2
    private var spare = 0.0
    private var overrunMs = Long.MIN_VALUE / 2  // when the router last was
    private var spareUntilMs = Long.MIN_VALUE / 2
    private var fullMs = Long.MIN_VALUE / 2  // when there last was a queue as long as Dynamic cuts for
    private var longTripMs = Long.MIN_VALUE / 2  // when a frame last queued SPARE_QUEUE_MS on the way

    /** The share of spare data to send with each frame, 0 on a link that loses next to nothing or is full. */
    @Synchronized
    fun spareShare(nowMs: Long): Double = if (nowMs < spareUntilMs) spare else 0.0
    private var peakBytes = 0L
    private var peakClockMs = 0L
    private var peakQueueMs = Long.MAX_VALUE  // the shortest a newly whole frame's trip took past the quickest, meanwhile
    private var tripFrame = -1
    private var clockFrom: Long? = null  // the desktop's clock less this phone's, as of the first report
    private val peaks = ArrayDeque<DoubleArray>()  // (when, bps), falling: its first is the fastest lately

    /** Whether this desktop's first report has come. */
    @Volatile var reporting = false
        private set

    /**
     * A frame's last datagram went out at nowMs. It queued since queuedMs and started going out at startedMs: only
     * that wait is a queue. The time from there to nowMs is the pacing and the sending itself, which isn't congestion.
     */
    @Synchronized
    fun sent(frame: Int, queuedMs: Long, nowMs: Long, startedMs: Long = nowMs) {
        sentAt[frame] = nowMs
        waitMs = minOf(waitMs, startedMs - queuedMs)
    }

    /** The phone dropped a frame unsent after it waited waitedMs: the link couldn't keep up, which counts as a queue that long. */
    @Synchronized
    fun stale(waitedMs: Long) { staleMs = maxOf(staleMs, waitedMs) }

    /**
     * The desktop asked for these pieces (rising) of a frame's [count] again: when it's whole late, that may be because of the loss
     * and not a queue on the way ([trip]). Many at once start the spare data without waiting for the next [take].
     */
    @Synchronized
    fun repaired(frame: Int, missing: List<Int>, count: Int, nowMs: Long) {
        if (frame in sentAt) asked.add(frame)
        // The end of a frame may just be on its way. A piece is lost when one behind it came
        val holes = missing.withIndex().count { (before, piece) -> piece - before < count - missing.size }
        if (holes < maxOf(SPARE_HOLES.toDouble(), count * SPARE_HOLES_SHARE)) return
        if (nowMs - longTripMs < SPARE_MS || nowMs - fullMs < SPARE_MS) return
        spare = 1.0
        spareUntilMs = maxOf(spareUntilMs, nowMs + SPARE_START_MS)
    }

    @Synchronized
    fun report(r: UdpReport, nowMs: Long) {
        val prev = last
        if (prev != null) {
            val more = (r.highest - prev.highest) and U32
            // An older report that arrived late, which only its clock tells when nothing came in between
            if (more > U32 / 2 || (r.clockMs - prev.clockMs) and U32 > U32 / 2) return
            // Nothing got through for a while: what was sent meanwhile went missing in the outage, which says nothing about how the link is now
            if (nowMs - lastReportMs < GAP_MS) {
                expected += more
                got += (r.received - prev.received) and U32
                gaveUp += (r.gaveUp - prev.gaveUp) and 0xFFFF
            }
            bytes += (r.bytes - prev.bytes) and U32
            clockMs += (r.clockMs - prev.clockMs) and U32
            peakBytes += (r.bytes - prev.bytes) and U32
            peakClockMs += (r.clockMs - prev.clockMs) and U32
        }
        last = r
        reporting = true
        fresh = true
        lastReportMs = nowMs
        trip(r, nowMs)
        if (peakClockMs >= PEAK_SPAN_MS) {
            // Only a stretch whose frames all queued on the way went as fast as the link goes; otherwise it has room
            if (peakQueueMs != Long.MAX_VALUE && peakQueueMs >= PEAK_QUEUE_MS) {
                val bps = peakBytes * 8_000.0 / peakClockMs
                while (peaks.isNotEmpty() && peaks.last()[1] <= bps) peaks.removeLast()
                peaks.addLast(doubleArrayOf(nowMs.toDouble(), bps))
            }
            peakBytes = 0; peakClockMs = 0; peakQueueMs = Long.MAX_VALUE
        }
    }

    private fun trip(r: UdpReport, nowMs: Long) {
        val at = sentAt[r.frame] ?: return
        // By the desktop's clock, or a late report would look like a late frame; the clocks have no common zero, so only the difference to the quickest trip counts
        if (clockFrom == null) clockFrom = r.clockMs - nowMs
        val trip = (((r.clockMs - clockFrom!! - at) and U32).toInt() - r.sinceMs).toLong()
        // Behind a full router every frame is late enough to be asked for, so those only don't count when the loss explains it
        val quickest = trips.firstOrNull()?.get(1)
        if (r.frame in asked && quickest != null && (nowMs < spareUntilMs || trip - quickest < REPAIR_MS)) return
        while (trips.isNotEmpty() && trips.last()[1] >= trip) trips.removeLast()
        trips.addLast(longArrayOf(nowMs, trip))
        while (nowMs - trips.first()[0] > FLOOR_MS) trips.removeFirst()
        extraMs = minOf(extraMs, trip - trips.first()[1])
        if (trip - trips.first()[1] >= SPARE_QUEUE_MS) longTripMs = nowMs
        if (r.frame != tripFrame) peakQueueMs = minOf(peakQueueMs, trip - trips.first()[1])  // a frame reported again says nothing new
        tripFrame = r.frame
    }

    /** The fastest video came in lately while it queued on the way: a burst that filled the link shows its speed. 0 = not known. */
    @Synchronized
    fun peakBps(nowMs: Long): Double {
        while (peaks.isNotEmpty() && nowMs - peaks.first()[0] > PEAK_MS) peaks.removeFirst()
        return peaks.firstOrNull()?.get(1) ?: 0.0
    }

    /** How the link did since the last take (waitingMs: the head of the phone's queue), or null with no new report. */
    @Synchronized
    fun take(nowMs: Long, waitingMs: Long): Take? {
        if (!fresh) {
            // No reports for a while: nothing got through, which DynamicBitrate treats as a stall like over TCP
            if (!reporting || lastTakeMs < 0 || nowMs - lastReportMs <= GAP_MS) return null
            lastTakeMs = nowMs
            return Take(nowMs - lastReportMs, 0, 0.0)
        }
        val span = nowMs - lastTakeMs
        val first = lastTakeMs < 0
        lastTakeMs = nowMs
        // The bytes came in over the desktop's clock; spread over this sample's span they're what got through
        val sent = if (clockMs > 0) bytes * span / clockMs else 0L
        batchExpected += expected
        batchGot += got
        if (batchExpected >= LOSS_DATAGRAMS) {
            batchLoss = (batchExpected - batchGot).coerceAtLeast(0).toDouble() / batchExpected
            batchLossMs = nowMs
            batches.addLast(longArrayOf(nowMs, batchExpected, batchGot))
            batchExpected = 0; batchGot = 0
        }
        // At low bitrates a share takes a few samples: those in between carry it rather than looking clear
        var loss = if (nowMs - batchLossMs <= LATELY_MS) batchLoss else 0.0
        while (batches.isNotEmpty() && nowMs - batches.first()[0] > LATELY_MS) batches.removeFirst()
        val lately = batches.sumOf { it[1] }.let { sentLately ->
            if (sentLately > 0) (sentLately - batches.sumOf { it[2] }).coerceAtLeast(0).toDouble() / sentLately else 0.0
        }
        val gave = gaveUp > 0
        val lost = loss
        if (gave) loss = maxOf(loss, GAVE_UP_LOSS)
        val wait = maxOf(if (waitMs == Long.MAX_VALUE) 0L else waitMs, waitingMs)
        val router = if (extraMs == Long.MAX_VALUE) 0L else extraMs
        val queue = maxOf(wait, router, staleMs)
        if (queue >= DynamicBitrate.CONGESTED_MS || lately >= DynamicBitrate.LOSS_FULL) fullMs = nowMs
        if (queue >= SPARE_QUEUE_MS || nowMs - fullMs < SPARE_MS) spareUntilMs = nowMs  // a full link loses datagrams too
        // With no frame whole on its own it's a full link, or a microwave oven that just came on: only the full one had a queue before it
        else if (lately >= SPARE_FROM && (extraMs != Long.MAX_VALUE || nowMs - longTripMs >= SPARE_MS)) {
            val share = (lately * SPARE_PER_LOSS).coerceIn(SPARE_LEAST, 1.0)
            spare = if (nowMs < spareUntilMs) maxOf(spare, share) else share
            spareUntilMs = nowMs + SPARE_MS
        }
        val overrun = !first && router >= OVERRUN_MS && lost >= DynamicBitrate.LOSS_SEVERE && nowMs - overrunMs >= OVERRUN_GAP_MS
        if (overrun) { overrunMs = nowMs; batchLoss = 0.0 }
        staleMs = 0
        expected = 0; got = 0; bytes = 0; clockMs = 0; gaveUp = 0; fresh = false
        extraMs = Long.MAX_VALUE; waitMs = Long.MAX_VALUE
        return if (first) null else Take(queue, sent, loss, router, if (gave) maxOf(lately, GAVE_UP_LOSS) else lately, overrun)  // the first one only starts the count
    }
}

// AES-GCM for one direction: each datagram is its counter (8 bytes) then the sealed plaintext
class UdpSeal(key: ByteArray, private val direction: Byte) {
    private val spec = SecretKeySpec(key, "AES")
    private val cipher = Cipher.getInstance("AES/GCM/NoPadding")
    private var counter = 0L
    private var highest = -1L
    private val seen = java.util.BitSet(WINDOW)

    @Synchronized
    fun seal(plain: ByteArray): ByteArray {
        val n = counter++
        cipher.init(Cipher.ENCRYPT_MODE, spec, GCMParameterSpec(128, UdpWire.nonce(direction, n)))
        val sealed = cipher.doFinal(plain)
        return ByteBuffer.allocate(8 + sealed.size).putLong(n).put(sealed).array()
    }

    /** [seal] into [out] (counter, then the sealed bytes) instead of a new array; the datagram's length, or -1 if [out] is too small. */
    @Synchronized
    fun sealInto(plain: ByteArray, out: ByteArray, length: Int = plain.size): Int {
        require(length in 0..plain.size)
        val size = 8 + length + TAG
        if (out.size < size) return -1
        val n = counter++
        cipher.init(Cipher.ENCRYPT_MODE, spec, GCMParameterSpec(128, UdpWire.nonce(direction, n)))
        ByteBuffer.wrap(out, 0, 8).putLong(n)
        cipher.doFinal(plain, 0, length, out, 8)
        return size
    }

    /** The highest counter opened so far, -1 before any. */
    val newest: Long @Synchronized get() = highest

    // The plaintext, or null for anything forged, damaged, replayed or far too old
    @Synchronized
    fun open(datagram: ByteArray, length: Int = datagram.size): ByteArray? {
        if (length < 8 + 16) return null
        val n = ByteBuffer.wrap(datagram, 0, 8).long
        if (n < 0 || n <= highest - WINDOW || (n <= highest && seen[(n % WINDOW).toInt()])) return null
        val plain = try {
            cipher.init(Cipher.DECRYPT_MODE, spec, GCMParameterSpec(128, UdpWire.nonce(direction, n)))
            cipher.doFinal(datagram, 8, length - 8)
        } catch (_: Exception) { return null }
        if (n > highest) {
            for (k in maxOf(highest + 1, n - WINDOW + 1)..n) seen.clear((k % WINDOW).toInt())
            highest = n
        }
        seen.set((n % WINDOW).toInt())
        return plain
    }

    companion object {
        const val WINDOW = 4096
        const val TAG = 16
        fun newKey(): ByteArray = ByteArray(32).also { SecureRandom().nextBytes(it) }
    }
}

// UdpVideoClient's pacing on a schedule, so an oversleep (Android's timer slack) is caught up rather than lost; pure, a JVM test
class UdpPacer(private val burst: Int = UdpVideoClient.PACE_BURST) {
    private var nextNs = Long.MIN_VALUE  // when the next datagram is due at the pace
    private var wakeNs = Long.MIN_VALUE  // when the sleep it last asked for should end
    private var lastNs = 0L              // the last call or wake, so sends straight after a wake can be told from ones after idle
    private var overNs = 0L              // how far the last sleep overran, still to catch up

    /** How long to wait before sending bytes at bps; 0 or less is no pacing, and nothing builds up meanwhile. */
    fun waitNs(bytes: Int, bps: Int, nowNs: Long): Long {
        if (bps <= 0) { nextNs = Long.MIN_VALUE; wakeNs = Long.MIN_VALUE; overNs = 0; return 0 }
        val burstNs = (burst * 8e9 / bps).toLong()
        // An oversleep is caught up by the sends right after it, never by ones after idle
        if (overNs > 0 && (nowNs - lastNs > MIN_SLEEP_NS || nextNs >= nowNs - burstNs)) overNs = 0
        lastNs = nowNs
        val floor = nowNs - maxOf(burstNs, overNs)  // idle banks at most a burst
        if (nextNs < floor) nextNs = floor
        val wait = nextNs - nowNs
        nextNs += (bytes * 8e9 / bps).toLong()
        if (wait < MIN_SLEEP_NS) return 0  // short waits add up until one is worth a sleep
        wakeNs = nowNs + wait
        overNs = 0
        return wait
    }

    /** The sleep waitNs asked for ended at nowNs: how late it woke (Android's timer slack) is caught up next. */
    fun woke(nowNs: Long) {
        if (wakeNs == Long.MIN_VALUE) return
        overNs = (nowNs - wakeNs).coerceIn(0, CATCH_UP_NS)
        wakeNs = Long.MIN_VALUE
        lastNs = nowNs
    }

    companion object {
        const val MIN_SLEEP_NS = 1_000_000L
        const val CATCH_UP_NS = 100_000_000L
    }
}

// What the sender does next: a live frame, or a datagram the desktop asked for again
sealed class UdpJob {
    class Live(val frame: ByteArray, val key: Boolean, val atMs: Long, val pacedAtMs: Long = 0) : UdpJob()
    class Repair(val frame: UdpFrame, val index: Int, val again: Boolean = false) : UdpJob()
    class Spare(val frame: UdpFrame, val group: Int, val groups: Int) : UdpJob()
}

/**
 * One desktop's backlog for the sender thread, pure so a JVM test can drive it with a clock.
 *
 * Live frames wait at most [maxAgeMs], not counting [paced] (the sender's own pacing sleeps, which a big keyframe
 * causes for the frames behind it): a frame older than that is never sent. A decoder can't skip single frames, so the
 * backlog jumps to a keyframe that is still young, or else is dropped whole and [onNeedKey] asks for a new one.
 * Datagrams the desktop asked for again wait beside them, at most [UdpVideoClient.REPAIR_TTL_MS] (it gives up on a frame
 * after about that), and go out at most [repairBps] so a whole-frame request can't crowd out live video.
 */
class UdpSendQueue(
    private val capacity: Int = UdpVideoClient.QUEUE,
    private val clock: () -> Long,
    private val onNeedKey: () -> Unit = {},
    private val onStale: (waitedMs: Long) -> Unit = {},  // frames dropped unsent, and how long the oldest had waited
    private val paced: () -> Long = { 0L },  // milliseconds the sender has slept on its pacing so far
) {
    private class Wanted(val id: Long, val frame: UdpFrame, val index: Int, val expiresMs: Long)

    private val lock = ReentrantLock()
    private val ready = lock.newCondition()
    private val live = java.util.ArrayDeque<UdpJob.Live>()
    private val repairs = java.util.ArrayDeque<Wanted>()
    private val wanted = HashSet<Long>()
    private val later = java.util.ArrayDeque<Pair<Long, UdpJob>>()  // spare data and second copies with when each is due, oldest first
    private var waitingForKey = true
    private var cleared = false  // dropStale started over rather than jumping to a keyframe
    private var pausedUntilMs = Long.MIN_VALUE  // nothing goes out before this, then a keyframe ([startOver])
    private var credit = 0.0
    private var creditMs = Long.MIN_VALUE

    @Volatile var maxAgeMs: Long = UdpVideoClient.MAX_AGE_MS
    @Volatile var repairBps: Int = UdpVideoClient.repairBpsFor(0)

    /** From the encoder's thread; true when it should be asked for a keyframe (the backlog was dropped). */
    fun offer(frame: ByteArray, key: Boolean): Boolean {
        var dropped = -1L
        val ask = lock.withLock {
            if (waitingForKey && !key || pausedUntilMs != Long.MIN_VALUE) return@withLock false
            if (live.size >= capacity || live.size >= UdpVideoClient.STUCK_FRAMES && clock() - live.peek()!!.atMs >= UdpVideoClient.STUCK_MS) {
                dropped = ageOf(live.peek()!!, clock())
                live.clear()
                waitingForKey = true
                if (!key) return@withLock true
            }
            live.add(UdpJob.Live(frame, key, clock(), paced()))
            waitingForKey = false
            ready.signalAll()
            false
        }
        if (dropped >= 0) onStale(dropped)
        return ask
    }

    // Queue a fragment once while it waits; keyframe repairs are exempt from the rate
    fun offerRepair(frame: UdpFrame, index: Int): Boolean = lock.withLock {
        if (index !in 0 until frame.count) return false
        val id = (frame.seq.toLong() shl 16) or index.toLong()
        if (repairs.size >= UdpVideoClient.REPAIR_QUEUE || !wanted.add(id)) return false
        repairs.add(Wanted(id, frame, index, clock() + UdpVideoClient.REPAIR_TTL_MS))
        ready.signalAll()
        true
    }

    /** What the desktop lacks of [frame] by now: pieces it asked for before and doesn't any more have got there, so they don't hold up these. */
    fun offerRepairs(frame: UdpFrame, missing: List<Int>) = lock.withLock {
        val still = missing.toHashSet()
        repairs.removeAll { r -> (r.frame.seq == frame.seq && r.index !in still).also { if (it) wanted.remove(r.id) } }
        later.removeAll { (_, job) -> job is UdpJob.Repair && job.frame.seq == frame.seq && job.index !in still }
        missing.forEach { offerRepair(frame, it) }
    }

    /** A piece of a live frame went out: the spare data it completes follows a little later, once what hit the piece has passed. */
    fun offerSpare(frame: UdpFrame, index: Int, share: Double) {
        if (share <= 0) return
        val groups = kotlin.math.ceil(frame.count * share).toInt().coerceIn(1, frame.count)
        if (index >= frame.count - groups) follow(UdpJob.Spare(frame, index % groups, groups))
    }

    /** [job] goes out once more in [UdpVideoClient.SPARE_AFTER_MS]. */
    fun follow(job: UdpJob) = lock.withLock {
        if (later.size < UdpVideoClient.REPAIR_QUEUE) later.add(clock() + UdpVideoClient.SPARE_AFTER_MS to job)
    }

    /** The link is full: what waits here would only be late, so it goes, nothing is sent for [pauseMs] while the link empties, and a keyframe comes next. */
    fun startOver(pauseMs: Long) = lock.withLock {
        live.clear(); repairs.clear(); wanted.clear(); later.clear()
        waitingForKey = true
        pausedUntilMs = clock() + pauseMs
        ready.signalAll()
    }

    val paused: Boolean get() = lock.withLock { pausedUntilMs != Long.MIN_VALUE }

    /** What [follow] put off and is due by now, for in between a big frame's pieces. */
    fun due(): UdpJob? = lock.withLock { if (later.isNotEmpty() && later.peek()!!.first <= clock()) later.remove().second else null }

    /** The next thing to send, waiting up to [timeoutMs] for one; null when nothing is due. */
    fun poll(timeoutMs: Long): UdpJob? {
        var ask = false
        var dropped = -1L
        var waitNs = TimeUnit.MILLISECONDS.toNanos(timeoutMs)
        var job: UdpJob? = null
        lock.withLock {
            while (job == null) {
                val now = clock()
                if (pausedUntilMs != Long.MIN_VALUE && now >= pausedUntilMs) { pausedUntilMs = Long.MIN_VALUE; ask = true }
                val waited = dropStale(now)
                if (waited >= 0) { dropped = maxOf(dropped, waited); if (cleared) ask = true }
                dropExpired(now)
                refill(now)
                if (later.isNotEmpty() && later.peek()!!.first <= now) {
                    job = later.remove().second
                } else if (repairs.isNotEmpty() && (credit > 0 || repairs.peek()!!.frame.key)) {
                    val r = repairs.remove()
                    wanted.remove(r.id)
                    if (!r.frame.key) credit -= UdpWire.fragmentSize(r.frame, r.index)
                    job = UdpJob.Repair(r.frame, r.index)
                } else {
                    job = live.poll()
                }
                if (job != null || waitNs <= 0 || ask) break
                var step = waitNs
                if (repairs.isNotEmpty()) {  // out of credit: it comes back in a moment
                    val ms = (-credit * 8_000 / repairBps.coerceAtLeast(1)).toLong() + 1
                    step = minOf(step, TimeUnit.MILLISECONDS.toNanos(ms))
                }
                if (later.isNotEmpty()) step = minOf(step, TimeUnit.MILLISECONDS.toNanos(maxOf(1L, later.peek()!!.first - now)))
                if (pausedUntilMs != Long.MIN_VALUE) step = minOf(step, TimeUnit.MILLISECONDS.toNanos(maxOf(1L, pausedUntilMs - now)))
                waitNs -= step - ready.awaitNanos(step)
            }
        }
        if (dropped >= 0) onStale(dropped)
        if (ask) onNeedKey()
        return job
    }

    /** How long the oldest waiting frame has waited, 0 with none. */
    fun oldestAgeMs(): Long = lock.withLock { live.peek()?.let { ageOf(it, clock()) } ?: 0L }

    // How long a frame has waited, less the time the sender slept on purpose meanwhile
    private fun ageOf(job: UdpJob.Live, now: Long): Long = maxOf(0L, now - job.atMs - (paced() - job.pacedAtMs))

    fun size(): Int = lock.withLock { live.size }

    // The oldest frame is past its age: go on from a young keyframe or start over (cleared); returns its wait, -1 if none dropped
    private fun dropStale(now: Long): Long {
        cleared = false
        val head = live.peek() ?: return -1
        val waited = ageOf(head, now)
        if (waited <= maxAgeMs) return -1
        val young = live.indexOfFirst { it.key && ageOf(it, now) <= maxAgeMs }
        if (young >= 0) {
            repeat(young) { live.remove() }
            return waited
        }
        live.clear()
        waitingForKey = true
        cleared = true
        return waited
    }

    private fun dropExpired(now: Long) {
        while (repairs.isNotEmpty() && repairs.peek()!!.expiresMs <= now) wanted.remove(repairs.remove().id)
    }

    private fun refill(now: Long) {
        credit = if (creditMs == Long.MIN_VALUE) UdpVideoClient.REPAIR_BURST.toDouble()
        else minOf(UdpVideoClient.REPAIR_BURST.toDouble(), credit + (now - creditMs) * repairBps / 8_000.0)
        creditMs = now
    }
}

// Sends a frame's datagrams on UdpPacer's schedule, and tells UdpLink how long the frame waited before it began. Pure
// apart from what it's given (a clock, a sleep, where datagrams go), so a JVM test can run it in virtual time.
class UdpTransmitter(
    private val link: UdpLink,
    private val clockNs: () -> Long,
    private val sleepNs: (Long) -> Unit,
    private val emit: (ByteArray, Int) -> Unit,
    private val pacer: UdpPacer = UdpPacer(),
) {
    // Only the sender thread uses this buffer, and emit finishes reading it before returning
    private val plainBuf = ByteArray(UdpWire.HEADER + UdpWire.SPARE_HEADER + UdpWire.MAX_PAYLOAD)

    /** Bits per second Dynamic spreads datagrams out at (UdpVideoClient.paceFor), 0 for as fast as they go. */
    @Volatile var paceBps = 0

    /** The share of spare data that goes along: room for it, and frames in short bursts, so that what hits one misses its spare data. */
    var spareShare = 0.0
    private val hastyBps: Int get() = (paceBps * (1 + UdpVideoClient.SPARE_HASTE * spareShare)).coerceAtMost(Int.MAX_VALUE.toDouble()).toInt()

    @Volatile private var pacedNs = 0L  // the pacer's own sleeps, which are intended and not a queue

    /** Milliseconds slept on pacing so far, over all frames. */
    val pacedMs: Long get() = pacedNs / 1_000_000

    // Everything but the sleeps since the frame queued (pacedAtMs, from UdpJob.Live) counts as its wait: also a send that blocks
    fun frame(frame: UdpFrame, queuedMs: Long, pacedAtMs: Long, sent: (index: Int) -> Unit = {}) {
        val bps = UdpVideoClient.framePace(hastyBps, frame.data.size)
        for (index in 0 until frame.count) {
            send(frame, index, bps)
            sent(index)
        }
        val nowMs = clockNs() / 1_000_000
        link.sent(frame.seq, queuedMs, nowMs, startedMs = nowMs - (pacedMs - pacedAtMs))
    }

    // Beside the live frames, on the same schedule
    fun repair(frame: UdpFrame, index: Int) = send(frame, index, hastyBps)

    fun spare(job: UdpJob.Spare) {
        val length = UdpWire.writeSpare(job.frame, job.group, job.groups, plainBuf)
        pace(length, hastyBps)
        emit(plainBuf, length)
    }

    private fun send(frame: UdpFrame, index: Int, bps: Int) {
        pace(UdpWire.fragmentSize(frame, index), bps)
        val length = UdpWire.writeFragment(frame, index, plainBuf)
        emit(plainBuf, length)
    }

    // A keyframe going out in one burst can overflow a router's buffer on a thin link, which then loses it
    private fun pace(bytes: Int, bps: Int) {
        val waitNs = pacer.waitNs(bytes, bps, clockNs())
        if (waitNs <= 0) return
        val before = clockNs()
        sleepNs(waitNs)
        val after = clockNs()
        pacedNs += after - before
        pacer.woke(after)
    }
}

// One desktop watching over UDP. Its HTTPS request stays open as the session: when that ends, so does this.
class UdpVideoClient(
    val socket: Socket,
    peer: InetSocketAddress,
    private val stillAuthorized: () -> Boolean = { true },
    private val feedbackTimeoutMs: Long = FEEDBACK_TIMEOUT_MS,
    val token: String? = null,
    private val network: UdpNetwork = UdpNetwork { emptyList() },
    private val newSocket: () -> DatagramSocket = ::DatagramSocket,
    private val requestKeyFrame: () -> Unit,
) {
    private val key = UdpSeal.newKey()
    private val out = UdpSeal(key, UdpWire.TO_DESKTOP)
    private val back = UdpSeal(key, UdpWire.TO_PHONE)
    @Volatile private var peer = peer
    private var from: java.net.InetAddress? = socket.localAddress  // the address this phone reaches the desktop from
    @Volatile private var udp = newSocket().apply { sendBufferSize = SEND_BUFFER; network.bind(this, peer.address, from) }
    @Volatile private var closed = false
    private val queue = UdpSendQueue(clock = ::nowMs, onNeedKey = { keyFrame(gapMs = 0) }, onStale = { link.stale(it) }, paced = { transmitter.pacedMs })
    private val link = UdpLink()
    private val sendBuf = ByteArray(8 + UdpWire.HEADER + UdpWire.SPARE_HEADER + UdpWire.MAX_PAYLOAD + UdpSeal.TAG)
    private val outPacket = DatagramPacket(sendBuf, sendBuf.size)
    private var sendBuffer = 0  // what Dynamic last limited the socket's send buffer to; 0 = not limited
    private var limits = true   // false once a send hung on that limit (freeSender)
    @Volatile private var sendingSinceMs = 0L  // when the datagram that is being sent now was handed over, 0 = none is
    private var heardSinceMs = 0L  // the desktop has been heard without a break since then
    private val transmitter = UdpTransmitter(link, System::nanoTime,
        { Thread.sleep(it / 1_000_000, (it % 1_000_000).toInt()) }, ::send)
    /** Bits per second Dynamic spreads datagrams out at (paceFor), 0 for as fast as they go. */
    var paceBps: Int
        get() = transmitter.paceBps
        set(value) { transmitter.paceBps = value; queue.repairBps = repairBpsFor(value) }
    // Oldest first, at most KEEP_FRAMES; sendLoop also drops old ones (dropOldFrames)
    private val sent = object : LinkedHashMap<Int, UdpFrame>() {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<Int, UdpFrame>) = size > KEEP_FRAMES
    }
    private var frameSeq = 0
    @Volatile private var lastKeyAskMs = Long.MIN_VALUE / 2  // monotonic ms have no fixed zero, so "never" is far in the past
    @Volatile private var lastFeedbackMs = 0L
    private var backAtMs = Long.MIN_VALUE / 2  // when the desktop was last heard again after QUIET_MS of nothing
    private var lookedMs = 0L
    private val openedAtMs = nowMs()

    fun hasActiveViewer(): Boolean = !closed && lastFeedbackMs != 0L && nowMs() - lastFeedbackMs < feedbackTimeoutMs

    private fun nowMs(): Long = System.nanoTime() / 1_000_000

    // The first line of the reply: what the desktop needs to listen and decrypt
    fun hello(): String =
        """{"key":"${java.util.Base64.getEncoder().encodeToString(key)}","port":${udp.localPort}}"""

    // From the encoder's thread: never blocks it; a backed-up queue drops frames and waits for a keyframe.
    // A keyframe carries the setup of the encoder that made it, so a desktop can start from any of them
    fun offer(frame: ByteArray, key: Boolean, setup: ByteArray? = null) {
        if (closed) return
        if (queue.offer(if (key && setup != null) setup + frame else frame, key)) requestKeyFrame()
    }

    // Blocks until the desktop goes: a sender thread, a feedback thread, and the HTTPS request kept alive here
    fun run() {
        from = addressNow()
        val sender = Thread({ sendLoop() }, "udp-video-send").apply { start() }
        val feedback = Thread({ feedbackLoop() }, "udp-video-feedback").apply { start() }
        try {
            val stream: OutputStream = socket.getOutputStream()
            var connected = true
            while (!closed && stillAuthorized() && nowMs() - maxOf(openedAtMs, lastFeedbackMs) < feedbackTimeoutMs) {
                // The connection doesn't survive a new address, but the datagrams do: only their silence (or a BYE) ends the session
                if (connected) try {
                    stream.write('\n'.code)
                    stream.flush()
                } catch (_: java.io.IOException) { connected = false }
                Thread.sleep(minOf(KEEPALIVE_MS, feedbackTimeoutMs))
            }
        } catch (_: Exception) {
        } finally {
            close()
            sender.interrupt(); feedback.interrupt()
        }
    }

    // What goes along with the live frames. A piece asked for again was hit twice already, so it goes twice while spare data does
    private fun beside(job: UdpJob) {
        when (job) {
            is UdpJob.Repair -> {
                transmitter.repair(job.frame, job.index)
                if (!job.again && transmitter.spareShare > 0) queue.follow(UdpJob.Repair(job.frame, job.index, again = true))
            }
            is UdpJob.Spare -> transmitter.spare(job)
            is UdpJob.Live -> {}
        }
    }

    private fun sendLoop() {
        try {
            while (!closed) {
                when (val job = queue.poll(500) ?: continue) {
                    is UdpJob.Live -> {
                        val frame = UdpFrame(frameSeq++, job.frame, job.key)
                        synchronized(sent) {
                            sent[frame.seq] = frame
                            dropOldFrames(sent, frame.madeMs)
                        }
                        val share = link.spareShare(nowMs())
                        transmitter.spareShare = share
                        transmitter.frame(frame, job.atMs, job.pacedAtMs) { index ->
                            queue.offerSpare(frame, index, share)
                            while (true) beside(queue.due() ?: break)
                        }
                    }
                    else -> beside(job)
                }
            }
        } catch (_: InterruptedException) {
        } catch (_: Exception) { close() }
    }

    private fun feedbackLoop() {
        val buf = ByteArray(2048)
        val packet = DatagramPacket(buf, buf.size)
        while (!closed) {
            try {
                val quiet = nowMs() - lastFeedbackMs
                if (lastFeedbackMs != 0L && quiet >= QUIET_MS) followAddress()
                udp.soTimeout = (if (quiet >= QUIET_MS) LOOK_MS else QUIET_MS).toInt()
                packet.length = buf.size
                try { udp.receive(packet) } catch (_: java.net.SocketTimeoutException) { continue }
                val sender = packet.socketAddress as? InetSocketAddress ?: continue
                val before = back.newest
                val plain = back.open(buf, packet.length) ?: continue
                // Where the newest one came from: the desktop's port as its router sees it, or its new address. An older one says nothing
                if (back.newest > before) peer = sender
                val now = nowMs()
                if (now - lastFeedbackMs >= QUIET_MS) {
                    heardSinceMs = now
                    if (lastFeedbackMs != 0L) backAtMs = now
                }
                lastFeedbackMs = now
                freeSender(now)
                // The link is back after nothing got through either way: the desktop needs a whole picture, and it needn't ask first
                if (plain.size > 1 && plain[0] == UdpWire.HELLO && plain[1] == UdpWire.KNOCK && now - backAtMs < KEY_ASK_GAP_MS) {
                    backAtMs = Long.MIN_VALUE / 2
                    keyFrame(gapMs = 0)
                }
                try { handle(plain) } catch (e: Exception) { runCatching { android.util.Log.w("UdpVideo", "Couldn't use a message from the desktop", e) } }
            } catch (_: Exception) {
                if (!closed) try { Thread.sleep(QUIET_MS / 10) } catch (_: InterruptedException) { return }
            }
        }
    }

    // Datagrams the Wi-Fi driver lost track of fill Dynamic's small buffer for good. A link that is gone holds up a send too, but then the desktop isn't heard
    @Synchronized
    private fun freeSender(now: Long) {
        val since = sendingSinceMs
        if (since == 0L || sendBuffer == 0 || now - maxOf(since, heardSinceMs) < SEND_HANG_MS) return
        runCatching { android.util.Log.w("UdpVideo", "Sending hung for ${now - since} ms: no more limit on the send buffer") }
        limitBuffer(0)
        limits = false
    }

    // On another network this phone has another address and the socket still belongs to the old one: a new socket goes out from the new one.
    // Only then, since a desktop's firewall lets a known port answer and not a new one
    private fun followAddress() {
        val now = nowMs()
        if (now - lookedMs < LOOK_MS) return
        lookedMs = now
        val current = addressNow() ?: return
        if (current.isAnyLocalAddress) return
        // The same address on a Wi-Fi that went and came back is another network to Android
        if (current == from) { network.bind(udp, peer.address, from); return }
        val old = udp
        if (from != null) udp = newSocket().apply {
            sendBufferSize = if (sendBuffer > 0) sendBuffer else SEND_BUFFER
            network.bind(this, peer.address, current)
        }
        if (udp !== old) old.close()
        from = current
    }

    private fun addressNow(): java.net.InetAddress? =
        try { DatagramSocket().use { network.bind(it, peer.address, from); it.connect(peer); it.localAddress } } catch (_: Exception) { null }

    private fun keyFrame(gapMs: Long) {
        val now = IntervalClock.nowMs()
        if (queue.paused) return
        if (now - lastKeyAskMs >= gapMs) { lastKeyAskMs = now; requestKeyFrame() }
    }

    private fun handle(plain: ByteArray) {
        if (plain.isEmpty()) return
        when (plain[0]) {
            UdpWire.NACK -> {
                if (plain.size < 5) return
                val b = ByteBuffer.wrap(plain, 1, plain.size - 1)
                val seq = b.int
                val missing = List(b.remaining() / 2) { b.short.toInt() and 0xFFFF }
                val frame = synchronized(sent) { sent[seq] } ?: return
                link.repaired(seq, missing, frame.count, nowMs())
                // Sent by the sender thread, paced and for a little while only: this thread has reports to read
                queue.offerRepairs(frame, missing.ifEmpty { (0 until frame.count).toList() })
            }
            UdpWire.REPORT -> UdpReport.parse(plain)?.let { link.report(it, nowMs()) }
            UdpWire.KEYFRAME -> keyFrame(KEY_ASK_GAP_MS)
            UdpWire.BYE -> close()
        }
    }

    private fun send(plain: ByteArray, plainLength: Int) {
        if (closed) return
        // Only the sender thread gets here, so one buffer and packet do for every datagram
        val length = out.sealInto(plain, sendBuf, plainLength)
        try {
            outPacket.setData(sendBuf, 0, length)
            outPacket.socketAddress = peer
            sendingSinceMs = nowMs()
            udp.send(outPacket)
        } catch (_: Exception) {
        } finally { sendingSinceMs = 0L }
    }

    /** Whether this desktop has reported how its link does yet. */
    val reporting: Boolean get() = link.reporting

    /** How the link to this desktop did since the last call, for Dynamic; null before its first report. */
    fun takeLink(): UdpLink.Take? = link.take(nowMs(), queue.oldestAgeMs())?.also { if (it.overrun) startOver(it.routerMs) }

    // None of the frames sent so far is worth a repair any more, nor a keyframe before the link is empty
    private fun startOver(pauseMs: Long) {
        synchronized(sent) { sent.clear() }
        queue.startOver(minOf(pauseMs, MAX_AGE_MS))
    }

    /** The fastest video reached this desktop lately while it queued on the way (UdpLink.peakBps), 0 when not known. */
    fun peakBps(): Double = link.peakBps(nowMs())

    /** Dynamic keeps the send buffer short (bytes, 0 = the default) like H264Client's, so a full link shows as a queue. */
    @Synchronized
    fun limitBuffer(bytes: Int) {
        if (!limits || bytes == sendBuffer || (bytes > 0 && sendBuffer > 0 && bytes in sendBuffer * 4 / 5..sendBuffer * 5 / 4)) return
        sendBuffer = bytes
        try { udp.sendBufferSize = if (bytes > 0) bytes else SEND_BUFFER } catch (_: Exception) {}
    }

    fun close() {
        closed = true
        try { udp.close() } catch (_: Exception) {}
        try { socket.close() } catch (_: Exception) {}
    }

    companion object {
        const val SEND_BUFFER = 1 shl 20
        const val PACE = 2.5             // Dynamic sends this many times as fast as the video comes once the link has filled up...
        const val PACE_ROOMY = 6.0       // ...and this many before, so a frame isn't late for a wall that isn't there...
        const val PACE_MIN_BPS = 2_000_000  // ...but never slower than this
        const val PACE_BURST = 16 * 1024 // and lets this much go at once
        // Once Dynamic found the wall, only a little faster than the link went (UdpLink.peakBps): 2.5 times a big
        // keyframe overflows a router that buffers 100 ms, and the loss then cuts the bitrate to about half the link
        const val PACE_OVER_LINK = 1.1
        const val PACE_FLOOR = 1.2       // yet always this much faster than the video
        // A frame is never spread out over longer than one at 30 fps: a keyframe held back longer shows as a hitch every second
        const val FRAME_SPREAD_MS = 33L
        /** The pace for one live frame of [bytes]: at least fast enough that it goes out within FRAME_SPREAD_MS, 0 for no pacing. */
        fun framePace(paceBps: Int, bytes: Int): Int =
            if (paceBps <= 0) 0 else maxOf(paceBps.toLong(), bytes * 8L * 1000 / FRAME_SPREAD_MS).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
        // Dynamic's bitrate too: a still scene that starts moving spends its whole budget at once
        fun paceFor(encodedBps: Double, dynamicBps: Int = 0, peakBps: Double = 0.0, roomy: Boolean = false): Int {
            val video = maxOf(encodedBps, dynamicBps.toDouble())
            val pace = maxOf(PACE_MIN_BPS.toDouble(), video * if (roomy) PACE_ROOMY else PACE)
            if (peakBps <= 0) return pace.toInt()
            return minOf(pace, maxOf(video * PACE_FLOOR, peakBps * PACE_OVER_LINK)).toInt()
        }
        const val QUEUE = 40             // frames waiting to go out, whatever their age: MAX_AGE_MS of them at 120 fps
        const val STUCK_FRAMES = 8       // this many waiting, the oldest for this long, and the link (or the phone) is stuck
        const val STUCK_MS = 230L
        const val MAX_AGE_MS = 300L      // a frame that waited this long isn't sent: the picture would show old video
        // The desktop gives up 250 ms after it noticed a loss (GIVE_UP_S in udp.rs), and the NACK has spent a delay and a trip by now
        const val REPAIR_TTL_MS = 200L
        const val REPAIR_QUEUE = 512     // datagrams waiting to be sent again
        const val REPAIR_BURST = 32 * 1024
        const val SPARE_HASTE = 3.0      // with every piece sent twice, this many times faster on top
        const val SPARE_AFTER_MS = 9L    // a microwave oven radiates for 10 of every 20 ms, or 8.3 of 16.7 at 60 Hz: in between, one of the two gets past either
        // What may go out again each second: a share of the pace, so a whole-frame request can't crowd out live video
        fun repairBpsFor(paceBps: Int): Int = if (paceBps <= 0) 8_000_000 else maxOf(2_000_000, paceBps * 3 / 10)
        const val KEEP_FRAMES = 90       // at most this many frames kept for a NACK to ask for again
        const val KEEP_MS = 1000L        // and none older than this: the desktop gives up on a loss after 250 ms
        // A frame ages from when its successor was made, the first moment the desktop can see it missing. After a capture stall
        // the frame before the gap is therefore still there for the NACK, and the newest frame is never dropped.
        fun dropOldFrames(sent: MutableMap<Int, UdpFrame>, newestMadeMs: Long) {
            val frames = sent.values.toList()
            for (i in 0 until frames.size - 1) {
                if (newestMadeMs - frames[i + 1].madeMs > KEEP_MS) sent.remove(frames[i].seq) else break
            }
        }
        const val KEEPALIVE_MS = 1000L
        const val FEEDBACK_TIMEOUT_MS = 5_000L
        const val LOOK_MS = 40L          // while it is, this often whether this phone has another address by now
        const val QUIET_MS = 200L        // no word from the desktop for this long, where a report comes every 90 ms: the link is gone
        const val SEND_HANG_MS = 1_000L  // one datagram taking this long isn't a slow link: Wi-Fi's own pauses are under half a second
        const val KEY_ASK_GAP_MS = 300L  // one keyframe per this, however many a lossy link asks for
    }
}
