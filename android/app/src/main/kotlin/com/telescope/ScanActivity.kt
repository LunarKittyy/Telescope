package com.telescope

import android.os.Bundle
import android.view.Gravity
import android.view.ViewGroup
import android.widget.TextView
import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.MultiFormatReader
import com.google.zxing.Result
import com.journeyapps.barcodescanner.CaptureActivity
import com.journeyapps.barcodescanner.DecoratedBarcodeView
import com.journeyapps.barcodescanner.Decoder
import com.journeyapps.barcodescanner.DecoderFactory

// The library's scanner screen, kept out from under the system bars so its prompt stays visible
class ScanActivity : CaptureActivity() {
    private var lease: CameraLease? = null

    // The scanner's camera counts, so a stream started from the computer meanwhile is turned down as busy
    override fun onResume() {
        if (lease == null) lease = CameraOwnership.tryAcquire(CameraOwner.SCAN)
        super.onResume()
    }

    override fun onPause() {
        super.onPause()  // waits for the scanner's camera to close
        lease?.let { CameraOwnership.release(it.id) }
        lease = null
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        SystemBars.pad(findViewById(android.R.id.content))
        // Lifted off the bottom edge, where it sat flush against the navigation bar
        val prompt = findViewById<TextView>(com.google.zxing.client.android.R.id.zxing_status_view)
        // The computer shows the app's download code right above the one to scan: that one is passed over, and named
        findViewById<DecoratedBarcodeView>(com.google.zxing.client.android.R.id.zxing_barcode_scanner).barcodeView.decoderFactory = DecoderFactory { hints ->
            object : Decoder(MultiFormatReader().apply { setHints(hints.orEmpty() + (DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE))) }) {
                override fun decode(bitmap: BinaryBitmap): Result? {
                    val found = readConnectCode(bitmap) { super.decode(it) }
                    if (found == null || !isDownloadLink(found.text)) return found
                    runOnUiThread { prompt.setText(R.string.scan_download_link) }
                    return null
                }
            }
        }
        prompt.apply {
            (layoutParams as ViewGroup.MarginLayoutParams).bottomMargin = (48 * resources.displayMetrics.density).toInt()
            gravity = Gravity.CENTER
            typeface = androidx.core.content.res.ResourcesCompat.getFont(this@ScanActivity, R.font.ibm_plex_sans_medium)
            textSize = 15f
            val side = (24 * resources.displayMetrics.density).toInt()
            setPadding(side, 0, side, 0)
        }
    }
}
