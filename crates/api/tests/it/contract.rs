use axum::http::StatusCode;
use serde_json::Value;
use sqlx::PgPool;

use crate::support::Server;

/// The CLI builds its commands from the document, so a parameter in it has to work.
#[sqlx::test(migrator = "aqt_storage::MIGRATOR")]
async fn every_documented_query_parameter_is_accepted(pool: PgPool) {
    let server = Server::new(pool).await;
    let document = serde_json::to_value(aqt_api::document()).expect("a document");
    let mut tried = 0;
    for (path, methods) in document["paths"].as_object().expect("paths") {
        let Some(parameters) = methods["get"]["parameters"].as_array() else { continue };
        let is_read = methods["get"]["tags"][0] == "Read" || path.starts_with("/api/v2/admin/ingestion");
        let parameters: Vec<&Value> =
            parameters.iter().filter(|parameter| parameter["in"] == "query").collect();
        if !is_read || parameters.is_empty() {
            continue;
        }
        let path = path.replace("{metricType}", "weight").replace("{id}", "1");
        let required: String = parameters
            .iter()
            .filter(|parameter| parameter["required"] == true)
            .map(|p| example(&path, p))
            .collect();
        for parameter in parameters.iter().filter(|parameter| parameter["name"] != "cursor") {
            assert!(
                parameter["description"].as_str().is_some_and(|text| !text.is_empty()),
                "{path} {parameter}"
            );
            let query = if parameter["required"] == true { String::new() } else { example(&path, parameter) };
            let mut uri = format!("{path}?{required}{query}");
            if path.ends_with("/daily") && !uri.contains("ate=") {
                uri.push_str("date=2026-04-19");
            }
            let answer = server.get(&uri).await;
            let is_missing = answer.status == StatusCode::NOT_FOUND && path.contains("/batches/");
            assert!(answer.status == StatusCode::OK || is_missing, "{uri}: {}", answer.body);
            tried += 1;
        }
    }
    assert!(tried > 100, "only {tried} parameters were tried");
}

fn example(path: &str, parameter: &Value) -> String {
    let name = parameter["name"].as_str().expect("a name");
    let schema = &parameter["schema"];
    let value = match name {
        "metricTypes" if path.ends_with("/daily-metrics") => "resting_heart_rate",
        "metricTypes" => "weight,body_fat",
        "modules" => "steps,sleep",
        _ if schema["type"] == "boolean" => "true",
        _ => [&schema["examples"][0], &schema["enum"][0]].into_iter().find_map(Value::as_str).unwrap_or("7"),
    };
    format!("{name}={value}&")
}
