plugins {
    alias(libs.plugins.kotlin.jvm)
    alias(libs.plugins.ktor)
    alias(libs.plugins.kotlin.serialization)
    alias(libs.plugins.ktlint)
}

group = "me.aquitano"
version = "0.0.1"

application {
    mainClass = "me.aquitano.health.api.ApplicationKt"
}

kotlin {
    jvmToolchain(25)
}

ktor {
    openApi {
        enabled = true
        codeInferenceEnabled = true
        onlyCommented = false
    }
}

dependencies {
    implementation("io.ktor:ktor-client-cio")
    implementation("io.ktor:ktor-client-content-negotiation")
    implementation("io.ktor:ktor-client-core")
    implementation("io.ktor:ktor-client-logging")
    implementation("io.ktor:ktor-server-auth")
    implementation("io.ktor:ktor-server-body-limit")
    implementation("io.ktor:ktor-server-call-id")
    implementation("io.ktor:ktor-server-call-logging")
    implementation("io.ktor:ktor-server-core")
    implementation("io.ktor:ktor-server-content-negotiation")
    implementation("io.ktor:ktor-server-metrics-micrometer")
    implementation("io.ktor:ktor-server-netty")
    implementation("io.ktor:ktor-server-routing-openapi")
    implementation("io.ktor:ktor-openapi-schema")
    implementation("io.ktor:ktor-server-status-pages")
    implementation("io.ktor:ktor-server-swagger")
    implementation("io.ktor:ktor-serialization-kotlinx-json")
    implementation("io.ktor:ktor-server-config-yaml")
    implementation(libs.koin.ktor)
    implementation(libs.koin.logger.slf4j)

    implementation(libs.logback.classic)
    implementation(libs.logstash.logback.encoder)
    implementation(libs.kotlin.logging.jvm)
    implementation(platform(libs.opentelemetry.instrumentation.bom))
    implementation(libs.opentelemetry.sdk.autoconfigure)
    implementation(libs.opentelemetry.exporter.otlp)
    implementation(libs.opentelemetry.logback.appender)
    implementation(libs.opentelemetry.micrometer)

    implementation(libs.exposed.core)
    implementation(libs.exposed.java.time)
    implementation(libs.exposed.jdbc)
    implementation(libs.postgresql)
    implementation(libs.hikari)
    implementation(libs.flyway.core)
    implementation(libs.flyway.database.postgresql)

    implementation(libs.google.cloud.health)

    testImplementation("io.ktor:ktor-server-test-host")
    testImplementation("io.ktor:ktor-client-mock")
    testImplementation(kotlin("test-junit"))
    testImplementation(libs.testcontainers.postgresql)
    testImplementation(libs.konsist)
    testCompileOnly(libs.konsist.kotlin.compiler)
}

ktlint {
    version.set(libs.versions.ktlint)
}

// The Ktor plugin defaults shadowJar to DuplicatesStrategy.EXCLUDE, which drops
// duplicate service files before the merge transformer sees them; Flyway then
// registers only half its plugins and NPEs on the first connection.
tasks.shadowJar {
    filesMatching("META-INF/services/**") {
        duplicatesStrategy = DuplicatesStrategy.INCLUDE
    }
    mergeServiceFiles()
}

tasks.withType<Test>().configureEach {
    jvmArgs("-XX:TieredStopAtLevel=1")
    // Gradle skips a test task whose inputs did not change. Classes, resources and dependencies are
    // tracked already. A change to the build or CI setup has to run everything too.
    inputs
        .files(
            fileTree(".github/workflows"),
            fileTree("gradle"),
            "build.gradle.kts",
            "settings.gradle.kts",
            "gradle.properties",
            "mise.toml",
        ).withPropertyName("buildSetup")
        .withPathSensitivity(PathSensitivity.RELATIVE)
}

tasks.test {
    description = "Runs fast unit tests that do not require PostgreSQL."
    // ArchitectureTest reads the sources from disk.
    inputs
        .dir("src/main/kotlin")
        .withPropertyName("productionSources")
        .withPathSensitivity(PathSensitivity.RELATIVE)
    useJUnit {
        excludeCategories("me.aquitano.health.test.PostgresIntegration")
    }
}

tasks.register<Test>("integrationTest") {
    description = "Runs PostgreSQL-backed integration tests."
    group = LifecycleBasePlugin.VERIFICATION_GROUP
    testClassesDirs =
        sourceSets.test
            .get()
            .output.classesDirs
    classpath = sourceSets.test.get().runtimeClasspath
    shouldRunAfter(tasks.test)
    maxParallelForks = Runtime.getRuntime().availableProcessors().coerceAtMost(4)
    listOf("JDBC_URL", "DB_USER", "DB_PASSWORD").forEach {
        val name = "AQT_HEALTH_TEST_$it"
        inputs.property(name, providers.environmentVariable(name)).optional(true)
    }
    useJUnit {
        includeCategories("me.aquitano.health.test.PostgresIntegration")
    }
}

tasks.check {
    dependsOn(tasks.named("integrationTest"))
}
