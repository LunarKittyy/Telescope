package com.telescope

import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraDevice

// Why a running stream has no camera for now. The stream and its sound carry on, and the camera is tried again until it's back
enum class CameraGone {
    OTHER_APP,  // Android hands the camera to the app on screen
    ACCESS_OFF,  // Android's own switch for camera access
    FAILED;

    companion object {
        fun ofError(error: Int): CameraGone = when (error) {
            CameraDevice.StateCallback.ERROR_CAMERA_IN_USE, CameraDevice.StateCallback.ERROR_MAX_CAMERAS_IN_USE -> OTHER_APP
            CameraDevice.StateCallback.ERROR_CAMERA_DISABLED -> ACCESS_OFF
            else -> FAILED
        }

        fun ofReason(reason: Int?): CameraGone = when (reason) {
            CameraAccessException.CAMERA_IN_USE, CameraAccessException.MAX_CAMERAS_IN_USE -> OTHER_APP
            CameraAccessException.CAMERA_DISABLED -> ACCESS_OFF
            else -> FAILED
        }
    }
}

// How long to wait before trying the camera again: twice as long after each try that failed, from the start again once it ran for a while
class RetryWait {
    private var wait = 0L
    private var dueAt = 0L

    fun next(nowMs: Long): Long {
        wait = if (nowMs - dueAt > MAX_MS) FIRST_MS else (wait * 2).coerceIn(FIRST_MS, MAX_MS)
        dueAt = nowMs + wait
        return wait
    }

    fun startOver() { wait = 0 }

    private companion object {
        const val FIRST_MS = 500L
        const val MAX_MS = 10_000L
    }
}
