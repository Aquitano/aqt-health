package me.aquitano.health.infrastructure.database.tables

import org.jetbrains.exposed.v1.core.Table
import org.jetbrains.exposed.v1.core.dao.id.IntIdTable
import org.jetbrains.exposed.v1.javatime.timestampWithTimeZone

object RecordDetails : IntIdTable("record_details") {
    val sourceInstanceId = integer("source_instance_id").references(SourceInstancesTable.id)
    val ingestionRecordId = integer("ingestion_record_id").references(IngestionRecordsTable.id)
    val providerRecordId = text("provider_record_id")
    val recordType = text("record_type")
    val dataType = text("data_type")
    val startAt = timestampWithTimeZone("start_at")
    val endAt = timestampWithTimeZone("end_at").nullable()
}

object WorkoutExercises : Table("workout_exercises") {
    val workoutId = integer("workout_id")
    val title = text("title")
    val templateId = text("template_id").nullable()
}

object WorkoutSets : Table("workout_sets") {
    val workoutId = integer("workout_id")
    val sourceInstanceId = integer("source_instance_id")
    val startAt = timestampWithTimeZone("start_at")
    val title = text("title")
    val templateId = text("template_id").nullable()
    val reps = long("reps").nullable()
    val weightKg = double("weight_kg").nullable()
    val volumeKg = double("volume_kg").nullable()
}
