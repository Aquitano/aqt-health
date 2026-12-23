use std::env;
use std::net::IpAddr;
use std::time::Duration;

use aqt_providers::OAuthSettings;
use aqt_storage::DatabaseSettings;
use sqlx::postgres::PgConnectOptions;
use tracing::Level;
use tracing::level_filters::LevelFilter;
use url::{Host, Url};

/// The server's settings. They hold secrets, so this type cannot be printed.
pub struct Config {
    pub port: u16,
    pub is_production: bool,
    pub database: DatabaseSettings,
    pub bootstrap_client_name: String,
    pub bootstrap_api_key: String,
    pub google: OAuthSettings,
    pub withings: OAuthSettings,
    pub hevy_api_key: String,
    pub max_body_bytes: usize,
    /// Exit once nothing has run for this long.
    pub idle_exit_after: Option<Duration>,
    pub json_logs: bool,
    /// `None` turns the statement log off.
    pub sql_log_level: Option<Level>,
}

/// Everything wrong with the environment.
#[derive(Debug, PartialEq, thiserror::Error)]
#[error("Invalid configuration:\n  {}", .0.join("\n  "))]
pub struct ConfigError(Vec<String>);

const DEFAULT_CREDENTIAL: &str = "aqt_health";
const DEFAULT_CLIENT_NAME: &str = "local-admin";
const MIN_SECRET_BYTES: usize = 32;

const GOOGLE: OAuthDefaults = OAuthDefaults {
    prefix: "AQT_HEALTH_GOOGLE",
    redirect_uri: "http://localhost:8080/api/v2/providers/google-health/oauth/callback",
    api_base_url: "https://health.googleapis.com",
    token_url: "https://oauth2.googleapis.com/token",
    authorization_url: "https://accounts.google.com/o/oauth2/v2/auth",
};
const WITHINGS: OAuthDefaults = OAuthDefaults {
    prefix: "AQT_HEALTH_WITHINGS",
    redirect_uri: "http://localhost:8080/api/v2/providers/withings/oauth/callback",
    api_base_url: "https://wbsapi.withings.net",
    token_url: "https://wbsapi.withings.net/v2/oauth2",
    authorization_url: "https://account.withings.com/oauth2_user/authorize2",
};

struct OAuthDefaults {
    prefix: &'static str,
    redirect_uri: &'static str,
    api_base_url: &'static str,
    token_url: &'static str,
    authorization_url: &'static str,
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::read(&process_variable)
    }

    fn read(variable: &dyn Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut env = Environment { variable, problems: Vec::new() };
        let connection = env.parse(
            "AQT_HEALTH_JDBC_URL",
            "jdbc:postgresql://localhost:5432/aqt_health",
            "a PostgreSQL URL",
            |url| url.trim_start_matches("jdbc:").parse::<PgConnectOptions>().ok(),
        );
        let config = Self {
            port: env.port(),
            is_production: env.parse("AQT_HEALTH_ENV", "local", "local or production", |name| {
                match name.to_ascii_lowercase().as_str() {
                    "local" => Some(false),
                    "production" | "prod" => Some(true),
                    _ => None,
                }
            }),
            database: DatabaseSettings {
                connection: connection
                    .username(&env.text("AQT_HEALTH_DB_USER", DEFAULT_CREDENTIAL))
                    .password(&env.text("AQT_HEALTH_DB_PASSWORD", DEFAULT_CREDENTIAL)),
                max_connections: env
                    .parse("AQT_HEALTH_DB_MAX_POOL_SIZE", "10", "a positive number", positive)
                    .try_into()
                    .unwrap_or(u32::MAX),
                idle_in_transaction_timeout: env.parse(
                    "AQT_HEALTH_DB_IDLE_IN_TRANSACTION_TIMEOUT",
                    "1m",
                    "a duration such as 30s or 2m",
                    |value| {
                        duration(value)
                            .filter(|timeout| (1..=i32::MAX as u128).contains(&timeout.as_millis()))
                    },
                ),
            },
            bootstrap_client_name: env.text("AQT_HEALTH_BOOTSTRAP_CLIENT_NAME", DEFAULT_CLIENT_NAME),
            bootstrap_api_key: env.text("AQT_HEALTH_BOOTSTRAP_API_KEY", ""),
            google: env.oauth(&GOOGLE),
            withings: env.oauth(&WITHINGS),
            hevy_api_key: env.text("AQT_HEALTH_HEVY_API_KEY", ""),
            max_body_bytes: env.parse(
                "AQT_HEALTH_INGESTION_MAX_BODY_BYTES",
                "33554432",
                "a positive number",
                positive,
            ),
            idle_exit_after: env.parse(
                "AQT_HEALTH_IDLE_EXIT_AFTER",
                "never",
                "a duration of at least 2m, such as 10m, or empty to stay up",
                |value| match value {
                    "never" => Some(None),
                    value => duration(value).filter(|after| *after >= Duration::from_secs(120)).map(Some),
                },
            ),
            json_logs: env.parse("AQT_HEALTH_LOG_FORMAT", "text", "text or json", |format| match format {
                "text" => Some(false),
                "json" => Some(true),
                _ => None,
            }),
            sql_log_level: env.parse(
                "AQT_HEALTH_SQL_LOG_LEVEL",
                "info",
                "off, error, warn, info, debug or trace",
                |level| level.parse().ok().map(LevelFilter::into_level),
            ),
        };
        env.check(&config);
        env.finish(config)
    }
}

