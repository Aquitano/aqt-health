package me.aquitano.health.sync

private const val PREFIX = "aqt-health:"

/** Reads the QR code of `aqt-health connect`, which is `aqt-health:<server>#<key>`. `pairing.ts` in the CLI writes it. */
fun parsePairingCode(text: String): ServerSettings? {
    if (!text.startsWith(PREFIX)) return null
    val url = parseServerUrl(text.removePrefix(PREFIX).substringBefore('#')) ?: return null
    val apiKey = text.substringAfter('#', missingDelimiterValue = "")
    return if (isKey(apiKey)) ServerSettings("$url", apiKey) else null
}

/** A key travels in a header, and OkHttp throws when that holds anything else. */
fun isKey(text: String) = text.isNotEmpty() && text.all { it in '!'..'~' }
