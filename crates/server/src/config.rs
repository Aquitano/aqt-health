use std::env;
use std::time::Duration;

use aqt_core::time::Zone;
use aqt_providers::OAuthSettings;
use aqt_storage::DatabaseSettings;
use sqlx::postgres::PgConnectOptions;
use tracing::Level;
use tracing::level_filters::LevelFilter;
use url::Url;

/// The server's settings. They hold secrets, so this type cannot be printed.
pub struct Config {
    pub port: u16,
    pub is_production: bool,
    pub database: DatabaseSettings,
    pub zone: Zone,
    pub owner_key: String,
    pub encryption_key: String,
    pub google: ProviderSettings,
    pub withings: ProviderSettings,
    pub hevy_url: String,
    pub hevy_key: String,
    /// Offer a provider that invents its data.
    pub has_demo: bool,
    pub heartbeat_url: Option<Url>,
    pub max_body_bytes: usize,
    /// Exit once nothing has run for this long.
    pub idle_exit_after: Option<Duration>,
    pub json_logs: bool,
    /// `None` turns the statement log off.
    pub sql_log_level: Option<Level>,
}

pub struct ProviderSettings {
    pub api_url: String,
    pub oauth: OAuthSettings,
}

/// Everything wrong with the environment.
#[derive(Debug, PartialEq, thiserror::Error)]
#[error("Invalid configuration:\n  {}", .0.join("\n  "))]
pub struct ConfigError(Vec<String>);

const MIN_SECRET_BYTES: usize = 32;
const OWNER_KEY: &str = "AQT_HEALTH_OWNER_KEY";
const ENCRYPTION_KEY: &str = "AQT_HEALTH_ENCRYPTION_KEY";
const PUBLIC_URL: &str = "AQT_HEALTH_PUBLIC_URL";

struct ProviderDefaults {
    /// In the path that the provider sends users back to.
    code: &'static str,
    prefix: &'static str,
    api_url: &'static str,
    token_url: &'static str,
    authorization_url: &'static str,
}

