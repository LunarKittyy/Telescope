package com.telescope

import com.google.zxing.BarcodeFormat
import com.google.zxing.BinaryBitmap
import com.google.zxing.MultiFormatReader
import com.google.zxing.NotFoundException
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.Result
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeWriter
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertNotEquals
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Test
import org.junit.jupiter.params.ParameterizedTest
import org.junit.jupiter.params.provider.ValueSource

class ScanDecodingTest {

    private val download = "https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope.apk"
    private val connect = """{"version":1,"port":"7479","candidates":[{"ip":"192.168.1.42","interface":"Wi-Fi","kind":"lan"}],""" +
        """"nonce":"nonce-abcdefghijklmnop","token":"token-xyzabcdefghijklmnopqrstuv","computer_id":"pc-1","computer_name":"Home desktop"}"""

    // The computer's dark card with its codes where the window has them, across window pixels wide and with the code to scan in the middle
    private fun card(across: Int, withConnect: Boolean = true, withDownload: Boolean = true): BinaryBitmap {
        val side = 720
        val scale = side / across.toDouble()
        val pixels = ByteArray(side * side) { 36 }
        fun put(text: String, x: Int, y: Int, size: Int) {
            val code = QRCodeWriter().encode(text, BarcodeFormat.QR_CODE, 0, 0)
            val cell = size * scale / code.width
            val (left, top) = listOf(x, y).map { side / 2 + (it - size / 2.0) * scale }
            for (row in 0 until side) for (column in 0 until side) {
                val a = Math.floor((column - left) / cell).toInt()
                val b = Math.floor((row - top) / cell).toInt()
                if (a in 0 until code.width && b in 0 until code.height) pixels[row * side + column] = if (code[a, b]) 0 else 235.toByte()
            }
        }
        if (withConnect) put(connect, 0, 0, 174)
        if (withDownload) put(download, -30, -250, 129)
        return BinaryBitmap(HybridBinarizer(PlanarYUVLuminanceSource(pixels, side, side, 0, 0, side, side, false)))
    }

    private fun read(picture: BinaryBitmap): Result? = try {
        MultiFormatReader().decode(picture)
    } catch (_: NotFoundException) {
        null
    }

    // At 500 the whole picture gives nothing, at 620 it gives the download code
    @ParameterizedTest
    @ValueSource(ints = [500, 620])
    fun `the code that connects is read with the download code in view`(across: Int) {
        val picture = card(across)
        assertNotEquals(connect, read(picture)?.text, "the whole picture is enough here and the test proves little")
        assertEquals(connect, readConnectCode(picture, ::read)?.text)
    }

    @Test
    fun `the download code is given when it's the only one`() {
        assertEquals(download, readConnectCode(card(620, withConnect = false), ::read)?.text)
    }

    @Test
    fun `a picture without a code gives nothing`() {
        assertNull(readConnectCode(card(620, withConnect = false, withDownload = false), ::read))
    }

    @Test
    fun `one look is enough when the whole picture has the code`() {
        var looks = 0
        assertEquals(connect, readConnectCode(card(300, withDownload = false)) { looks++; read(it) }?.text)
        assertEquals(1, looks)
    }
}
