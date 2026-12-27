package me.aquitano.health.sync

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PairingTest {
    @Test
    fun `reads the code of the CLI and nothing else`() {
        assertEquals(
            ServerSettings("https://health.tailnet.ts.net:8443/", "aqt_ingest_a-b_c"),
            parsePairingCode("aqt-health:https://health.tailnet.ts.net:8443/#aqt_ingest_a-b_c"),
        )
        assertNull(parsePairingCode("https://health.tailnet.ts.net:8443/#aqt_ingest_a"))
        assertNull(parsePairingCode("aqt-health:http://health.tailnet.ts.net/#aqt_ingest_a"))
        assertNull(parsePairingCode("aqt-health:https://health.tailnet.ts.net/"))
        assertNull(parsePairingCode("aqt-health:https://health.tailnet.ts.net/#"))
        assertNull(parsePairingCode("aqt-health:https://health.tailnet.ts.net/#aqt_ingest_a\nb"))
    }
}
