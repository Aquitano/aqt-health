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
    fun `only HTTPS URLs are accepted`() {
        assertEquals("https://health.example.org/base", parseServerUrl("https://health.example.org/base/").toString())
        assertNull(parseServerUrl("http://health.tail1234.ts.net:8080"))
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
                assertEquals(UploadResult.Stored(), client.upload(batch))
            }
        }

    @Test
    fun `asks the server to skip invalid records and reports the ones it left out`() =
        runTest {
            MockWebServer().use { server ->
                val receipt =
                    """{"batchId":7,"status":"processed","duplicateBatch":false,"rejectedRecords":[{"index":21,"providerRecordId":"steps:abc:metric",""" +
                        """"details":[{"field":"records[21].startAt","code":"invalid_range","message":"must be before endAt"}]}]}"""
                server.enqueue(MockResponse.Builder().code(201).body(receipt).build())
                server.start()
                val client = AqtHealthClient(server.url("/"), "secret")
                val batch = IngestionBatch(BatchHeader("health-connect:com.fitbit", "batch-1", "2026-12-20T09:00:00.000Z", JsonObject(emptyMap())), listOf("{}"))

                val result = client.upload(batch)

                assertEquals("true", server.takeRequest().url.queryParameter("skipInvalidRecords"))
                assertEquals(UploadResult.Stored(listOf("steps:abc:metric, records[21].startAt must be before endAt")), result)
            }
        }

    @Test
    fun `a refusal names the fields the server rejected`() =
        runTest {
            MockWebServer().use { server ->
                val body =
                    """{"error":{"code":"validation_failed","message":"Request validation failed",""" +
                        """"details":[{"field":"records[0].steps","code":"out_of_range","message":"must be greater than 0"}]}}"""
                server.enqueue(MockResponse.Builder().code(400).body(body).build())
                server.start()
                val client = AqtHealthClient(server.url("/"), "secret")
                val batch = IngestionBatch(BatchHeader("health-connect:com.fitbit", "batch-1", "2026-12-20T09:00:00.000Z", JsonObject(emptyMap())), listOf("{}"))

                val result = client.upload(batch) as UploadResult.Rejected

                assertEquals("Request validation failed. records[0].steps must be greater than 0", result.summary)
            }
        }
}