/// The port alone, for a command that needs no other setting.
pub fn port_from_env() -> Result<u16, ConfigError> {
    let mut env = Environment { variable: &process_variable, problems: Vec::new() };
    let port = env.port();
    env.finish(port)
}

fn process_variable(name: &str) -> Option<String> {
    env::var(name).ok()
}

/// Reads variables and notes everything wrong with them, so that one start shows every problem.
struct Environment<'a> {
    variable: &'a dyn Fn(&str) -> Option<String>,
    problems: Vec<String>,
}

impl Environment<'_> {
    /// Reads a variable. A blank one counts as unset.
    fn text(&self, name: &str, default: &str) -> String {
        let value = (self.variable)(name).unwrap_or_default();
        let value = value.trim();
        if value.is_empty() { default.to_owned() } else { value.to_owned() }
    }

    /// The default of `T` stands in for a value that cannot be parsed. Its problem fails the start anyway.
    fn parse<T: Default>(
        &mut self,
        name: &str,
        default: &str,
        expected: &str,
        parse: impl FnOnce(&str) -> Option<T>,
    ) -> T {
        parse(&self.text(name, default)).unwrap_or_else(|| {
            self.problem(name, &format!("must be {expected}"));
            T::default()
        })
    }

    fn port(&mut self) -> u16 {
        self.parse("PORT", "8080", "a port number", |port| port.parse().ok())
    }

    fn finish<T>(self, settings: T) -> Result<T, ConfigError> {
        if self.problems.is_empty() { Ok(settings) } else { Err(ConfigError(self.problems)) }
    }

    fn oauth(&self, defaults: &OAuthDefaults) -> OAuthSettings {
        let text = |name, default| self.text(&format!("{}_{name}", defaults.prefix), default);
        OAuthSettings {
            client_id: text("CLIENT_ID", ""),
            client_secret: text("CLIENT_SECRET", ""),
            redirect_uri: text("REDIRECT_URI", defaults.redirect_uri),
            token_encryption_key: text("TOKEN_ENCRYPTION_KEY", ""),
            api_base_url: text("API_BASE_URL", defaults.api_base_url),
            token_url: text("OAUTH_TOKEN_URL", defaults.token_url),
            authorization_url: text("OAUTH_AUTH_URL", defaults.authorization_url),
        }
    }

    fn problem(&mut self, name: &str, problem: &str) {
        self.problems.push(format!("{name} {problem}"));
    }

    fn check(&mut self, config: &Config) {
        const API_KEY: &str = "AQT_HEALTH_BOOTSTRAP_API_KEY";
        if !config.bootstrap_api_key.is_empty() && !is_bearer_token(&config.bootstrap_api_key) {
            self.problem(API_KEY, "must consist of letters, digits and -._~+/ with optional trailing =");
        }
        let providers = [(GOOGLE.prefix, &config.google), (WITHINGS.prefix, &config.withings)];
        if !config.is_production {
            // A provider someone started to set up fails here and not at its first token.
            for (prefix, settings) in providers {
                if !settings.client_id.is_empty() || !settings.client_secret.is_empty() {
                    self.check_secret(
                        &format!("{prefix}_TOKEN_ENCRYPTION_KEY"),
                        &settings.token_encryption_key,
                    );
                }
            }
            return;
        }
        self.check_secret(API_KEY, &config.bootstrap_api_key);
        self.check_value("AQT_HEALTH_BOOTSTRAP_CLIENT_NAME", &config.bootstrap_client_name);
        if config.bootstrap_client_name == DEFAULT_CLIENT_NAME {
            self.problem("AQT_HEALTH_BOOTSTRAP_CLIENT_NAME", "must not be the local default in production");
        }
        self.check_database();
        for (prefix, settings) in providers {
            self.check_provider(prefix, settings);
        }
        if !config.hevy_api_key.is_empty() {
            self.check_value("AQT_HEALTH_HEVY_API_KEY", &config.hevy_api_key);
        }
    }

    fn check_database(&mut self) {
        let url = self.text("AQT_HEALTH_JDBC_URL", "jdbc:postgresql://localhost");
        self.check_value("AQT_HEALTH_JDBC_URL", &url);
        let host = Url::parse(url.trim_start_matches("jdbc:")).ok();
        if host.as_ref().and_then(Url::host).is_none_or(|host| is_local(&host)) {
            self.problem("AQT_HEALTH_JDBC_URL", "must not point at localhost in production");
        }
        for name in ["AQT_HEALTH_DB_USER", "AQT_HEALTH_DB_PASSWORD"] {
            let value = self.text(name, DEFAULT_CREDENTIAL);
            self.check_value(name, &value);
            if value == DEFAULT_CREDENTIAL {
                self.problem(name, "must not be the compose default in production");
            }
        }
    }

    fn check_provider(&mut self, prefix: &str, settings: &OAuthSettings) {
        let name = |name| format!("{prefix}_{name}");
        self.check_value(&name("CLIENT_ID"), &settings.client_id);
        self.check_value(&name("CLIENT_SECRET"), &settings.client_secret);
        self.check_secret(&name("TOKEN_ENCRYPTION_KEY"), &settings.token_encryption_key);
        self.check_https(&name("API_BASE_URL"), &settings.api_base_url);
        self.check_https(&name("OAUTH_TOKEN_URL"), &settings.token_url);
        self.check_https(&name("OAUTH_AUTH_URL"), &settings.authorization_url);
        let redirect_uri = name("REDIRECT_URI");
        if self.check_https(&redirect_uri, &settings.redirect_uri).is_some_and(|url| is_private(&url)) {
            self.problem(&redirect_uri, "must be a public URL in production");
        }
    }

    fn check_value(&mut self, name: &str, value: &str) {
        const PLACEHOLDERS: [&str; 7] =
            ["replace-with", "placeholder", "changeme", "change-me", "example.", "example-", "local-dev"];
        let value = value.to_lowercase();
        if value.is_empty() {
            self.problem(name, "must be set");
        } else if PLACEHOLDERS.iter().any(|placeholder| value.contains(placeholder)) {
            self.problem(name, "must not be a placeholder");
        }
    }

    fn check_secret(&mut self, name: &str, value: &str) {
        self.check_value(name, value);
        if value.len() < MIN_SECRET_BYTES {
            self.problem(name, &format!("must be at least {MIN_SECRET_BYTES} bytes long"));
        }
    }

    fn check_https(&mut self, name: &str, value: &str) -> Option<Url> {
        self.check_value(name, value);
        let url = Url::parse(value).ok().filter(|url| url.scheme() == "https" && url.has_host());
        if url.is_none() {
            self.problem(name, "must be an absolute HTTPS URL");
        }
        url
    }
}

