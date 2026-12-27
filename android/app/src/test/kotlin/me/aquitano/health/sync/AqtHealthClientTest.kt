package me.aquitano.health.sync

import kotlinx.coroutines.test.runTest
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AqtHealthClientTest {
    private val push = Push("com.hevy", listOf("{}"))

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

                val result = client.upload(push)

                val request = server.takeRequest()
                assertEquals("/health/records", request.url.encodedPath)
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
                server.enqueue(MockResponse.Builder().code(200).body("""{"added":1,"removed":0,"rejected":[]}""").build())
                server.start()
                val client = AqtHealthClient(server.url("/"), "secret")

                assertEquals(UploadResult.Rejected(200, "<html>Welcome to nginx</html>"), client.upload(push))
                assertEquals(UploadResult.Stored(), client.upload(push))
            }
        }

    @Test
    fun `reports the records the server left out and why it refused a request`() =
        runTest {
            MockWebServer().use { server ->
                val receipt = """{"added":3,"removed":0,"rejected":[{"key":"weight:abc","reason":"weight is outside of its range in kg"}]}"""
                val refusal =
                    """{"error":{"code":"invalid_request","message":"The request is invalid","requestId":"7",""" +
                        """"details":[{"field":"source","code":"unsupported_value","message":"is a provider that the server syncs itself"}]}}"""
                server.enqueue(MockResponse.Builder().code(200).body(receipt).build())
                server.enqueue(MockResponse.Builder().code(400).body(refusal).build())
                server.start()
                val client = AqtHealthClient(server.url("/"), "secret")

                assertEquals(UploadResult.Stored(listOf("weight:abc: weight is outside of its range in kg")), client.upload(push))
                val refused = client.upload(push) as UploadResult.Rejected
                assertEquals("The request is invalid. source is a provider that the server syncs itself", refused.summary)
            }
        }

    @Test
    fun `a check tells a working key from a wrong one and from another server`() =
        runTest {
            MockWebServer().use { server ->
                val invalidBody = """{"error":{"code":"invalid_request","message":"The request is invalid","requestId":"7","details":[]}}"""
                val unknownKey = """{"error":{"code":"unauthorized","message":"The API key is not valid","requestId":"8"}}"""
                server.enqueue(MockResponse.Builder().code(400).body(invalidBody).build())
                server.enqueue(MockResponse.Builder().code(401).body(unknownKey).build())
                server.enqueue(MockResponse.Builder().code(400).body("<html>nginx</html>").build())
                server.start()
                val client = AqtHealthClient(server.url("/"), "secret")

                assertNull(client.problem())
                assertEquals("The server does not know this key. Make a new code.", client.problem())
                assertEquals("${server.hostName} does not answer like an AQT Health server (HTTP 400).", client.problem())
            }
        }
}
