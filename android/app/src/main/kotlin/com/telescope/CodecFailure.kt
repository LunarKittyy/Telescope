package com.telescope

// Why H.264 stopped and the stream went back to MJPEG. The state sends the code and the size, and the desktop words it.
data class CodecFailure(val code: String, val width: Int, val height: Int) {
    // Everything but a stopped encoder is the phone not doing this size or rate, which trying again won't change
    val unsupported: Boolean get() = code != ENCODER_STOPPED

    companion object {
        const val UNAVAILABLE = "h264_unavailable"
        const val CAMERA_CANT_FEED = "camera_cant_feed"
        const val CAMERA_STOPPED = "camera_stopped"
        const val ENCODER_STOPPED = "encoder_stopped"
    }
}
