package com.telescope

// A computer with an older Telescope asked who this phone is. It can't use the phone until it's updated, so the main screen
// says so for as long as it keeps asking (every few seconds).
class OldComputerNotice(private val clock: () -> Long = IntervalClock::nowMs) {
    @Volatile private var name: String = ""
    @Volatile private var at: Long? = null

    // name is null when it asked over USB, where nothing says which computer it is
    fun asked(name: String?) {
        this.name = name.orEmpty()
        at = clock()
    }

    // The computer's name ("" when unknown) while it still asks, else null
    fun current(): String? {
        val last = at ?: return null
        return if (clock() - last <= SHOW_MS) name else null
    }

    companion object {
        const val SHOW_MS = 120_000L
    }
}
