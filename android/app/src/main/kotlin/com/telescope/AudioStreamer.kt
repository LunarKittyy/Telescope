package com.telescope

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioRecordingConfiguration
import android.media.MediaRecorder
import android.media.audiofx.AutomaticGainControl
import android.media.audiofx.NoiseSuppressor
import android.os.Build
import androidx.core.content.ContextCompat
import java.util.concurrent.atomic.AtomicBoolean

// Records the microphone only while at least one listener is connected, and hands each 10 ms chunk
// to [onChunk]. start() is idempotent; stop() ends recording.
class AudioStreamer(private val context: Context, onSilenced: (Boolean) -> Unit, private val onChunk: (ByteArray) -> Unit) {
    private val silence = MicSilence(onSilenced)
    // One flag per recording: a stop() then quick start() mustn't let the old thread (mid-read) carry on beside the new one.
    private var running: AtomicBoolean? = null
    private var loop: MicLoop? = null

    companion object {
        fun permitted(context: Context): Boolean =
            ContextCompat.checkSelfPermission(context, Manifest.permission.RECORD_AUDIO) ==
                PackageManager.PERMISSION_GRANTED
    }

    fun permitted(): Boolean = permitted(context)

    val recording: Boolean get() = running?.get() == true

    /** False if recording couldn't start (no permission, or the mic is unavailable). */
    @Synchronized
    fun start(): Boolean {
        if (running?.get() == true) return true
        if (!permitted()) return false
        val first = open() ?: return false
        val active = AtomicBoolean(true).also { running = it }
        // The audio server restarting ends or freezes the recording: open a new one rather than stay quiet
        val loop = MicLoop(::open, onChunk, active).also { this.loop = it }
        Thread({
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_AUDIO)  // a late read drops audio samples
            loop.run(first)
        }, "mic-record").start()
        Thread({
            while (active.get()) {
                try { Thread.sleep(MicLoop.STALL_MS / 2) } catch (_: InterruptedException) { break }
                if (active.get() && loop.checkStall()) android.util.Log.i("AudioStreamer", "No audio for a while, reopening the mic")
            }
        }, "mic-watchdog").apply { isDaemon = true }.start()
        return true
    }

    @SuppressLint("MissingPermission")  // checked by permitted()
    private fun open(): MicSource? {
        if (!permitted()) return null
        val minBuf = AudioRecord.getMinBufferSize(AudioStream.SAMPLE_RATE,
            AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        if (minBuf <= 0) return null
        val record = try {
            AudioRecord(MediaRecorder.AudioSource.CAMCORDER, AudioStream.SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT,
                maxOf(minBuf, AudioStream.CHUNK_BYTES * 4))
        } catch (_: Exception) { return null }
        if (record.state != AudioRecord.STATE_INITIALIZED) { record.release(); return null }
        val effects = listOfNotNull(
            runCatching { if (NoiseSuppressor.isAvailable()) NoiseSuppressor.create(record.audioSessionId) else null }.getOrNull(),
            runCatching { if (AutomaticGainControl.isAvailable()) AutomaticGainControl.create(record.audioSessionId) else null }.getOrNull(),
        )
        effects.forEach { runCatching { it.enabled = true } }
        try { record.startRecording() } catch (_: Exception) {
            effects.forEach { runCatching { it.release() } }
            record.release()
            return null
        }
        if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
            effects.forEach { runCatching { it.release() } }
            record.release()
            return null  // another app has the mic
        }
        val callback = watchSilence(record)
        return object : MicSource {
            override fun read(buf: ByteArray, off: Int, len: Int) = record.read(buf, off, len)
            override fun stop() { record.stop() }
            override fun release() {
                if (Build.VERSION.SDK_INT >= 29 && callback != null) runCatching { record.unregisterAudioRecordingCallback(callback) }
                silence.closed(record)
                effects.forEach { runCatching { it.release() } }
                record.release()
            }
        }
    }

    private fun watchSilence(record: AudioRecord): AudioManager.AudioRecordingCallback? {
        if (Build.VERSION.SDK_INT < 29) return null
        val callback = object : AudioManager.AudioRecordingCallback() {
            override fun onRecordingConfigChanged(configs: List<AudioRecordingConfiguration>) {
                configs.firstOrNull { it.clientAudioSessionId == record.audioSessionId }?.let { silence.changed(record, it.isClientSilenced) }
            }
        }
        // Registered before the first look, so a change in between isn't missed
        silence.opened(record) {
            runCatching { record.registerAudioRecordingCallback(Runnable::run, callback) }
            runCatching { record.activeRecordingConfiguration?.isClientSilenced }.getOrNull() == true
        }
        return callback
    }

    @Synchronized
    fun stop() {
        running?.set(false)
        running = null
        loop?.halt()
        loop = null
    }
}
