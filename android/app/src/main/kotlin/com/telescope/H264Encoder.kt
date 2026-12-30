package com.telescope

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.SystemClock
import android.os.HandlerThread
import android.view.Surface

// Hardware H.264 (or H.265) from a camera Surface. Packets come out in Annex-B form, on the encoder's own thread.
class H264Encoder(
    lens: String,
    width: Int,
    height: Int,
    val fps: Int,
    bitrate: Int,
    // Non-config packets end with the delimiter
    private val onPacket: (bytes: ByteArray, key: Boolean, config: Boolean) -> Unit,
    private val onError: (Throwable) -> Unit,
    // The encoder put frames out of order despite being asked not to: High is off for this run, rebuild the encoder
    private val onReorder: () -> Unit = {},
    private val onFrameAllowed: (timestampNs: Long, key: Boolean) -> Boolean = { _, _ -> true },
    // The crop the camera used for the frame with this encoder timestamp (us), looked up on the camera's own clock
    private val tagFor: (timestampUs: Long, waitMs: Long) -> FrameTag? = { _, _ -> null },
    // Overdrive's camera rate, of which the encoder only takes fps frames; null otherwise
    private val cameraFps: Int? = null,
    // The list of steps drawn into the frame with this encoder timestamp (us), 0 for none
    private val drewFor: (timestampUs: Long) -> Int = { 0 },
    // A picture is out, this long after the camera took it (null: its clock isn't known)
    private val onEncoded: (delayMs: Double?) -> Unit = {},
    val format: LightFormat = LightFormat.H264,
    // A surface that outlives the encoder, so another one can take over from it without the camera noticing; null makes its own
    private val lastingSurface: Surface? = null,
) {
    // Optional settings. Some encoders refuse one of them outright (an Exynos S10+ threw IllegalArgumentException
    // at 1080p), so a refused setup is retried with a fresh encoder and fewer of them.
    // INTRA_REFRESH spreads the picture's refresh over a second of frames; only where the encoder lists it, and dropped first when a setup fails.
    // ENCODER_LATENCY asks the encoder to hold no frames back (KEY_LATENCY, Android 11+, which many encoders ignore);
    // dropped before the others, so an encoder that refuses it still gets the rest.
    enum class Extra { LOW_LATENCY, REALTIME, INTRA_REFRESH, ENCODER_LATENCY }

    // High compresses better than Baseline at the same bitrate; with no B-frames it adds no delay either
    enum class Profile(val wire: String) { HIGH("high"), BASELINE("baseline"), ANY("auto"), MAIN("main") }

    // level: say one with the profile. Android's older encoders refuse a profile without it
    data class Attempt(val extras: Set<Extra>, val profile: Profile, val level: Boolean = false)

    companion object {
        private const val MIME = MediaFormat.MIMETYPE_VIDEO_AVC
        // How long a frame's packet waits at most for the camera's result with its crop, which now and then comes a few ms after the frame
        private const val CROP_WAIT_MS = 8L
        // At Overdrive's rate 8 ms is a whole frame, and waiting that long for each would hold the stream back
        private const val CROP_WAIT_FAST_MS = 2L

        val ATTEMPTS: List<Attempt> = listOf(
            Attempt(Extra.values().toSet(), Profile.HIGH),
            Attempt(Extra.values().toSet(), Profile.BASELINE),
            Attempt(Extra.values().toSet() - Extra.ENCODER_LATENCY, Profile.HIGH),
            Attempt(Extra.values().toSet() - Extra.ENCODER_LATENCY, Profile.BASELINE),
            Attempt(Extra.values().toSet() - Extra.ENCODER_LATENCY - Extra.INTRA_REFRESH, Profile.HIGH),
            Attempt(Extra.values().toSet() - Extra.ENCODER_LATENCY - Extra.INTRA_REFRESH, Profile.BASELINE),
            Attempt(emptySet(), Profile.HIGH),
            // Encoders that refuse a profile without a level refuse some of the extras too, so it's only worth a try without them
            Attempt(emptySet(), Profile.HIGH, level = true),
            Attempt(emptySet(), Profile.BASELINE),
            Attempt(emptySet(), Profile.ANY),
        )

        // H.265 has one profile that every viewer takes: the same settings, each once, and last with a level
        val H265_ATTEMPTS: List<Attempt> = ATTEMPTS.filter { it.profile == Profile.HIGH }.map { it.copy(profile = Profile.MAIN) }

        // A level of a standard: the largest picture and the most a second (H.264 counts both in blocks of 16 x 16), and the bitrate
        private class Level(val code: Int, val picture: Int, val perSecond: Long, val bitrate: Int)
        private val H265_LEVELS = listOf(
            Level(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel3, 552_960, 16_588_800, 6_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel31, 983_040, 33_177_600, 10_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel4, 2_228_224, 66_846_720, 12_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel41, 2_228_224, 133_693_440, 20_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel5, 8_912_896, 267_386_880, 25_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel51, 8_912_896, 534_773_760, 40_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.HEVCMainTierLevel52, 8_912_896, 1_069_547_520, 60_000_000),
        )
        // The bitrates are High's, a quarter above Baseline's
        private val H264_LEVELS = listOf(
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel3, 1_620, 40_500, 12_500_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel31, 3_600, 108_000, 17_500_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel32, 5_120, 216_000, 25_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel4, 8_192, 245_760, 25_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel41, 8_192, 245_760, 62_500_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel42, 8_704, 522_240, 62_500_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel5, 22_080, 589_824, 168_750_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel51, 36_864, 983_040, 300_000_000),
            Level(MediaCodecInfo.CodecProfileLevel.AVCLevel52, 36_864, 2_073_600, 300_000_000),
        )

        /** The lowest level of the format a stream like this fits in, or the highest one. */
        fun level(format: LightFormat, width: Int, height: Int, fps: Int, bitrate: Int): Int {
            val (levels, picture) = if (format == LightFormat.H265) H265_LEVELS to width * height else H264_LEVELS to (width + 15) / 16 * ((height + 15) / 16)
            return (levels.firstOrNull { picture <= it.picture && picture.toLong() * fps <= it.perSecond && bitrate <= it.bitrate } ?: levels.last()).code
        }

        // Before Android 11 there is no KEY_LATENCY, so attempts that differ only by it are the same one and aren't tried twice
        fun attemptsFor(sdk: Int, format: LightFormat = LightFormat.H264): List<Attempt> =
            (if (format == LightFormat.H265) H265_ATTEMPTS else ATTEMPTS).map { if (sdk >= Build.VERSION_CODES.R) it else it.copy(extras = it.extras - Extra.ENCODER_LATENCY) }.distinct()

        // What the encoder accepted for a size and rate, kept until the app restarts: a rebuild starts there instead of
        // configuring the ones this phone already refused
        data class Shape(val lens: String, val width: Int, val height: Int, val fps: Int, val format: LightFormat = LightFormat.H264)
        private val accepted = java.util.concurrent.ConcurrentHashMap<Shape, Attempt>()

        // The accepted attempt first, then the rest as they were, so one that stops working still falls back to them
        fun ordered(attempts: List<Attempt>, accepted: Attempt?): List<Attempt> =
            if (accepted == null || accepted !in attempts) attempts else listOf(accepted) + (attempts - accepted)

        // Attempts an encoder took and then put out nothing with, kept until the app restarts: a rebuild of the same lens
        // skips them, and with none left the size isn't available there
        private val silent = java.util.concurrent.ConcurrentHashMap<Shape, Set<Attempt>>()

        fun usable(attempts: List<Attempt>, silent: Set<Attempt>): List<Attempt> = attempts - silent

        // Set once an encoder ignored KEY_MAX_B_FRAMES at High; Baseline from then on, until the app restarts
        @Volatile var highReorders = false
        private const val REORDERS_TO_DROP_HIGH = 3
        // A keyframe is several times a frame's size and arrives late for it. Viewers that join, skip ahead or change decoder ask for one, so the encoder's own can be rare
        const val KEYFRAME_S = 10

        fun isAvailable(): Boolean = try {
            MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
                info.isEncoder && info.supportedTypes.any { it.equals(MIME, ignoreCase = true) }
            }
        } catch (_: Exception) { false }

        // The first H.264 encoder's video limits (the one createEncoderByType picks); null when there's none to ask.
        private val videoCapabilities: MediaCodecInfo.VideoCapabilities? by lazy {
            try {
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
                    .firstOrNull { info -> info.isEncoder && info.supportedTypes.any { it.equals(MIME, ignoreCase = true) } }
                    ?.getCapabilitiesForType(MIME)?.videoCapabilities
            } catch (_: Exception) { null }
        }

        // Whether the encoder takes a size at all; true when it can't say, so the size is still offered and tried.
        fun supportsSize(width: Int, height: Int): Boolean = videoCapabilities?.let { fits(it, width, height) } ?: true

        // The size within the encoder's limits. Not isSizeSupported(): that also wants the size aligned to what the encoder
        // prefers, which some report as 16 and 1080 isn't. A capability that can't be read doesn't stop anything.
        private fun fits(caps: MediaCodecInfo.VideoCapabilities, width: Int, height: Int): Boolean = try {
            caps.supportedWidths.contains(width) && caps.getSupportedHeightsFor(width).contains(height)
        } catch (_: IllegalArgumentException) {
            false  // getSupportedHeightsFor: a width it doesn't take at all
        } catch (_: Exception) {
            true
        }

        /** Whether the encoder does this rate at this size; true when it can't say. */
        fun supportsRate(width: Int, height: Int, fps: Int): Boolean = try {
            videoCapabilities?.getSupportedFrameRatesFor(width, height)?.let { it.upper >= fps } ?: true
        } catch (_: Exception) { true }

        /** The most the phone's first H.264 encoder takes (the one createEncoderByType picks), for Dynamic's ceiling. */
        val maxBitrate: Int by lazy {
            try {
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
                    .firstOrNull { info -> info.isEncoder && info.supportedTypes.any { it.equals(MIME, ignoreCase = true) } }
                    ?.getCapabilitiesForType(MIME)?.videoCapabilities?.bitrateRange?.upper ?: H264Stream.MAX_BPS
            } catch (_: Exception) { H264Stream.MAX_BPS }
        }
    }

    private var bitrateRange = android.util.Range(1, Int.MAX_VALUE)  // this encoder's own, once it's made
    @Volatile var profile = Profile.ANY  // what the running encoder was set up with
        private set
    @Volatile var intraRefresh = false  // whether it was set up with intra refresh
        private set
    val outputRate = FrameRate()  // frames it actually encodes, to check a cap from setMaxFps took
    @Volatile var encoded = 0L  // frames it has put out so far, whether or not they were sent
        private set
    private val shape = Shape(lens, width, height, fps, format)
    private val mime = format.mime
    private var attempt: Attempt? = null  // the one it was set up with
    /** Another encoder has the stream: what still comes out of this one goes nowhere. */
    @Volatile var muted = false
    @Volatile private var lastPtsUs = Long.MIN_VALUE
    @Volatile private var reordered = false
    private var backwards = 0

    private val thread = HandlerThread("h264-out").also { it.start() }
    @Volatile private var released = false
    private val buffers = Any()  // held while a packet is copied out of the codec's buffer, and to release
    private val codec: MediaCodec
    private var lastClock = false  // as stampClock says it, for a picture too late to tell
    val inputSurface: Surface

    private val callback = object : MediaCodec.Callback() {
        override fun onInputBufferAvailable(mc: MediaCodec, index: Int) {}  // Surface input
        override fun onOutputBufferAvailable(mc: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
            val config = info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
            val key = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
            try {
                // The buffer is the codec's memory, which release() frees: it waits until the packet is copied out
                val bytes = synchronized(buffers) {
                    if (released) return
                    copyOut(mc.getOutputBuffer(index), info, config, key).also { mc.releaseOutputBuffer(index, false) }
                } ?: return
                if (!muted) onPacket(bytes, key, config)
            } catch (e: Exception) {
                if (!released) onError(e)
            }
        }
        override fun onError(mc: MediaCodec, e: MediaCodec.CodecException) { if (!released) onError(e) }
        override fun onOutputFormatChanged(mc: MediaCodec, format: MediaFormat) {}
    }

    init {
        var opened: Pair<MediaCodec, Surface>? = null
        var failure: Exception? = null
        val left = usable(attemptsFor(Build.VERSION.SDK_INT, format), silent[shape].orEmpty())
        if (left.isEmpty()) failure = IllegalArgumentException("This phone's H.264 encoder sent nothing at ${width}x$height")
        for (attempt in ordered(left, accepted[shape])) {
            val mc = try { create(width, height, fps) } catch (e: Exception) { failure = e; break }
            val caps = try { mc.codecInfo.getCapabilitiesForType(mime).videoCapabilities } catch (_: Exception) { null }
            // 4:3 4K is past what H.264 encoders do (its usual 4K tops out near 4096x2304), and the camera then fails
            // feeding it: say so now, and the stream goes to MJPEG instead. Only the size: encoders often claim lower
            // frame rates than they manage.
            if (caps != null && !fits(caps, width, height)) {
                try { mc.release() } catch (_: Exception) {}
                failure = IllegalArgumentException("${width}x$height is more than this phone's H.264 encoder takes")
                break
            }
            caps?.bitrateRange?.let { bitrateRange = it }
            if ((attempt.profile == Profile.HIGH && !highOk(mc)) || (Extra.INTRA_REFRESH in attempt.extras && !refreshOk(mc))) {
                try { mc.release() } catch (_: Exception) {}
                continue
            }
            var surface: Surface? = null
            try {
                mc.setCallback(callback, Handler(thread.looper))
                mc.configure(format(width, height, fps, bitrate, attempt), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                surface = lastingSurface?.also { mc.setInputSurface(it) } ?: mc.createInputSurface()
                profile = attempt.profile
                intraRefresh = Extra.INTRA_REFRESH in attempt.extras
                mc.start()
                opened = mc to surface
                accepted[shape] = attempt
                this.attempt = attempt
                break
            } catch (e: Exception) {
                failure = e
                try { mc.release() } catch (_: Exception) {}
                if (lastingSurface == null) surface?.release()
            }
        }
        if (opened == null) {
            released = true
            thread.quitSafely()
            throw failure ?: IllegalStateException("no H.264 encoder")
        }
        codec = opened.first
        inputSurface = opened.second
        // Android raises a low bitrate as an encoder is set up (its "minimum quality"), which a thin link can't carry
        setBitrate(bitrate)
    }

    // The H.265 one by name: a phone may list a software encoder first
    private fun create(width: Int, height: Int, fps: Int): MediaCodec =
        if (format == LightFormat.H264) MediaCodec.createEncoderByType(mime)
        else MediaCodec.createByCodecName(H265Choice.encoder(width, height, fps) ?: throw IllegalArgumentException("no H.265 encoder for ${width}x$height at $fps fps"))

    // Only where KEY_MAX_B_FRAMES exists (Android 10) and the encoder lists High; never again once one reordered
    private fun highOk(mc: MediaCodec): Boolean {
        if (highReorders || Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
        return try {
            mc.codecInfo.getCapabilitiesForType(mime).profileLevels
                .any { it.profile == MediaCodecInfo.CodecProfileLevel.AVCProfileHigh }
        } catch (_: Exception) { false }
    }

    private fun refreshOk(mc: MediaCodec): Boolean = try {
        mc.codecInfo.getCapabilitiesForType(mime).isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_IntraRefresh)
    } catch (_: Exception) { false }

    // The packet in an output buffer, or null when there's nothing to send; on the encoder's thread
    private fun copyOut(buf: java.nio.ByteBuffer?, info: MediaCodec.BufferInfo, config: Boolean, key: Boolean): ByteArray? {
        if (buf == null || info.size <= 0) return null
        buf.position(info.offset)
        buf.limit(info.offset + info.size)
        if (!config) {
            checkOrder(info.presentationTimeUs)
            outputRate.tick()
            encoded++
            val delay = PhoneStats.delayMs(info.presentationTimeUs, System.nanoTime(), SystemClock.elapsedRealtimeNanos(), PhoneStats.shared.realtimeStamps)
            onEncoded(delay)
        }
        if (!config && !onFrameAllowed(info.presentationTimeUs * 1000, key)) return null
        return if (config) ByteArray(info.size).also { buf.get(it) }
        else {
            val clock = PhoneStats.stampClock(info.presentationTimeUs, System.nanoTime(), SystemClock.elapsedRealtimeNanos(), PhoneStats.shared.realtimeStamps)
            val tag = tagFor(info.presentationTimeUs, if (cameraFps != null) CROP_WAIT_FAST_MS else CROP_WAIT_MS)
            if (clock != null) lastClock = clock
            // What was drawn is only said beside a time, and a picture that says nothing gets its effects twice: one too late to tell its clock goes by the last
            val drew = drewFor(info.presentationTimeUs)
            H264Stream.packet(buf, if (drew != 0) clock ?: lastClock else clock, info.presentationTimeUs * 1000, tag?.share, tag?.lens, tag?.switch ?: 0, format, drew)
        }
    }

    private fun checkOrder(ptsUs: Long) {
        if (ptsUs < lastPtsUs && !reordered && (profile == Profile.HIGH || profile == Profile.MAIN) && ++backwards >= REORDERS_TO_DROP_HIGH) {
            reordered = true
            if (profile == Profile.HIGH) highReorders = true
            onReorder()
        }
        lastPtsUs = maxOf(lastPtsUs, ptsUs)
    }

    private fun format(width: Int, height: Int, fps: Int, bitrate: Int, attempt: Attempt): MediaFormat =
        MediaFormat.createVideoFormat(mime, width, height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrate.coerceIn(bitrateRange.lower, bitrateRange.upper))
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            if (Extra.INTRA_REFRESH in attempt.extras) setInteger(MediaFormat.KEY_INTRA_REFRESH_PERIOD, fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, KEYFRAME_S)
            setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_VBR)
            // Android only reads this one here, so it can't change while the encoder runs
            if (cameraFps != null && fps < cameraFps) setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, fps.toFloat())
            if (Extra.REALTIME in attempt.extras) {
                setInteger(MediaFormat.KEY_PRIORITY, 0)
                cameraFps?.let { setInteger(MediaFormat.KEY_OPERATING_RATE, it) }
            }
            if (Extra.LOW_LATENCY in attempt.extras && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            }
            if (Extra.ENCODER_LATENCY in attempt.extras && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                setInteger(MediaFormat.KEY_LATENCY, 1)
            }
            if (attempt.level) setInteger(MediaFormat.KEY_LEVEL, level(this@H264Encoder.format, width, height, fps, bitrate))
            // Baseline has no B-frames, so every packet can be shown as soon as it's decoded. Otherwise ask for none.
            when (attempt.profile) {
                Profile.BASELINE -> setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
                Profile.HIGH -> {
                    setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileHigh)
                    setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                }
                Profile.MAIN -> {
                    setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.HEVCProfileMain)
                    setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                }
                Profile.ANY -> if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
            }
        }

    // The camera ran and this encoder put out nothing: the next one at this size skips how it was set up
    fun markSilent() {
        val used = attempt ?: return
        silent.merge(shape, setOf(used)) { a, b -> a + b }
        accepted.remove(shape, used)
    }

    fun requestKeyFrame() = setParam(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)

    // Drops frames past fps before encoding (Android 10+), so a lower rate needn't restart the camera; null lets all through
    fun setMaxFps(fps: Int?, cameraFps: Int): Boolean {
        if (released || Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return false
        // Uncapped is a cap well above the camera's rate rather than a "none" value encoders may read differently
        val cap = (fps ?: (cameraFps * 2)).toFloat()
        return try {
            codec.setParameters(Bundle().apply { putFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, cap) })
            true
        } catch (_: Exception) { false }
    }

    fun setBitrate(bps: Int) = setParam(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bps.coerceIn(bitrateRange.lower, bitrateRange.upper))

    private fun setParam(key: String, value: Int) {
        if (released) return
        try { codec.setParameters(Bundle().apply { putInt(key, value) }) } catch (_: Exception) {}
    }

    fun release() {
        synchronized(buffers) { released = true }  // after any packet being copied out; none starts after this
        try { codec.stop() } catch (_: Exception) {}
        try { codec.release() } catch (_: Exception) {}
        if (lastingSurface == null) try { inputSurface.release() } catch (_: Exception) {}  // createInputSurface's Surface isn't freed with the codec
        thread.quitSafely()
    }
}
