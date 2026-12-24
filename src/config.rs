use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_kilo_url")]
    pub kilo_models_url: String,
    #[serde(default = "default_openrouter_url")]
    pub openrouter_models_url: String,
    #[serde(default = "default_llm_stats_base")]
    pub llm_stats_base_url: String,
    #[serde(default = "default_category")]
    pub default_category: String,
    #[serde(default = "default_catalog_ttl_hours")]
    pub catalog_ttl_hours: u64,
    #[serde(default = "default_stats_ttl_hours")]
    pub stats_ttl_hours: u64,
    #[serde(default = "default_index_ttl_hours")]
    pub index_ttl_hours: u64,
    #[serde(default = "default_true")]
    pub include_attribution: bool,
}

fn default_kilo_url() -> String {
    "https://ai-gateway.kilo.ai/api/v1/models".to_string()
}
fn default_openrouter_url() -> String {
    "https://openrouter.ai/api/v1/models".to_string()
}
fn default_llm_stats_base() -> String {
    "https://api.llm-stats.com/stats/v1".to_string()
}
fn default_category() -> String {
    "general".to_string()
}
fn default_catalog_ttl_hours() -> u64 {
    6
}
fn default_stats_ttl_hours() -> u64 {
    720
}
fn default_index_ttl_hours() -> u64 {
    720
}
fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            kilo_models_url: default_kilo_url(),
            openrouter_models_url: default_openrouter_url(),
            llm_stats_base_url: default_llm_stats_base(),
            default_category: default_category(),
            catalog_ttl_hours: default_catalog_ttl_hours(),
            stats_ttl_hours: default_stats_ttl_hours(),
            index_ttl_hours: default_index_ttl_hours(),
            include_attribution: true,
        }
    }
}

pub struct AppPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Self {
        Self::resolve_with(
            std::env::var_os("FREE_LLM_RATING_CONFIG_DIR"),
            std::env::var_os("FREE_LLM_RATING_CACHE_DIR"),
        )
    }

    fn resolve_with(
        config_dir_env: Option<std::ffi::OsString>,
        cache_dir_env: Option<std::ffi::OsString>,
    ) -> Self {
        if let Some(config_dir) = config_dir_env {
            let config_dir = PathBuf::from(config_dir);
            let cache_dir = cache_dir_env
                .map(PathBuf::from)
                .unwrap_or_else(|| config_dir.join("cache"));
            return Self {
                config_dir,
                cache_dir,
            };
        }
        if let Some(proj) = ProjectDirs::from("", "", "free-llm-rating") {
            Self {
                config_dir: proj.config_dir().to_path_buf(),
                cache_dir: proj.cache_dir().to_path_buf(),
            }
        } else {
            let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            Self {
                config_dir: base.join(".config"),
                cache_dir: base.join(".cache"),
            }
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn db_file(&self) -> PathBuf {
        self.cache_dir.join("state.sqlite")
    }

    pub fn secrets_file(&self) -> PathBuf {
        self.config_dir.join("secrets.enc")
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(&self.cache_dir)?;
        Ok(())
    }
}

pub fn load_config(paths: &AppPaths) -> Result<Config, String> {
    let path = paths.config_file();
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    toml::from_str(&raw).map_err(|e| format!("invalid config {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn paths_with(config_dir: std::path::PathBuf) -> AppPaths {
        let cache_dir = config_dir.join("cache");
        AppPaths {
            config_dir,
            cache_dir,
        }
    }

    #[test]
    fn test_load_config_missing_file_uses_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-cfg-missing-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let paths = paths_with(dir.clone());
        let cfg = load_config(&paths).unwrap();
        assert_eq!(cfg.default_category, "general");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_config_malformed_returns_error() {
        let dir =
            std::env::temp_dir().join(format!("free-llm-rating-cfg-bad-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let paths = paths_with(dir.clone());
        fs::write(paths.config_file(), "not = [valid").unwrap();
        assert!(load_config(&paths).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_config_partial_uses_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-cfg-partial-{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let paths = paths_with(dir.clone());
        fs::write(paths.config_file(), "default_category = \"code\"\n").unwrap();
        let cfg = load_config(&paths).unwrap();
        assert_eq!(cfg.default_category, "code");
        assert_eq!(cfg.catalog_ttl_hours, 6);
        assert_eq!(cfg.stats_ttl_hours, 720);
        assert_eq!(cfg.index_ttl_hours, 720);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_load_config_index_ttl_override() {
        let dir =
            std::env::temp_dir().join(format!("free-llm-rating-cfg-index-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let paths = paths_with(dir.clone());
        fs::write(paths.config_file(), "index_ttl_hours = 12\n").unwrap();
        let cfg = load_config(&paths).unwrap();
        assert_eq!(cfg.index_ttl_hours, 12);
        assert_eq!(cfg.stats_ttl_hours, 720);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_app_paths_resolve_uses_cache_dir_env() {
        let dir =
            std::env::temp_dir().join(format!("free-llm-rating-cfg-paths-{}", std::process::id()));
        let config_dir = dir.join("config");
        let cache_dir = dir.join("cache");

        let paths = AppPaths::resolve_with(
            Some(config_dir.clone().into_os_string()),
            Some(cache_dir.clone().into_os_string()),
        );
        assert_eq!(paths.config_dir, config_dir);
        assert_eq!(paths.cache_dir, cache_dir);

        let paths_default_cache =
            AppPaths::resolve_with(Some(config_dir.clone().into_os_string()), None);
        assert_eq!(paths_default_cache.config_dir, config_dir);
        assert_eq!(paths_default_cache.cache_dir, config_dir.join("cache"));
    }
}
