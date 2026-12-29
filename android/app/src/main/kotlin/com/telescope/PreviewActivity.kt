package com.telescope

import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.graphics.Matrix
import android.graphics.Rect
import android.graphics.SurfaceTexture
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.hardware.camera2.params.OutputConfiguration
import android.hardware.camera2.params.SessionConfiguration
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import android.util.Size
import android.view.Gravity
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.core.content.ContextCompat
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.TimeUnit
import kotlin.math.roundToInt

// Fullscreen live preview; attaches to running stream or opens standalone Camera2 session
// One lens tile in the preview: its id, its label split for the tile, and its whole name for screen readers
private data class LensTile(val id: String, val label: Pair<String, String>, val name: String)

private enum class AspectOption(val label: String, val ratio: Float) {
        R16_9("16:9", 9f / 16f),
        R4_3("4:3", 3f / 4f),
    }

class PreviewActivity : LookActivity() {

    // Controls over live video keep a see-through dark tile in every look, so Light borrows Dark's
    override fun dressedIn(saved: Look) = saved.overVideo

    private lateinit var textureView: TextureView
    private lateinit var lensContainer: LinearLayout
    private lateinit var options: PreviewOptions

    private var aspectIndex = 0

    // The controls over the picture: the row, rulers and zoom while a stream runs; only the cog without one
    private var controlsView: PreviewControlsView? = null
    private var cameraControls: CameraControls? = null
    private var lastTransform: PreviewTransform.Result? = null
    private var lastSensorOrientation = 0
    private var lastFront = false
    private val optionsListener = PreviewOptions.Listener {
        passHost?.let { host ->
            if (host.enabled != options.gpuPass) {
                host.enabled = options.gpuPass
                rebuildPreview()
            }
        }
        applyPreviewTransform(lastCameraId, lastBufferSize)
        applyOptions()
    }

    // The stream's picture goes through a GL pass (peaking, zebras, magnify) with guides and the level drawn over it; none of it without a stream
    private var passHost: PreviewPassHost? = null
    private var overlay: PreviewOverlayView? = null
    private var level: LevelDriver? = null
    private var previewSized: ((String, Size, Boolean) -> Surface?)? = null
    private var focusAim = 0.5f to 0.5f  // the picture point magnify centres on: where focus was last put
    private var focusHeld = false
    private var aim = MagnifyAim()
    private val fullWindow = Magnify.Window()
    private var textureWindow = fullWindow
    private val pictureListener = CameraControls.Listener { group, _ ->
        if (group == ControlGroup.FOCUS || group == ControlGroup.LENS || group == ControlGroup.ZOOM) {
            textureView.post { syncFocusOverlay() }
        }
    }

