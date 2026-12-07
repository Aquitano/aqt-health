package me.aquitano.health.infrastructure.logging

import ch.qos.logback.classic.LoggerContext
import ch.qos.logback.classic.joran.JoranConfigurator
import ch.qos.logback.core.OutputStreamAppender
import ch.qos.logback.core.status.Status
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import net.logstash.logback.argument.StructuredArguments.kv
import org.slf4j.Logger
import org.slf4j.MDC
import java.io.ByteArrayOutputStream
import kotlin.test.AfterTest
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse

class LogbackConfigTest {
    // A private context keeps the production logback.xml in JSON mode away from the global one other tests log through.
    private val context =
        LoggerContext().apply {
            mdcAdapter = MDC.getMDCAdapter()
            putProperty("AQT_HEALTH_LOG_FORMAT", "json")
            JoranConfigurator().also { it.context = this }.doConfigure(LogbackConfigTest::class.java.getResource("/logback.xml"))
        }

    @AfterTest
    fun stopContext() = context.stop()

    @Test
    fun `json config loads without warnings`() {
        val problems =
            context.statusManager.copyOfStatusList
                .filter { it.effectiveLevel >= Status.WARN }
                .map { it.message }
                // logback.xml defines both console appenders; AQT_HEALTH_LOG_FORMAT references one and logback skips the other.
                .filterNot { it == "Appender named [text] not referenced. Skipping further processing." }
        assertEquals(emptyList(), problems)
    }

    @Test
    fun `json logs mask secret mdc values and structured arguments`() {
        val output = ByteArrayOutputStream()
        (context.getLogger(Logger.ROOT_LOGGER_NAME).getAppender("json") as OutputStreamAppender<*>).outputStream = output

        MDC.putCloseable("accessToken", "mdc-$SECRET").use {
            context.getLogger("test").info("provider_connected", kv("refreshToken", "argument-$SECRET"))
        }

        val line = output.toString()
        assertFalse(SECRET in line, line)
        val event = Json.parseToJsonElement(line).jsonObject
        assertEquals("****", event.getValue("accessToken").jsonPrimitive.content)
        assertEquals("****", event.getValue("refreshToken").jsonPrimitive.content)
    }

    private companion object {
        const val SECRET = "s3cr3t-value"
    }
}
