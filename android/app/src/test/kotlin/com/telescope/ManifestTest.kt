package com.telescope

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.jupiter.api.Assertions.assertEquals
import org.junit.jupiter.api.Test
import org.w3c.dom.Element

class ManifestTest {
    private val manifest = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File("src/main/AndroidManifest.xml"))

    private fun named(tag: String, name: String): Element {
        val all = manifest.getElementsByTagName(tag)
        return (0 until all.length).map { all.item(it) as Element }.single { it.getAttribute("android:name") == name }
    }

    @Test
    fun `a restart and an update ask to wait again`() {
        val actions = named("receiver", ".WaitAgainReceiver").getElementsByTagName("action")
        assertEquals(listOf("android.intent.action.BOOT_COMPLETED", "android.intent.action.MY_PACKAGE_REPLACED"),
            (0 until actions.length).map { (actions.item(it) as Element).getAttribute("android:name") })
        named("uses-permission", "android.permission.RECEIVE_BOOT_COMPLETED")
    }

    // What dark mode, a keyboard or a dock changes; Android builds the screen again for each one missing
    private fun rebuiltFor(activity: String) =
        listOf("uiMode", "keyboard", "keyboardHidden", "navigation") - named("activity", activity).getAttribute("android:configChanges").split("|").toSet()

    @Test
    fun `Preview stays open when dark mode switches`() = assertEquals(emptyList<String>(), rebuiltFor(".PreviewActivity"))

    @Test
    fun `Notes keep their place when dark mode switches`() = assertEquals(emptyList<String>(), rebuiltFor(".NotesActivity"))

    // Android puts a rebuilt screen's old switches back after onStart, as if they were tapped: these follow the saved setting instead
    @Test
    fun `a rebuilt screen never flips a saved setting back`() {
        for (layout in listOf("activity_main", "activity_settings")) {
            val switches = DocumentBuilderFactory.newInstance().newDocumentBuilder().parse(File("src/main/res/layout/$layout.xml"))
                .getElementsByTagName("com.telescope.LookSwitch")
            val restored = (0 until switches.length).map { switches.item(it) as Element }
                .filter { it.getAttribute("android:saveEnabled") != "false" }.map { it.getAttribute("android:id") }
            assertEquals(emptyList<String>(), restored, layout)
        }
    }
}