    // Which way the phone is held, from gravity: Preview stays portrait and turns its icons to match
    private var held = 0
    private val gravity = FloatArray(3)
    private var gravitySeen = false
    private val heldListener = object : SensorEventListener {
        override fun onSensorChanged(event: SensorEvent) {
            // A little smoothing so a jolt doesn't count as a turn
            for (i in 0..2) gravity[i] = if (gravitySeen) gravity[i] * 0.8f + event.values[i] * 0.2f else event.values[i]
            gravitySeen = true
            val next = UiRotation.next(held, gravity[0], gravity[1], gravity[2])
            if (next != held) {
                held = next
                applyHeld()
            }
        }
        override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) {}
    }
    private var heldRegistered = false

    // The way Preview's layout is turned: the phone's own, or the one the cog panel pinned
    private fun shownHeld() = options.turn.held ?: held

    private fun applyHeld(animate: Boolean = true) {
        controlsView?.setOrientation((shownHeld() - displayDegrees() + 360) % 360, animate)
        overlay?.setPinnedTurn(options.turn.held)
    }

    private var service: CameraStreamService? = null
    private var bound = false
    private var bindRequested = false  // unbind by this: onStop can come before onServiceConnected
    private var receiverRegistered = false
    private var boundToRunningStream = false
    private var attachedRun = 0L
    // The stream it shows can stop or restart under it (from the computer, the idle watchdog), which leaves the last frame frozen
    private val followStream = object : Runnable {
        override fun run() {
            val svc = service ?: return
            if (previewLost(attachedRun, svc.run, svc.state)) { finish(); return }
            textureView.postDelayed(this, FOLLOW_MS)
        }
    }
    private var resolved = false
    private var pendingSurface: Surface? = null
    // Guards tearDownPreview() from redundant calls.
    private var tornDown = false
    // The camera and the GL pass draw to the TextureView's SurfaceTexture until the session has let go: it is released after that
    private val textureLock = Any()
    private var detachPending = false
    private var textureToRelease: SurfaceTexture? = null

    // Waits for layout to settle before attaching; TextureView buffer size resets on resize.
    private var layoutSettled = false
    private var pendingAspectSize: Size? = null

    // Cached so transform can be recomputed without re-deriving on aspect changes.
    private var lastCameraId: String? = null
    private var lastBufferSize: Size? = null

    // Standalone (service not streaming) camera state
    private var cameras = listOf<CameraEntry>()
    private var currentCameraId: String? = null
    private var cameraDevice: CameraDevice? = null
    private var captureSession: CameraCaptureSession? = null
    // Camera callbacks come on the main thread, the one that tears down, so a device can't arrive behind a teardown
    private val handler = Handler(Looper.getMainLooper())
    // Guards against stale callbacks from superseded camera opens.
    private var standaloneGeneration = 0

    // Close on screen off to avoid frozen preview (onPause != onStop without lock screen).
    private val screenOffReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == Intent.ACTION_SCREEN_OFF) finish()
        }
    }

    private val serviceConnection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, binder: IBinder?) {
            service = (binder as CameraStreamService.LocalBinder).getService()
            bound = true
            if (service?.isStreaming == true) {
                // Running stream: buffer fixed at streaming resolution, picker irrelevant.
                layoutSettled = true
            } else {
                beginStandaloneAspectLayout()
            }
            tryResolve()
        }
        override fun onServiceDisconnected(name: ComponentName?) {
            service = null
            bound = false
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        // Debug builds can be put in a look for screenshots of every look
        if (BuildConfig.DEBUG) intent.getStringExtra(DEMO_LOOK)?.let { Look.save(this, Look.of(it)) }
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_preview)
        SystemBars.pad(findViewById(R.id.root))
        // The screen stays on while the app is open (the Wi-Fi locks only work with it on); the power button still turns it off
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)

        textureView   = findViewById(R.id.textureView)
        lensContainer = findViewById(R.id.layoutLensPills)
        options = PreviewOptions.of(StreamPrefs.of(this))
        options.addListener(optionsListener)

        // Back closes an open ruler or panel first; it never touches the stream (started independently by MainActivity)
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() { if (controlsView?.handleBack() != true) finish() }
        })

        textureView.surfaceTextureListener = object : TextureView.SurfaceTextureListener {
            override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                tornDown = false
                pendingSurface = Surface(st)
                tryResolve()
            }
            override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) {
                applyPreviewTransform(lastCameraId, lastBufferSize)
            }
            override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                tearDownPreview()
                // false: the view keeps the texture alive for us while the camera still draws to it
                return synchronized(textureLock) {
                    if (detachPending) { textureToRelease = st; false } else true
                }
            }
            override fun onSurfaceTextureUpdated(st: SurfaceTexture) {
                if (boundToRunningStream) syncWindow()
            }
        }
    }

    override fun onStart() {
        super.onStart()
        SessionEndpoint.screenStarted(this)
        if (ContextCompat.checkSelfPermission(this, android.Manifest.permission.CAMERA)
                != PackageManager.PERMISSION_GRANTED) {
            Toast.makeText(this, getString(R.string.preview_camera_permission), Toast.LENGTH_SHORT).show()
            finish()
            return
        }
        // BIND_AUTO_CREATE ensures onServiceConnected always fires; flags=0 can return true without connecting.
        bindRequested = true
        bindService(Intent(this, CameraStreamService::class.java), serviceConnection, Context.BIND_AUTO_CREATE)
        registerReceiver(screenOffReceiver, IntentFilter(Intent.ACTION_SCREEN_OFF))
        receiverRegistered = true
        (getSystemService(DISPLAY_SERVICE) as DisplayManager).registerDisplayListener(displayListener, null)
        val sensors = getSystemService(SENSOR_SERVICE) as SensorManager
        sensors.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)?.takeIf { demoOrientation() == null }?.let {
            heldRegistered = sensors.registerListener(heldListener, it, SensorManager.SENSOR_DELAY_UI)
        }
    }

    override fun onStop() {
        SessionEndpoint.screenStopped()
        // onStart can finish early (no camera permission) before registering or binding
        if (receiverRegistered) {
            unregisterReceiver(screenOffReceiver)
            (getSystemService(DISPLAY_SERVICE) as DisplayManager).unregisterDisplayListener(displayListener)
            receiverRegistered = false
        }
        textureView.removeCallbacks(followStream)
        if (heldRegistered) {
            (getSystemService(SENSOR_SERVICE) as SensorManager).unregisterListener(heldListener)
            heldRegistered = false
        }
        dropControls()
        dropOverlays()
        options.removeListener(optionsListener)
        tearDownPreview()
        unbind()
        service = null
        resolved = false
        boundToRunningStream = false
        // Exit; live stream owned independently by CameraStreamService.
        finish()
        super.onStop()
    }

    private fun unbind() {
        if (!bindRequested) return
        bindRequested = false
        bound = false
        try { unbindService(serviceConnection) } catch (_: IllegalArgumentException) {}
    }

    private fun tryResolve() {
        if (resolved) return
        // Wait for layout to settle in standalone mode; bound mode doesn't need crop.
        if (!layoutSettled) return
        val surface = pendingSurface ?: return

        if (!bound) return // still waiting for onServiceConnected

        val svc = service
        resolved = true
        if (svc?.state == StreamState.StartingServer) {
            // Its camera is about to open; a camera of our own would take it away from the stream.
            Toast.makeText(this, getString(R.string.preview_stream_starting), Toast.LENGTH_SHORT).show()
            finish()
            return
        }
        // Also while the stream's camera is opening or switching: its session picks the preview up when it's built.
        if (svc != null && svc.state in ATTACHABLE) {
            boundToRunningStream = true
            attachedRun = svc.run
            textureView.postDelayed(followStream, FOLLOW_MS)
            val streamSize = svc.getStreamSize()
            // Must be set before attaching: Camera2 needs buffer size fixed to supported size
            textureView.surfaceTexture?.setDefaultBufferSize(streamSize.width, streamSize.height)
            val host = PreviewPassHost({ textureView.surfaceTexture }, ::rebuildPreview, options.gpuPass)
            passHost = host
            // The stream's size or lens can change under the preview, so its buffer, pass and crop follow each new session
            val sized = { id: String, size: Size, exact: Boolean -> sessionSized(host, id, size, exact) }
            previewSized = sized
            svc.attachPreviewSurface(surface, sized, host::refuse)
            setupLensPillsFromService(streamSize)
            showOverlays(svc)
            val demo = BuildConfig.DEBUG && intent.hasExtra(DEMO_STATE)
            showControls(if (demo) FakeCameraControls(canTorch = intent.getStringExtra(DEMO_STATE) == "torch")
                else svc.controls?.let { PhoneCameraControls(it, svc::getCameras, svc::liveKelvin) })
            applyOptions()
        } else {
            unbind()
            startStandalone(surface)
            showControls(if (BuildConfig.DEBUG && intent.hasExtra(DEMO_STATE)) FakeCameraControls(canTorch = intent.getStringExtra(DEMO_STATE) == "torch") else null)
        }
    }

    // The camera thread is building a session for lens [id] at stream size [size]: the pass for its buffer, or null for the plain surface
    private fun sessionSized(host: PreviewPassHost, id: String, size: Size, exact: Boolean): Surface? {
        val buffer = if (exact) size else bufferFor(id, size)
        val sensor = try {
            (getSystemService(CAMERA_SERVICE) as CameraManager).getCameraCharacteristics(id).get(CameraCharacteristics.SENSOR_ORIENTATION)
        } catch (_: Exception) { null }
        val replacement = sensor?.let { host.surfaceFor(id, buffer.width, buffer.height, it) }
        // The pass sets the buffer size of its own; the plain surface needs it here
        if (replacement == null) try { textureView.surfaceTexture?.setDefaultBufferSize(buffer.width, buffer.height) } catch (_: Exception) {}
        textureView.post { if (boundToRunningStream) applyPreviewTransform(id, size) }
        return replacement
    }

    // Reuse the base surface and swap the pass only after the previous session closes.
    private fun rebuildPreview() {
        val surface = pendingSurface ?: return
        if (boundToRunningStream) service?.attachPreviewSurface(surface, previewSized, passHost?.let { it::refuse })
    }

    // Guides and the level over the picture, the same size as the TextureView, below the controls
    private fun showOverlays(svc: CameraStreamService) {
        dropOverlays()
        val root = findViewById<FrameLayout>(R.id.root)
        val view = PreviewOverlayView(this)
        root.addView(view, root.indexOfChild(textureView) + 1,
            FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))
        overlay = view
        view.setPinnedTurn(options.turn.held)
        level = LevelDriver(svc.sensorFeed, view)
        lastTransform?.let {
            view.setPictureBox(GuideGeometry.pictureBox(textureView.width.toFloat(), textureView.height.toFloat(), it))
            view.setPictureTransform(it)
            view.setPictureTurn(lastSensorOrientation, it.rotateDegrees, lastFront)
        }
        syncFocusOverlay()
    }

    private fun dropOverlays() {
        level?.stop()
        level = null
        overlay?.let { (it.parent as? android.view.ViewGroup)?.removeView(it) }
        overlay = null
        focusHeld = false
    }

    // The cog panel's choices: peaking and zebras in the pass, guides and the level over it, magnify while focus is held
    private fun applyOptions() {
        passHost?.setLook(PreviewLook(peaking = options.isOn(PreviewOptions.Toggle.PEAKING), zebras = options.isOn(PreviewOptions.Toggle.ZEBRAS)))
        overlay?.setGuides(options.guides())
        applyHeld()
        level?.let { if (options.isOn(PreviewOptions.Toggle.LEVEL)) it.start() else if (it.running) it.stop() }
        updateMagnify()
    }

    private fun magnified() = focusHeld && options.isOn(PreviewOptions.Toggle.MAGNIFY)

    private fun updateMagnify(forceTransform: Boolean = false) {
        val zoom = cameraControls?.previewZoom() ?: ZoomRequest()
        aim = MagnifyAim(magnified(), focusAim.first, focusAim.second, zoom, lastSensorOrientation)
        passHost?.setMagnify(aim)
        syncWindow(forceTransform)
    }

    // The stream's size, or a smaller one of the same shape when the screen shows no more of it, so the camera moves less
    private fun bufferFor(cameraId: String, stream: Size): Size = try {
        val offered = (getSystemService(CAMERA_SERVICE) as CameraManager).getCameraCharacteristics(cameraId)
            .get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)?.getOutputSizes(SurfaceTexture::class.java).orEmpty()
        val screen = resources.displayMetrics
        PreviewSize.pick(stream.width to stream.height, offered.map { it.width to it.height }, screen.widthPixels, screen.heightPixels)
            .let { Size(it.first, it.second) }
    } catch (_: Exception) { stream }

    private fun tearDownPreview() {
        if (tornDown) return
        tornDown = true
        if (standalone === this) standalone = null
        val surface = pendingSurface
        pendingSurface = null
        if (boundToRunningStream) {
            // Service detaches surface; release Surface after detach completes.
            val svc = service
            val host = passHost
            passHost = null
            previewSized = null
            // The pass's surface is the camera's until it has let go of it, and so is the texture the view is giving up
            val done: () -> Unit = {
                host?.release()
                surface?.release()
                synchronized(textureLock) { detachPending = false; textureToRelease.also { textureToRelease = null } }?.release()
            }
            if (svc != null) {
                synchronized(textureLock) { detachPending = true }
                svc.detachPreviewSurface(done)
            } else done()
        } else {
            closeStandaloneCamera()
            surface?.release()
        }
    }

    // During a stream the lenses live in the zoom pill and arc, so only the transform is set up here
    private fun setupLensPillsFromService(bufferSize: Size) {
        val svc = service ?: return
        currentCameraId = svc.getCurrentCameraId()
        applyPreviewTransform(currentCameraId, bufferSize)
        lensContainer.removeAllViews()
    }

    // The controls go on top of everything: the full set with a stream (or a demo), the cog alone without
    private fun showControls(source: CameraControls?) {
        dropControls()
        val root = findViewById<FrameLayout>(R.id.root)
        val view = PreviewControlsView(this, source, options,
            AspectOption.entries.map { it.label }, { aspectIndex }, { aspectIndex = it; applyAspectOption() }, { finish() })
        view.onTapFocus = { x, y -> tapFocus(source, x + view.left - textureView.left, y + view.top - textureView.top) }
        view.onFocusHeld = { held -> focusHeld = held; updateMagnify() }
        root.addView(view, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))
        // This can run inside a layout pass (the standalone box settling), which drops the new view's own layout request
        root.post { root.requestLayout() }
        controlsView = view
        cameraControls = source
        source?.addListener(pictureListener)
        syncFocusOverlay()
        // A demo stands in for a stream, whose lenses live in the zoom pill
        if (source != null) (lensContainer.parent as? View)?.visibility = View.GONE
        val demo = demoOrientation()
        if (demo != null) view.setOrientation(demo, animate = false)
        else if (shownHeld() != 0) view.setOrientation((shownHeld() - displayDegrees() + 360) % 360, animate = false)
        if (BuildConfig.DEBUG) intent.getStringExtra(DEMO_STATE)?.let { state -> view.postDelayed({ view.demo(state) }, DEMO_SETTLE_MS) }
        if (BuildConfig.DEBUG && intent.hasExtra(DEMO_LEVEL)) view.postDelayed({ showDemoLevel(intent.getFloatExtra(DEMO_LEVEL, 0f)) }, DEMO_SETTLE_MS)
    }

    // Debug builds only: the level over a made-up reading (this many degrees of tilt, held the way demo_orientation says)
    private fun showDemoLevel(tilt: Float) {
        val root = findViewById<FrameLayout>(R.id.root)
        val view = PreviewOverlayView(this)
        root.addView(view, root.indexOfChild(textureView) + 1, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))
        overlay = view
        view.setPinnedTurn(options.turn.held)
        view.setPictureBox(GuideGeometry.Box(0f, 0f, root.width.toFloat(), root.height.toFloat()))
        val roll = (demoOrientation() ?: 0) + tilt.toDouble()
        view.setLevelOn(true)
        view.showLevel(LevelMath.Shown(roll, tilt.toDouble(), false))
    }

    private fun dropControls() {
        cameraControls?.removeListener(pictureListener)
        controlsView?.let { it.release(); (it.parent as? android.view.ViewGroup)?.removeView(it) }
        controlsView = null
        cameraControls = null
        overlay?.setFocusPoint(null)
    }

    // Mirrors the active point focus onto the overlay square, or hides it when focus leaves point.
    private fun syncFocusOverlay(forceTransform: Boolean = false) {
        val fp = cameraControls?.focusPoint()
        if (fp == null) {
            overlay?.setFocusPoint(null)
        } else {
            val (u, v) = PreviewTransform.fromFrame(fp.first, fp.second, lastSensorOrientation)
            focusAim = u to v
            overlay?.setFocusPoint(u to v)
        }
        updateMagnify(forceTransform)
    }

    // A tap on the picture, undone through the preview's transform; the black bars around it don't focus
    private fun tapFocus(source: CameraControls?, x: Float, y: Float): Boolean {
        val src = source ?: return false
        val r = lastTransform ?: return false
        val (u, v) = PreviewTransform.toPicture(x, y, textureView.width.toFloat(), textureView.height.toFloat(), r) ?: return false
        // Focus and metering take a point of the camera's own frame, which a sideways sensor has turned from the picture
        val (fx, fy) = PreviewTransform.toFrame(u, v, lastSensorOrientation)
        val focused = src.focusAt(fx, fy)
        if (focused) {
            focusAim = u to v
            overlay?.setFocusPoint(u to v)
            updateMagnify()
        }
        return focused
    }

    private fun demoOrientation(): Int? =
        if (BuildConfig.DEBUG && intent.hasExtra(DEMO_ORIENTATION)) intent.getIntExtra(DEMO_ORIENTATION, 0) else null

    private fun startStandalone(surface: Surface) {
        val manager = getSystemService(CAMERA_SERVICE) as CameraManager
        cameras = CameraWarmup.cameras(manager)
        if (cameras.isEmpty()) {
            Toast.makeText(this, getString(R.string.preview_no_cameras), Toast.LENGTH_SHORT).show()
            return
        }

        standalone = this

        buildLensPills(cameras.map { LensTile(it.id, LensLabel.tile(strings(), it.facing, it.focalMm, it.hasOis, it.lensKind),
            LensLabel.local(strings(), it.facing, it.focalMm, it.hasOis, it.lensKind)) }) { id -> switchStandaloneCamera(id, surface) }
        // A stream just stopped can still be closing its camera: open once it has
        val first = Runnable { if (!tornDown && currentCameraId == null) switchStandaloneCamera(cameras.first().id, surface) }
        LiveCameras.stream.whenSettled { handler.post(first) }
        handler.postDelayed(first, LiveCameras.CLOSE_WAIT_MS)
    }

    private fun switchStandaloneCamera(id: String, surface: Surface) {
        val cam = cameras.find { it.id == id } ?: return
        currentCameraId = id
        refreshPillSelection()
        closeStandaloneCamera()
        openStandaloneCamera(cam, surface)
    }

    private fun openStandaloneCamera(cam: CameraEntry, surface: Surface) {
        val size = cam.supportedSizes.firstOrNull { it.width <= 1920 } ?: cam.supportedSizes.firstOrNull()
            ?: run { finish(); return }
        textureView.surfaceTexture?.setDefaultBufferSize(size.width, size.height)
        applyPreviewTransform(cam.id, size)

        val myGeneration = ++standaloneGeneration
        val manager = getSystemService(CAMERA_SERVICE) as CameraManager
        val openId = cam.logicalId ?: cam.id
        val physId = if (cam.logicalId != null) cam.id else null
        val live = LiveCameras.preview.begin()
        try {
            @Suppress("MissingPermission")
            manager.openCamera(openId, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    if (myGeneration != standaloneGeneration) { camera.close(); return }
                    cameraDevice = camera
                    // The camera can be taken back (a stream starting) between here and the session: close, don't crash.
                    try { openStandaloneSession(camera, surface, physId, myGeneration) } catch (e: Exception) { lostCamera(e) }
                }
                override fun onDisconnected(camera: CameraDevice) {
                    camera.close()
                    // A stream started from the computer took the camera: leave rather than freeze, so a lens tap can't take it back
                    if (myGeneration == standaloneGeneration) { cameraDevice = null; lostCamera(null) }
                }
                override fun onError(camera: CameraDevice, error: Int) {
                    camera.close()
                    if (myGeneration == standaloneGeneration) { cameraDevice = null; lostCamera(null) }
                }
                override fun onClosed(camera: CameraDevice) { live.end() }
            }, handler)
        } catch (e: Exception) {
            live.end()
            // Camera in use or disabled, or permission taken back: say so, the lens buttons stay for another try
            android.util.Log.w(TAG, "Preview could not open camera ${cam.id}", e)
            Toast.makeText(this, getString(R.string.preview_session_failed), Toast.LENGTH_SHORT).show()
        }
    }

    private fun openStandaloneSession(camera: CameraDevice, surface: Surface, physId: String?, generation: Int) {
        val callback = object : CameraCaptureSession.StateCallback() {
            override fun onConfigured(s: CameraCaptureSession) {
                if (generation != standaloneGeneration) { s.close(); return }
                captureSession = s
                try {
                    val request = camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW).apply {
                        addTarget(surface)
                        set(CaptureRequest.CONTROL_AF_MODE, CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                        set(CaptureRequest.CONTROL_AE_MODE, CaptureRequest.CONTROL_AE_MODE_ON)
                    }.build()
                    s.setRepeatingRequest(request, null, handler)
                } catch (e: Exception) { lostCamera(e) }
            }
            override fun onConfigureFailed(s: CameraCaptureSession) {
                s.close()
                if (generation != standaloneGeneration) return
                android.util.Log.w(TAG, "Preview session could not be configured")
                // The lens buttons stay, so another lens can be tried
                Toast.makeText(this@PreviewActivity, getString(R.string.preview_session_failed), Toast.LENGTH_SHORT).show()
            }
        }
        if (physId != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val outCfg = OutputConfiguration(surface).also { it.setPhysicalCameraId(physId) }
            val exec = Executor { cmd -> handler.post(cmd) }
            camera.createCaptureSession(SessionConfiguration(
                SessionConfiguration.SESSION_REGULAR, listOf(outCfg), exec, callback))
        } else {
            @Suppress("DEPRECATION")
            camera.createCaptureSession(listOf(surface), callback, handler)
        }
    }

    private fun lostCamera(e: Exception?) {
        android.util.Log.w(TAG, "Preview lost the camera", e)
        finish()
    }

    private fun closeStandaloneCamera() {
        // Invalidate in-flight callbacks so stale ones can't resurrect abandoned camera.
        standaloneGeneration++
        try { captureSession?.stopRepeating() } catch (_: Exception) {}
        try { captureSession?.close() } catch (_: Exception) {}
        try { cameraDevice?.close() } catch (_: Exception) {}
        captureSession = null
        cameraDevice = null
    }

    private fun applyPreviewTransform(cameraId: String?, bufferSize: Size?, retryCount: Int = 0) {
        if (cameraId == null || bufferSize == null) return
        lastCameraId = cameraId
        lastBufferSize = bufferSize
        val viewWidth  = textureView.width.toFloat()
        val viewHeight = textureView.height.toFloat()
        if (viewWidth == 0f || viewHeight == 0f) return
        try {
            val manager = getSystemService(CAMERA_SERVICE) as CameraManager
            val chars = manager.getCameraCharacteristics(cameraId)
            val sensorOrientation = chars.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
            val front = chars.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT
            // Standalone crops to its box (cover); a running stream shows whole (contain) unless the panel says Fill
            val r = PreviewTransform.compute(viewWidth, viewHeight, bufferSize.width.toFloat(), bufferSize.height.toFloat(),
                sensorOrientation, displayDegrees(), cover = !boundToRunningStream || options.fill)
            lastTransform = r
            lastSensorOrientation = sensorOrientation
            lastFront = front
            overlay?.setPictureBox(GuideGeometry.pictureBox(viewWidth, viewHeight, r))
            overlay?.setPictureTurn(sensorOrientation, r.rotateDegrees, front)
            syncFocusOverlay(forceTransform = true)
        } catch (e: Exception) {
            Log.w(TAG, "Preview transform failed for camera $cameraId (attempt ${retryCount + 1})", e)
            if (retryCount < MAX_TRANSFORM_RETRIES) {
                // Transient failures during lens switch; retry rather than show stretched view.
                textureView.postDelayed({
                    // Bail if superseded by a newer call (e.g. another lens switch).
                    if (cameraId == lastCameraId && bufferSize == lastBufferSize) {
                        applyPreviewTransform(cameraId, bufferSize, retryCount + 1)
                    }
                }, TRANSFORM_RETRY_DELAY_MS)
            } else {
                Toast.makeText(this,
                    getString(R.string.preview_may_stretch),
                    Toast.LENGTH_SHORT).show()
            }
        }
    }

    // The GL pass has already sampled its window. On a plain surface the TextureView must do it.
    private fun syncWindow(force: Boolean = false) {
        val r = lastTransform ?: return
        val drawn = passHost?.shownWindow
        val window = drawn ?: if (aim.on) aim.crop.magnified(Magnify.ZOOM, aim.x, aim.y) else aim.crop
        if (force || r.window != window) {
            lastTransform = r.copy(window = window)
            overlay?.setPictureTransform(lastTransform)
        }
        val sample = if (drawn == null && boundToRunningStream) {
            aim.sample(window, textureView.surfaceTexture?.timestamp ?: 0L)
        } else fullWindow
        if (!force && textureWindow == sample) return
        textureWindow = sample
        val width = textureView.width.toFloat()
        val height = textureView.height.toFloat()
        val matrix = Matrix()
        if (sample.scale < 1f) {
            matrix.setTranslate(-sample.left * width, -sample.top * height)
            matrix.postScale(1f / sample.scale, 1f / sample.scale)
            val box = GuideGeometry.pictureBox(width, height, r)
            textureView.clipBounds = Rect(box.left.roundToInt(), box.top.roundToInt(), box.right.roundToInt(), box.bottom.roundToInt())
        } else {
            textureView.clipBounds = null
        }
        matrix.postScale(r.scaleX, r.scaleY, width / 2f, height / 2f)
        if (r.rotateDegrees != 0f) matrix.postRotate(r.rotateDegrees, width / 2f, height / 2f)
        textureView.setTransform(matrix)
    }

    // Phones stay portrait, but on a screen of 600dp or more Android 16 ignores the lock and the display can turn
    private fun displayDegrees(): Int {
        val rotation = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) display?.rotation
            else @Suppress("DEPRECATION") windowManager.defaultDisplay.rotation
        return when (rotation) {
            Surface.ROTATION_90 -> 90
            Surface.ROTATION_180 -> 180
            Surface.ROTATION_270 -> 270
            else -> 0
        }
    }

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayChanged(displayId: Int) { textureView.post { applyPreviewTransform(lastCameraId, lastBufferSize) } }
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
    }

    private fun beginStandaloneAspectLayout() {
        // Deferred; calling synchronously would no-op against zero-sized view.
        textureView.post { applyAspectOption() }
        // The activity stays through a rotation, so a new root size needs its own box and transform
        (textureView.parent as? View)?.addOnLayoutChangeListener { _, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom ->
            val resized = right - left != oldRight - oldLeft || bottom - top != oldBottom - oldTop
            if (resized && oldRight - oldLeft > 0) {
                setAspectRatio(AspectOption.entries[aspectIndex])
                textureView.post { applyPreviewTransform(lastCameraId, lastBufferSize) }
            }
        }
        // post{} insufficient: wait for layout bounds to match before opening camera.
        textureView.addOnLayoutChangeListener(object : View.OnLayoutChangeListener {
            override fun onLayoutChange(
                v: View, left: Int, top: Int, right: Int, bottom: Int,
                oldLeft: Int, oldTop: Int, oldRight: Int, oldBottom: Int
            ) {
                val target = pendingAspectSize ?: return
                if (right - left == target.width && bottom - top == target.height) {
                    layoutSettled = true
                    v.removeOnLayoutChangeListener(this)
                    tryResolve()
                }
            }
        })
    }

    private fun applyAspectOption() {
        setAspectRatio(AspectOption.entries[aspectIndex])
    }

    private fun setAspectRatio(option: AspectOption) {
        val root = textureView.parent as? FrameLayout ?: return
        val screenW = root.width
        val screenH = root.height
        if (screenW == 0 || screenH == 0) return

        var w = screenW
        var h = (w / option.ratio).toInt()
        if (h > screenH) { h = screenH; w = (h * option.ratio).toInt() }

        pendingAspectSize = Size(w, h)
        val lp = textureView.layoutParams as FrameLayout.LayoutParams
        lp.width = w
        lp.height = h
        lp.gravity = Gravity.CENTER
        textureView.layoutParams = lp
    }

    private fun buildLensPills(entries: List<LensTile>, onSelect: (String) -> Unit) {
        lensContainer.removeAllViews()
        val density = resources.displayMetrics.density
        fun dp(v: Int) = (v * density).toInt()
        entries.forEach { lens ->
            val tile = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                gravity = Gravity.CENTER
                tag = lens.id
                contentDescription = lens.name
                isClickable = true
                isFocusable = true
                minimumWidth = dp(76)
                minimumHeight = dp(58)  // taller with big text, and all as tall as the tallest
                setPadding(dp(14), dp(6), dp(14), dp(6))
                setOnClickListener { onSelect(lens.id) }
                speaksAsButton()
                layoutParams = LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.MATCH_PARENT, if (entries.size >= 3) 1f else 0f)
                    .apply { marginEnd = dp(8) }
            }
            tile.addView(TextView(this).apply {
                text = lens.label.first
                gravity = Gravity.CENTER
                includeFontPadding = false
                textSize = 16f
                typeface = androidx.core.content.res.ResourcesCompat.getFont(this@PreviewActivity, R.font.ibm_plex_sans_semibold)
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
            if (lens.label.second.isNotEmpty()) tile.addView(TextView(this).apply {
                text = lens.label.second
                gravity = Gravity.CENTER
                includeFontPadding = false
                textSize = 11f
                setTextColor(attrColor(R.attr.tsInk2))
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
            lensContainer.addView(tile)
        }
        // Gaps between tiles only, so the row's two ends sit on the screen's margins
        (lensContainer.getChildAt(lensContainer.childCount - 1)?.layoutParams as? LinearLayout.LayoutParams)?.marginEnd = 0
        refreshPillSelection()
    }

    // The picked lens is drawn like the desktop's picked tile: a wash of the Camera card's mint and a mint border
    private fun refreshPillSelection() {
        val density = resources.displayMetrics.density
        val hue = attrColor(R.attr.tsHueCamera)
        for (i in 0 until lensContainer.childCount) {
            val v = lensContainer.getChildAt(i) as? LinearLayout ?: continue
            val selected = v.tag == currentCameraId
            v.isSelected = selected
            v.background = android.graphics.drawable.GradientDrawable().apply {
                cornerRadius = 8 * density
                setColor(if (selected) androidx.core.graphics.ColorUtils.compositeColors(
                    androidx.core.graphics.ColorUtils.setAlphaComponent(hue, 41),
                    attrColor(R.attr.tsOverlay)) else attrColor(R.attr.tsOverlay))
                setStroke(((if (selected) 2 else 1) * density).toInt(), if (selected) hue else attrColor(R.attr.tsOverlayEdge))
            }
            // Both lines wear the hue when picked, as the desktop's tile does
            (v.getChildAt(0) as? TextView)?.setTextColor(if (selected) hue else attrColor(R.attr.tsInk))
            (v.getChildAt(1) as? TextView)?.setTextColor(if (selected) hue else attrColor(R.attr.tsInk2))
        }
    }

    companion object {
        // The Preview showing a camera of its own, with no stream to follow (set on the main thread)
        @SuppressLint("StaticFieldLeak")  // cleared when it closes
        @Volatile private var standalone: PreviewActivity? = null

        // Closes any Preview camera and waits for it, as a phone may not run a second camera beside it. False when it
        // didn't close in time. Blocks, so never call it on the main thread, which does the closing.
        fun releaseStandaloneCamera(): Boolean {
            if (standalone == null && LiveCameras.preview.idle) return true
            val closed = CountDownLatch(1)
            Handler(Looper.getMainLooper()).post {
                standalone?.let { it.tearDownPreview(); it.finish() }
                LiveCameras.preview.whenSettled { closed.countDown() }
            }
            return closed.await(LiveCameras.CLOSE_WAIT_MS, TimeUnit.MILLISECONDS)
        }

        private const val TAG = "PreviewActivity"
        private const val FOLLOW_MS = 500L
        private const val MAX_TRANSFORM_RETRIES = 3
        private const val TRANSFORM_RETRY_DELAY_MS = 150L
        // Debug builds only: open in a state for screenshots (adb shell am start ... --es demo_state ruler:ISO)
        private const val DEMO_STATE = "demo_state"
        private const val DEMO_ORIENTATION = "demo_orientation"
        private const val DEMO_LEVEL = "demo_level"
        private const val DEMO_LOOK = "demo_look"
        private const val DEMO_SETTLE_MS = 600L
        private val ATTACHABLE = setOf(
            StreamState.OpeningCamera, StreamState.ConfiguringSession, StreamState.Streaming, StreamState.Recovering)
    }
}
