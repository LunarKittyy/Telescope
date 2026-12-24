package com.telescope

import android.content.Context
import android.os.Build
import android.provider.Settings
import kotlinx.serialization.Serializable
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.json.Json
import java.security.MessageDigest
import java.util.UUID

// One desktop this phone has paired with. Each gets its own bearer token, so removing one leaves the others working.
@Serializable
data class PairedComputer(
    // This phone's own name for the pairing, which its photos and the running stream go by
    val id: String,
    val name: String,
    val token: String,
    val pairedAtMs: Long,
    val addresses: List<PairingCandidate> = emptyList(),
    val desktopVersion: String? = null,
    // The id the computer sent, which is only its word. Null in pairings from before 5.5.0, which have it as their id
    val sentId: String? = null,
) {
    val computerId: String get() = sentId ?: id
}

// What a computer says when it pairs: its id, the new token's hash and, from one that was paired before, the proof of that
data class PairClaim(val computerId: String, val tokenSha256: String, val proof: String = "")

// The paired-computer list as a value; Android-free so it's unit-testable on the JVM.
class PairedComputerList(val computers: List<PairedComputer> = emptyList()) {

    // The pairing the claiming computer already has here, when its proof shows it holds that pairing's token. An offer taken twice
    // brings that very token
    fun provenBy(claim: PairClaim, phoneId: String, certSha256: String): PairedComputer? = computers.find {
        it.computerId == claim.computerId && (PairCode.same(PairCode.tokenHash(it.token), claim.tokenSha256) ||
            PairCode.same(samePairingProof(it.token, phoneId, certSha256, claim.computerId, claim.tokenSha256), claim.proof))
    }

    // Pairs a computer. Its pairing from before is replaced and keeps its id, any other stays as it is next to the new one
    fun withPaired(computer: PairedComputer, before: PairedComputer?): PairedComputerList =
        withAdded(computer.copy(id = before?.id ?: computer.id, sentId = computer.computerId))

    // An entry takes the place of the one with its id, whose token stops working
    fun withAdded(computer: PairedComputer): PairedComputerList =
        PairedComputerList(computers.filter { it.id != computer.id && it.token != computer.token } + computer)

    fun without(id: String): PairedComputerList = PairedComputerList(computers.filter { it.id != id })

    // The order the Manage screen lists them in
    val newestFirst: List<PairedComputer> get() = computers.sortedByDescending { it.pairedAtMs }

    // Remove all only once there are two to remove
    val offersRemoveAll: Boolean get() = computers.size >= 2

    // Constant-time per comparison, and every entry is compared so timing doesn't reveal which one matched.
    fun matchToken(provided: String?): PairedComputer? {
        if (provided.isNullOrEmpty()) return null
        val given = provided.toByteArray(Charsets.UTF_8)
        var match: PairedComputer? = null
        for (c in computers) {
            if (MessageDigest.isEqual(c.token.toByteArray(Charsets.UTF_8), given)) match = c
        }
        return match
    }

    fun encode(): String = Json.encodeToString(ListSerializer(PairedComputer.serializer()), computers)

    companion object {
        private val json = Json { ignoreUnknownKeys = true }

        // Malformed storage means no pairings rather than a crash; the user just pairs again.
        fun decode(raw: String?): PairedComputerList = try {
            if (raw.isNullOrBlank()) PairedComputerList()
            else PairedComputerList(json.decodeFromString(ListSerializer(PairedComputer.serializer()), raw))
        } catch (_: Exception) {
            PairedComputerList()
        }
    }
}

// Persisted pairings plus this phone's stable identity. Both live in the "telescope_pairing" prefs file,
// which backup_rules.xml / data_extraction_rules.xml keep out of backups and device transfer: the tokens
// are credentials, and a restored phone should get a fresh id rather than impersonate the old one.
object PairedComputers {
    private const val PREFS = "telescope_pairing"
    private const val KEY_COMPUTERS = "computers"
    private const val KEY_REMOVED = "removed"
    private const val KEY_PHONE_ID = "phone_id"
    // LEGACY MIGRATION PATH: remove with the line in list() once the next stable release has been out a while.
    // Single-token storage from pairing protocol v2. Dropped on first read: v3 pairings carry a
    // computer id/name, so the old token can't be carried over and the phone is paired again once.
    private const val KEY_LEGACY_TOKEN = "active_token"

    @Volatile private var cache: PairedComputerList? = null
    private val listeners = mutableSetOf<() -> Unit>()
    // Computers that answered since this app process started; the stored version is only trusted for these
    private val heardThisRun = mutableSetOf<String>()

    @Synchronized fun heardThisRun(id: String): Boolean = id in heardThisRun

