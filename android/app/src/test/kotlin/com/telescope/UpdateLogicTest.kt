package com.telescope

import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Assertions.assertFalse
import org.junit.jupiter.api.Assertions.assertNotNull
import org.junit.jupiter.api.Assertions.assertNull
import org.junit.jupiter.api.Assertions.assertThrows
import org.junit.jupiter.api.Assertions.assertTrue
import org.junit.jupiter.api.Test

class UpdateLogicTest {

    private fun manifest(
        versionCode: Int = 120,
        url: String = "https://github.com/x/Telescope.apk",
        sha: String = "a".repeat(64),
        channel: String = "nightly",
    ) = """
        {"schema":1,"version":"0.6.0","build":$versionCode,"channel":"$channel","versionName":"0.6.0-$channel.$versionCode",
         "commit":"abc","date":"2026-01-01T00:00:00Z","protocol":2,"notes":"https://notes",
         "assets":[{"name":"Telescope.apk","url":"$url","sha256":"$sha","size":1234},
                   {"name":"Telescope-linux.tar.gz","url":"https://x/l","sha256":"${"b".repeat(64)}","size":9}],
         "android":{"versionCode":$versionCode,"versionName":"0.6.0-$channel.$versionCode","asset":"Telescope.apk"}}
    """.trimIndent()

    @Test
    fun `checked maps exceptions and check ownership guards against channel switches and newer checks`() {
        assertEquals("oops", UpdateLogic.checked({ throw IllegalStateException("x") }, { "oops" }), "maps thrown error")
        assertEquals("bad", UpdateLogic.checked({ "bad" }, { "oops" }), "keeps returned error")
        assertNull(UpdateLogic.checked({ null }, { "oops" }), "keeps null ok")

        assertTrue(UpdateLogic.resultWanted(UpdateLogic.NIGHTLY, UpdateLogic.NIGHTLY), "same channel wanted")
        assertFalse(UpdateLogic.resultWanted(UpdateLogic.NIGHTLY, UpdateLogic.STABLE), "switched to stable")
        assertFalse(UpdateLogic.resultWanted(UpdateLogic.STABLE, UpdateLogic.NIGHTLY), "switched to nightly")

        assertTrue(UpdateLogic.checkOwnsState(true, 3, 3), "current check owns state")
        assertFalse(UpdateLogic.checkOwnsState(false, 3, 3), "does not replace download")
        assertFalse(UpdateLogic.checkOwnsState(true, 3, 4), "does not replace later check")
    }

    @Test
    fun `parses the release manifest, finds the apk, and compares version codes`() {
        val parsed = UpdateLogic.parse(manifest(versionCode = 120))
        assertNotNull(parsed)
        val m = parsed!!
        assertEquals(1234L, UpdateLogic.apkAsset(m)!!.size)
        assertEquals("0.6.0 nightly 120", UpdateLogic.displayVersion(m))
        assertEquals("0.6.0", UpdateLogic.displayVersion(UpdateLogic.parse(manifest(channel = "stable"))!!))
        assertTrue(UpdateLogic.isNewer(m, 100), "higher version code is newer")
        assertFalse(UpdateLogic.isNewer(m, 120), "equal version code not newer")
        assertFalse(UpdateLogic.isNewer(m, 130), "lower version code not newer")
    }

    @Test
    fun `refuses manifests it can't trust`() {
        assertNull(UpdateLogic.parse("not json"))
        assertNull(UpdateLogic.parse(manifest(url = "http://insecure/Telescope.apk")))
        assertNull(UpdateLogic.parse(manifest(sha = "short")))
        assertNull(UpdateLogic.parse("""{"version":"1"}"""))
    }

    @Test
    fun `channel urls and defaults`() {
        assertTrue(UpdateLogic.manifestUrl("stable").contains("/releases/latest/download/manifest.json"))
        assertTrue(UpdateLogic.manifestUrl("nightly").contains("/releases/download/nightly/manifest.json"))
        assertEquals("nightly", UpdateLogic.defaultChannel("nightly"))
        assertEquals("stable", UpdateLogic.defaultChannel("dev"))
        assertEquals("stable", UpdateLogic.defaultChannel("stable"))
    }

    @Test
    fun `sha256 and daily check schedule, including clock setback`() {
        assertEquals(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            UpdateLogic.sha256Hex("abc".byteInputStream()),
        )
        assertTrue(UpdateLogic.checkDue(0, UpdateLogic.DAY_MS), "due after one day")
        assertFalse(UpdateLogic.checkDue(1000, 1000 + UpdateLogic.DAY_MS - 1), "not due early")
        val last = 10 * UpdateLogic.DAY_MS
        assertTrue(UpdateLogic.checkDue(last, last - 1), "clock set back 1 ms")
        assertTrue(UpdateLogic.checkDue(last, last - 5 * UpdateLogic.DAY_MS), "clock set back 5 days")
        assertFalse(UpdateLogic.checkDue(last, last), "same timestamp not due")
    }

    @Test
    fun `install timeout and active session filtering work as expected`() {
        assertFalse(UpdateLogic.installStuck(1000, 1000 + UpdateLogic.INSTALL_STUCK_MS - 1), "not stuck before minute")
        assertTrue(UpdateLogic.installStuck(1000, 1000 + UpdateLogic.INSTALL_STUCK_MS), "stuck at minute")
        assertTrue(UpdateLogic.fromActiveSession(7, 7), "matching session")
        assertFalse(UpdateLogic.fromActiveSession(6, 7), "older session ignored")
        assertFalse(UpdateLogic.fromActiveSession(6, UpdateLogic.NO_SESSION), "no active session")
        assertTrue(UpdateLogic.fromActiveSession(-1, 7), "unknown session id allowed")
    }

    @Test
    fun `a download doesn't start over one in flight or one waiting for the installer`() {
        assertTrue(UpdateLogic.downloadMayStart(downloading = false, installing = false))
        assertFalse(UpdateLogic.downloadMayStart(downloading = true, installing = false))
        assertFalse(UpdateLogic.downloadMayStart(downloading = false, installing = true))
    }

    @Test
    fun `abandonOnFailure abandons failed sessions and leaves successful ones alone`() {
        var abandoned = 0
        val failure = assertThrows(java.io.IOException::class.java) {
            UpdateLogic.abandonOnFailure({ abandoned++ }) { throw java.io.IOException("disk full") }
        }
        assertEquals("disk full", failure.message)
        assertEquals(1, abandoned, "failed session abandoned")

        var okAbandoned = 0
        assertTrue(UpdateLogic.abandonOnFailure({ okAbandoned++ }) { true })
        assertEquals(0, okAbandoned, "successful session left alone")
    }
}
