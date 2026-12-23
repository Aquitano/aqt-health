use aqt_core::record::RecordType;
use aqt_core::time::utc_day;
use chrono::NaiveDate;
use sqlx::PgConnection;

use super::{ScalarTouch, scalars};

/// Deletes the projections of one UTC day, so that it can be rebuilt from the event log. Rows belong to
/// the day they start in, which is also how replay selects records. Derived rows go with them.
///
/// Returns the removed scalar samples. Pass them to [`super::refresh_canonical`] in the same transaction.
pub async fn wipe(
    db: &mut PgConnection,
    date: NaiveDate,
    record_types: &[RecordType],
) -> Result<Vec<ScalarTouch>, sqlx::Error> {
    let (start, end) = utc_day(date);
    let mut touched = Vec::new();
    for record_type in record_types {
        match record_type {
            RecordType::DataPoint => {
                touched.extend(scalars::wipe_series(db, (start, end)).await?);
                sqlx::query!(
                    "DELETE FROM record_details WHERE record_type = 'data_point' AND start_at >= $1 AND start_at < $2",
                    start,
                    end
                )
                .execute(&mut *db)
                .await?;
            }
            RecordType::Workout => {
                sqlx::query!(
                    "DELETE FROM record_details WHERE record_type = 'workout' AND start_at >= $1 AND start_at < $2",
                    start,
                    end
                )
                .execute(&mut *db)
                .await?;
            }
            RecordType::StepInterval => {
                sqlx::query!("DELETE FROM step_samples WHERE start_at >= $1 AND start_at < $2", start, end)
                    .execute(&mut *db)
                    .await?;
            }
            RecordType::SleepSession => {
                sqlx::query!("DELETE FROM sleep_sessions WHERE start_at >= $1 AND start_at < $2", start, end)
                    .execute(&mut *db)
                    .await?;
            }
            RecordType::SleepSummary => {
                sqlx::query!(
                    "DELETE FROM sleep_summaries WHERE start_at >= $1 AND start_at < $2",
                    start,
                    end
                )
                .execute(&mut *db)
                .await?;
            }
            RecordType::ActivitySummary => {
                sqlx::query!("DELETE FROM activity_summaries WHERE date = $1", date)
                    .execute(&mut *db)
                    .await?;
            }
            RecordType::DailyMetric => {
                sqlx::query!("DELETE FROM daily_metric_values WHERE date = $1", date)
                    .execute(&mut *db)
                    .await?;
            }
            RecordType::BloodPressure => {
                sqlx::query!(
                    "DELETE FROM blood_pressure_measurements WHERE measured_at >= $1 AND measured_at < $2",
                    start,
                    end
                )
                .execute(&mut *db)
                .await?;
            }
            RecordType::Scalar => touched.extend(scalars::wipe(db, (start, end)).await?),
        }
    }
    Ok(touched)
}