    @Synchronized
    fun list(context: Context): PairedComputerList {
        cache?.let { return it }
        val prefs = prefs(context)
        // LEGACY MIGRATION PATH
        if (prefs.contains(KEY_LEGACY_TOKEN)) prefs.edit().remove(KEY_LEGACY_TOKEN).apply()
        return PairedComputerList.decode(prefs.getString(KEY_COMPUTERS, null)).also { cache = it }
    }

    fun tokens(context: Context): List<String> = list(context).computers.map { it.token }

    fun add(context: Context, claim: PairClaim, token: String, name: String, addresses: List<PairingCandidate>) {
        val certSha256 = PhoneTls.identity(context).fingerprint
        synchronized(this) {
            val before = list(context).provenBy(claim, phoneId(context), certSha256)
            val computer = PairedComputer(id = UUID.randomUUID().toString(), name = name, token = token, pairedAtMs = System.currentTimeMillis(),
                addresses = addresses, sentId = claim.computerId)
            setRemoved(context, removed(context) - claim.computerId)
            update(context) { it.withPaired(computer, before) }
        }
    }

    fun remove(context: Context, id: String) = update(context) { it.without(id) }

    /** Removed by the person on this phone: such a computer doesn't pair by itself again. */
    @Synchronized
    fun removeByHand(context: Context, ids: List<String>) {
        setRemoved(context, removed(context) + list(context).computers.filter { it.id in ids }.map { it.computerId })
        update(context) { list -> ids.fold(list) { left, id -> left.without(id) } }
    }

    fun removed(context: Context): Set<String> = prefs(context).getStringSet(KEY_REMOVED, null).orEmpty()

    private fun setRemoved(context: Context, ids: Set<String>) = prefs(context).edit().putStringSet(KEY_REMOVED, ids).apply()

    fun authenticatedContact(context: Context, computer: PairedComputer, headers: Map<String, String>, address: String?) {
        val addresses = headers["x-telescope-addresses"].orEmpty().split(',') + listOfNotNull(address)
        contact(context, computer, headers["x-telescope-version"]?.take(64) ?: "", addresses)
    }

    internal fun presenceContact(context: Context, update: PresenceContact) =
        contact(context, update.computer, update.version, listOf(update.address) + update.addresses)

    private fun contact(context: Context, computer: PairedComputer, version: String, addresses: List<String>) {
        val first = synchronized(this) { heardThisRun.add(computer.id) }
        val before = list(context)
        updateContact(context, computer, version, addresses)
        if (first && list(context).computers == before.computers) synchronized(this) { listeners.toList() }.forEach { it() }
    }

    private fun updateContact(context: Context, computer: PairedComputer, version: String, addresses: List<String>) = update(context) { list ->
        PairedComputerList(list.computers.map { current ->
            if (current.id != computer.id || current.token != computer.token) current
            else current.copy(desktopVersion = version, addresses = mergeComputerAddresses(addresses, current.addresses))
        })
    }

    @Synchronized
    private fun update(context: Context, change: (PairedComputerList) -> PairedComputerList) {
        val before = list(context)
        val next = change(before)
        if (next.computers == before.computers) return
        prefs(context).edit().putString(KEY_COMPUTERS, next.encode()).apply()
        cache = next
        KeptPhotos.removed(context, before, next)
        listeners.toList().forEach { it() }
    }

    // MainActivity redraws its list when a pairing arrives or is revoked from the desktop.
    @Synchronized fun addListener(listener: () -> Unit) { listeners += listener }
    @Synchronized fun removeListener(listener: () -> Unit) { listeners -= listener }

    @Synchronized
    fun phoneId(context: Context): String {
        val prefs = prefs(context)
        prefs.getString(KEY_PHONE_ID, null)?.let { return it }
        val id = UUID.randomUUID().toString()
        prefs.edit().putString(KEY_PHONE_ID, id).apply()
        return id
    }

    // A phone that was paired and has a new certificate gets a new id with it: computers keep the old one's under the old id
    @Synchronized
    fun newIdentity(context: Context) {
        if (list(context).computers.isNotEmpty()) prefs(context).edit().remove(KEY_PHONE_ID).apply()
    }

    // The name the user gave the phone in Android settings ("Pixel 8 Pro"), else the model.
    fun phoneName(context: Context): String =
        Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
            ?.takeIf { it.isNotBlank() } ?: Build.MODEL

    // Whether everything here is in the file by now; what the full storage refused before is written again
    fun save(context: Context): Boolean = prefs(context).edit().commit()

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
}

// Existing adapter kinds remain useful when HTTPS only supplies literal addresses.
internal fun mergeComputerAddresses(incoming: List<String>, previous: List<PairingCandidate>): List<PairingCandidate> =
    boundedPresenceAddresses(incoming + previous.map { it.ip }).map { ip ->
        previous.firstOrNull { it.ip == ip } ?: PairingCandidate(ip, "", presenceKind(ip))
    }
