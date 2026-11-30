use anyhow::{Context, Result};
use directories::BaseDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// On-disk config at ~/.config/web-cli/config.json. Every field is optional;
/// env vars override file values at read time.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exa_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firecrawl_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brave_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perplexity_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jina_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_api_key: Option<String>,

    #[serde(default)]
    pub defaults: Defaults,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Defaults {
    /// Default provider for `web answer`: "exa" or "perplexity".
    #[serde(default = "default_answer_provider")]
    pub answer_provider: String,
    /// Perplexity Sonar model used when answer_provider = perplexity.
    #[serde(default = "default_perplexity_model")]
    pub perplexity_model: String,
    /// Number of results returned by `web search` by default.
    #[serde(default = "default_search_results")]
    pub search_results: usize,
    /// Char threshold above which fetch/crawl output is saved to a file
    /// instead of printed to stdout.
    #[serde(default = "default_save_threshold")]
    pub save_threshold: usize,
    /// Backbone for `web fetch`: "jina" (default).
    #[serde(default = "default_fetch_backbone")]
    pub fetch_backbone: String,
    /// Backbone for `web crawl`: "firecrawl" (default).
    #[serde(default = "default_crawl_backbone")]
    pub crawl_backbone: String,
    /// Default language hint (BCP-47 code, e.g. "en", "de") for `web answer`,
    /// forwarded to providers where supported. Unset means no hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_lang: Option<String>,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            answer_provider: default_answer_provider(),
            perplexity_model: default_perplexity_model(),
            search_results: default_search_results(),
            save_threshold: default_save_threshold(),
            fetch_backbone: default_fetch_backbone(),
            crawl_backbone: default_crawl_backbone(),
            answer_lang: None,
        }
    }
}

fn default_answer_provider() -> String {
    "exa".to_string()
}
fn default_perplexity_model() -> String {
    "sonar".to_string()
}
fn default_search_results() -> usize {
    8
}
fn default_save_threshold() -> usize {
    30_000
}
fn default_fetch_backbone() -> String {
    "jina".to_string()
}
fn default_crawl_backbone() -> String {
    "firecrawl".to_string()
}

impl Config {
    /// Path to the config file. Honours $XDG_CONFIG_HOME, else ~/.config
    /// (not the macOS "Application Support" dir, to match the rest of this
    /// user's tooling).
    pub fn path() -> Result<PathBuf> {
        let config_home = match std::env::var_os("XDG_CONFIG_HOME") {
            Some(v) if !v.is_empty() => PathBuf::from(v),
            _ => {
                let base = BaseDirs::new().context("Could not determine home directory")?;
                base.home_dir().join(".config")
            }
        };
        Ok(config_home.join("web-cli").join("config.json"))
    }

    /// Load config from disk (empty default if the file does not exist),
    /// then layer env-var overrides on top.
    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        let mut cfg: Config = if path.exists() {
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("Failed to read config at {}", path.display()))?;
            serde_json::from_str(&raw)
                .with_context(|| format!("Failed to parse config at {}", path.display()))?
        } else {
            Config::default()
        };

        cfg.apply_env(|name| std::env::var(name).ok());
        Ok(cfg)
    }

    /// Env vars take precedence over file values; an empty value is ignored.
    /// `var` reads one variable, so tests can pass a fake environment.
    fn apply_env(&mut self, var: impl Fn(&str) -> Option<String>) {
        for (name, slot) in [
            ("EXA_API_KEY", &mut self.exa_api_key),
            ("FIRECRAWL_API_KEY", &mut self.firecrawl_api_key),
            ("BRAVE_API_KEY", &mut self.brave_api_key),
            ("PERPLEXITY_API_KEY", &mut self.perplexity_api_key),
            ("JINA_API_KEY", &mut self.jina_api_key),
            ("PARALLEL_API_KEY", &mut self.parallel_api_key),
        ] {
            if let Some(v) = var(name).filter(|v| !v.is_empty()) {
                *slot = Some(v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_key_reads_from_file() {
        let cfg: Config = serde_json::from_str(r#"{"parallelApiKey": "file-key"}"#).unwrap();
        assert_eq!(cfg.parallel_api_key.as_deref(), Some("file-key"));
    }

    #[test]
    fn parallel_env_overrides_file_and_empty_env_does_not() {
        let mut cfg: Config = serde_json::from_str(r#"{"parallelApiKey": "file-key"}"#).unwrap();
        cfg.apply_env(|name| (name == "PARALLEL_API_KEY").then(String::new));
        assert_eq!(cfg.parallel_api_key.as_deref(), Some("file-key"));
        cfg.apply_env(|name| (name == "PARALLEL_API_KEY").then(|| "env-key".to_string()));
        assert_eq!(cfg.parallel_api_key.as_deref(), Some("env-key"));
    }

    #[test]
    fn other_env_keys_still_override() {
        let mut cfg = Config::default();
        cfg.apply_env(|name| (name == "EXA_API_KEY").then(|| "exa".to_string()));
        assert_eq!(cfg.exa_api_key.as_deref(), Some("exa"));
        assert_eq!(cfg.parallel_api_key, None);
    }
}
