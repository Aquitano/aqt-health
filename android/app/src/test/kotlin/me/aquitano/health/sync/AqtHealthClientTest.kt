package me.aquitano.health.sync

import kotlinx.coroutines.test.runTest
import kotlinx.serialization.json.JsonObject
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AqtHealthClientTest {
    @Test
    fun `plain HTTP is accepted only for MagicDNS names`() {
        assertEquals("https://health.example.org/base", parseServerUrl("https://health.example.org/base/").toString())
        assertEquals("http://health.tail1234.ts.net:8080/", parseServerUrl("http://health.tail1234.ts.net:8080").toString())
        assertNull(parseServerUrl("http://health.example.org"))
        assertNull(parseServerUrl("http://100.101.102.103:8080"))
        assertNull(parseServerUrl("http://vps:8080"))
        assertNull(parseServerUrl("https://health.example.org/?key=1"))
    }

    @Test
    fun `uploads under the base path and never follow a redirect with the key`() =
        runTest {
            MockWebServer().use { server ->
                server.enqueue(MockResponse.Builder().code(302).addHeader("Location", "https://elsewhere.example/").build())
                server.start()
                val client = AqtHealthClient(server.url("/health/"), "secret")
                val batch = IngestionBatch(BatchHeader("health-connect:com.hevy", "batch-1", "2026-12-20T09:00:00.000Z", JsonObject(emptyMap())), listOf("{}"))

                val result = client.upload(batch)

                val request = server.takeRequest()
                assertEquals("/health/api/v2/ingestion/batches", request.url.encodedPath)
                assertEquals("Bearer secret", request.headers["Authorization"])
                assertEquals(UploadResult.Rejected(302, ""), result)
                assertEquals(1, server.requestCount)
            }
        }

    @Test
    fun `only the server's receipt counts as stored`() =
        runTest {
            MockWebServer().use { server ->
                server.enqueue(MockResponse.Builder().code(200).body("<html>Welcome to nginx</html>").build())
                server.enqueue(MockResponse.Builder().code(201).body("""{"batchId":7,"status":"processed","duplicateBatch":false}""").build())
                server.start()
                val client = AqtHealthClient(server.url("/"), "secret")
                val batch = IngestionBatch(BatchHeader("health-connect:com.hevy", "batch-1", "2026-12-20T09:00:00.000Z", JsonObject(emptyMap())), listOf("{}"))

                assertEquals(UploadResult.Rejected(200, "<html>Welcome to nginx</html>"), client.upload(batch))
                assertEquals(UploadResult.Stored, client.upload(batch))
            }
        }
}
