package com.telescope

import com.google.zxing.BinaryBitmap
import com.google.zxing.Result

// Top and height of the parts, as shares of the picture: the download code sits above the one to scan
private val PARTS = listOf(0.4 to 0.6, 0.25 to 0.5)

// With both codes in view ZXing mixes them up or reads the download code, which only counts once no part has the other
fun readConnectCode(picture: BinaryBitmap, read: (BinaryBitmap) -> Result?): Result? {
    val whole = read(picture)
    if (whole != null && !isDownloadLink(whole.text)) return whole
    if (!picture.isCropSupported) return whole
    var download = whole
    for ((top, height) in PARTS) {
        val part = picture.crop(0, (picture.height * top).toInt(), picture.width, (picture.height * height).toInt())
        val found = read(part) ?: continue
        if (!isDownloadLink(found.text)) return found
        download = found
    }
    return download
}