const GOOGLE: ProviderDefaults = ProviderDefaults {
    code: aqt_core::provider::GOOGLE_HEALTH,
    prefix: "AQT_HEALTH_GOOGLE",
    api_url: "https://health.googleapis.com",
    token_url: "https://oauth2.googleapis.com/token",
    authorization_url: "https://accounts.google.com/o/oauth2/v2/auth",
};
const WITHINGS: ProviderDefaults = ProviderDefaults {
    code: aqt_core::provider::WITHINGS,
    prefix: "AQT_HEALTH_WITHINGS",
    api_url: "https://wbsapi.withings.net",
    token_url: "https://wbsapi.withings.net/v2/oauth2",
    authorization_url: "https://account.withings.com/oauth2_user/authorize2",
};

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::read(&process_variable)
    }

    fn read(variable: &dyn Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut env = Environment { variable, problems: Vec::new() };
        let public_url = env.text(PUBLIC_URL, "http://localhost:8080");
        let config = Self {
            port: env.port(),
            is_production: env.parse("AQT_HEALTH_ENV", "local", "local or production", |name| match name {
                "local" => Some(false),
                "production" => Some(true),
                _ => None,
            }),
            database: DatabaseSettings {
                connection: env.parse(
                    "AQT_HEALTH_DATABASE_URL",
                    "postgres://aqt_health:aqt_health@localhost:5432/aqt_health",
                    "a URL such as postgres://user:password@host:5432/database",
                    |url| url.parse::<PgConnectOptions>().ok(),
                ),
                max_connections: env.parse(
                    "AQT_HEALTH_DATABASE_CONNECTIONS",
                    "4",
                    "a positive number",
                    |count| count.parse().ok().filter(|count| *count > 0),
                ),
                idle_in_transaction_timeout: Duration::from_secs(60),
            },
            zone: env
                .parse("AQT_HEALTH_TIMEZONE", "UTC", "a name such as Europe/Vienna", |name| {
                    Zone::parse(name).map(Some)
                })
                .unwrap_or(Zone::UTC),
            owner_key: env.text(OWNER_KEY, ""),
            encryption_key: env.text(ENCRYPTION_KEY, ""),
            google: env.provider(&GOOGLE, &public_url),
            withings: env.provider(&WITHINGS, &public_url),
            hevy_url: env.text("AQT_HEALTH_HEVY_API_URL", "https://api.hevyapp.com"),
            hevy_key: env.text("AQT_HEALTH_HEVY_API_KEY", ""),
            has_demo: env.parse("AQT_HEALTH_DEMO", "false", "true or false", |flag| flag.parse().ok()),
            heartbeat_url: env.parse("AQT_HEALTH_HEARTBEAT_URL", "", "an absolute URL", |url| match url {
                "" => Some(None),
                url => Url::parse(url).ok().filter(Url::has_host).map(Some),
            }),
            max_body_bytes: env.parse(
                "AQT_HEALTH_MAX_BODY_BYTES",
                "33554432",
                "a positive number",
                |bytes| bytes.parse().ok().filter(|bytes| *bytes > 0),
            ),
            idle_exit_after: env.parse(
                "AQT_HEALTH_IDLE_EXIT_MINUTES",
                "",
                "a number of at least 2, or empty to stay up",
                |minutes| match minutes {
                    "" => Some(None),
                    minutes => {
                        let minutes: u32 = minutes.parse().ok().filter(|minutes| *minutes >= 2)?;
                        Some(Some(Duration::from_secs(u64::from(minutes) * 60)))
                    }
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
        env.check(&config, &public_url);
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

    fn provider(&self, defaults: &ProviderDefaults, public_url: &str) -> ProviderSettings {
        let text = |name, default| self.text(&format!("{}_{name}", defaults.prefix), default);
        ProviderSettings {
            api_url: text("API_URL", defaults.api_url),
            oauth: OAuthSettings {
                client_id: text("CLIENT_ID", ""),
                client_secret: text("CLIENT_SECRET", ""),
                redirect_uri: format!(
                    "{}/connections/{}/callback",
                    public_url.trim_end_matches('/'),
                    defaults.code
                ),
                token_url: text("TOKEN_URL", defaults.token_url),
                authorization_url: text("AUTHORIZATION_URL", defaults.authorization_url),
            },
        }
    }

    fn problem(&mut self, name: &str, problem: &str) {
        self.problems.push(format!("{name} {problem}"));
    }

    fn check(&mut self, config: &Config, public_url: &str) {
        if !config.owner_key.is_empty() && !is_bearer_token(&config.owner_key) {
            self.problem(OWNER_KEY, "must consist of letters, digits and -._~+/ with optional trailing =");
        }
        let mut has_oauth = false;
        for (prefix, ProviderSettings { oauth, .. }) in
            [(GOOGLE.prefix, &config.google), (WITHINGS.prefix, &config.withings)]
        {
            let parts = [("CLIENT_ID", &oauth.client_id), ("CLIENT_SECRET", &oauth.client_secret)];
            if parts.iter().all(|(_, value)| value.is_empty()) {
                continue;
            }
            has_oauth = true;
            for (name, value) in parts {
                self.check_value(&format!("{prefix}_{name}"), value);
            }
        }
        if has_oauth {
            self.check_secret(ENCRYPTION_KEY, &config.encryption_key);
        }
        if config.is_production {
            self.check_secret(OWNER_KEY, &config.owner_key);
            if has_oauth && !public_url.starts_with("https://") {
                self.problem(PUBLIC_URL, "must start with https:// so that providers send users back to it");
            }
        }
    }

    fn check_value(&mut self, name: &str, value: &str) {
        if value.is_empty() {
            self.problem(name, "must be set");
        } else if value.starts_with("replace-with") {
            self.problem(name, "must not be the placeholder of the example");
        }
    }

    fn check_secret(&mut self, name: &str, value: &str) {
        self.check_value(name, value);
        if !value.is_empty() && value.len() < MIN_SECRET_BYTES {
            self.problem(name, &format!("must be at least {MIN_SECRET_BYTES} bytes long"));
        }
    }
}

fn is_bearer_token(value: &str) -> bool {
    let token = value.trim_end_matches('=');
    !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || "-._~+/".contains(c))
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

    #[test]
    fn starts_locally_without_any_variable() {
        let config =
            read(&[("AQT_HEALTH_IDLE_EXIT_MINUTES", "")]).unwrap_or_else(|problems| panic!("{problems:?}"));
        assert_eq!(config.port, 8080);
        assert_eq!(config.database.connection.get_host(), "localhost");
        assert_eq!(config.idle_exit_after, None);
    }

    #[test]
    fn reports_every_problem_by_its_variable() {
        let problems = read(&[
            ("PORT", "http"),
            ("AQT_HEALTH_ENV", "production"),
            ("AQT_HEALTH_IDLE_EXIT_MINUTES", "1"),
            ("AQT_HEALTH_OWNER_KEY", "with space"),
            ("AQT_HEALTH_TIMEZONE", "Mars"),
            ("AQT_HEALTH_WITHINGS_CLIENT_ID", "id"),
        ])
        .err()
        .expect("invalid");
        assert_eq!(
            problems,
            [
                "PORT must be a port number",
                "AQT_HEALTH_TIMEZONE must be a name such as Europe/Vienna",
                "AQT_HEALTH_IDLE_EXIT_MINUTES must be a number of at least 2, or empty to stay up",
                "AQT_HEALTH_OWNER_KEY must consist of letters, digits and -._~+/ with optional trailing =",
                "AQT_HEALTH_WITHINGS_CLIENT_SECRET must be set",
                "AQT_HEALTH_ENCRYPTION_KEY must be set",
                "AQT_HEALTH_OWNER_KEY must be at least 32 bytes long",
                "AQT_HEALTH_PUBLIC_URL must start with https:// so that providers send users back to it",
            ]
        );
    }

    #[test]
    fn providers_send_users_back_to_the_public_url() {
        let config = read(&[
            ("AQT_HEALTH_ENV", "production"),
            ("AQT_HEALTH_OWNER_KEY", SECRET),
            ("AQT_HEALTH_ENCRYPTION_KEY", SECRET),
            ("AQT_HEALTH_PUBLIC_URL", "https://health.aqt.dev/"),
            ("AQT_HEALTH_WITHINGS_CLIENT_ID", "id"),
            ("AQT_HEALTH_WITHINGS_CLIENT_SECRET", "secret"),
        ])
        .unwrap_or_else(|problems| panic!("{problems:?}"));
        assert_eq!(
            config.withings.oauth.redirect_uri,
            "https://health.aqt.dev/connections/withings/callback"
        );
    }
}