fn positive(value: &str) -> Option<usize> {
    value.parse().ok().filter(|number| *number > 0)
}

fn duration(value: &str) -> Option<Duration> {
    humantime::parse_duration(value).ok()
}

fn is_bearer_token(value: &str) -> bool {
    let token = value.trim_end_matches('=');
    !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || "-._~+/".contains(c))
}

fn is_local(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => {
            let is_loopback = name.parse::<IpAddr>().is_ok_and(|address| address.is_loopback());
            is_loopback || *name == "localhost" || name.ends_with(".localhost")
        }
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

fn is_private(url: &Url) -> bool {
    url.host().is_none_or(|host| {
        is_local(&host)
            || matches!(host, Host::Ipv4(address) if address.is_private() || address.is_link_local())
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";

    fn read(variables: &[(&str, &str)]) -> Result<Config, Vec<String>> {
        let variables: HashMap<_, _> = variables.iter().copied().collect();
        Config::read(&|name| variables.get(name).map(ToString::to_string))
            .map_err(|ConfigError(problems)| problems)
    }

    fn production() -> Vec<(&'static str, &'static str)> {
        vec![
            ("AQT_HEALTH_ENV", "production"),
            ("AQT_HEALTH_JDBC_URL", "jdbc:postgresql://postgres:5432/health"),
            ("AQT_HEALTH_DB_USER", "health"),
            ("AQT_HEALTH_DB_PASSWORD", "a-password"),
            ("AQT_HEALTH_BOOTSTRAP_CLIENT_NAME", "admin"),
            ("AQT_HEALTH_BOOTSTRAP_API_KEY", SECRET),
            ("AQT_HEALTH_GOOGLE_CLIENT_ID", "google"),
            ("AQT_HEALTH_GOOGLE_CLIENT_SECRET", "secret"),
            ("AQT_HEALTH_GOOGLE_TOKEN_ENCRYPTION_KEY", SECRET),
            ("AQT_HEALTH_GOOGLE_REDIRECT_URI", "https://health.aqt.dev/google"),
            ("AQT_HEALTH_WITHINGS_CLIENT_ID", "withings"),
            ("AQT_HEALTH_WITHINGS_CLIENT_SECRET", "secret"),
            ("AQT_HEALTH_WITHINGS_TOKEN_ENCRYPTION_KEY", SECRET),
            ("AQT_HEALTH_WITHINGS_REDIRECT_URI", "https://health.aqt.dev/withings"),
        ]
    }

    #[test]
    fn starts_locally_without_any_variable() {
        let config =
            read(&[("AQT_HEALTH_IDLE_EXIT_AFTER", "")]).unwrap_or_else(|problems| panic!("{problems:?}"));
        assert_eq!(config.port, 8080);
        assert_eq!(config.database.connection.get_host(), "localhost");
        assert_eq!(config.idle_exit_after, None);
    }

    #[test]
    fn reports_every_problem_by_its_variable() {
        let problems = read(&[
            ("PORT", "http"),
            ("AQT_HEALTH_IDLE_EXIT_AFTER", "1m"),
            ("AQT_HEALTH_BOOTSTRAP_API_KEY", "with space"),
            ("AQT_HEALTH_SQL_LOG_LEVEL", "loud"),
            ("AQT_HEALTH_WITHINGS_CLIENT_ID", "id"),
        ])
        .err()
        .expect("invalid");
        assert_eq!(
            problems,
            [
                "PORT must be a port number",
                "AQT_HEALTH_IDLE_EXIT_AFTER must be a duration of at least 2m, such as 10m, or empty to stay up",
                "AQT_HEALTH_SQL_LOG_LEVEL must be off, error, warn, info, debug or trace",
                "AQT_HEALTH_BOOTSTRAP_API_KEY must consist of letters, digits and -._~+/ with optional trailing =",
                "AQT_HEALTH_WITHINGS_TOKEN_ENCRYPTION_KEY must be set",
                "AQT_HEALTH_WITHINGS_TOKEN_ENCRYPTION_KEY must be at least 32 bytes long",
            ]
        );
    }

    #[test]
    fn production_refuses_local_and_placeholder_values() {
        assert!(read(&production()).is_ok());
        for (name, value) in [
            ("AQT_HEALTH_JDBC_URL", "jdbc:postgresql://127.0.0.1:5432/health"),
            ("AQT_HEALTH_DB_PASSWORD", "aqt_health"),
            ("AQT_HEALTH_BOOTSTRAP_CLIENT_NAME", "local-admin"),
            ("AQT_HEALTH_BOOTSTRAP_API_KEY", "replace-with-32-byte-minimum-production-api-key"),
            ("AQT_HEALTH_GOOGLE_REDIRECT_URI", "https://192.168.1.4/google"),
            ("AQT_HEALTH_GOOGLE_API_BASE_URL", "http://health.googleapis.com"),
            ("AQT_HEALTH_WITHINGS_CLIENT_SECRET", ""),
        ] {
            let mut variables = production();
            variables.push((name, value));
            let problems = read(&variables).err().unwrap_or_default();
            assert!(problems.iter().any(|problem| problem.starts_with(name)), "{name}={value}: {problems:?}");
        }
    }
}
