package me.aquitano.health.sync

private const val PREFIX = "aqt-health:"

/** Reads the QR code of `aqt-health connect`, which is `aqt-health:<server>#<key>`. `pairing.ts` in the CLI writes it. */
fun parsePairingCode(text: String): ServerSettings? {
    if (!text.startsWith(PREFIX)) return null
    val url = parseServerUrl(text.removePrefix(PREFIX).substringBefore('#')) ?: return null
    val apiKey = text.substringAfter('#', missingDelimiterValue = "")
    return if (apiKey.isBlank()) null else ServerSettings("$url", apiKey)
}
