package com.telescope

// The first-run setup card's rules, kept free of Android types so they're JVM-tested.
object SetupSteps {
    // Quicker than this, nobody read a question and answered it
    private const val UNSEEN_MS = 700L

    // After a second "Don't allow" Android answers no at once without showing its question, and only the app's settings page can grant it
    fun needsSettings(granted: Boolean, showRationale: Boolean, answeredInMs: Long): Boolean =
        !granted && !showRationale && answeredInMs < UNSEEN_MS

    // The step whose button is the filled one: the first not done yet, or -1 when all are.
    fun current(done: List<Boolean>): Int = done.indexOfFirst { !it }
}
