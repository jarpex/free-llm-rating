use crate::config::{AppPaths, Config};
use crate::output::OutputFormat;
use crate::secrets::{redact_text, ResolvedSecret};
use crate::{handle_list, ListOptions, ProviderFilter};
use clap::Subcommand;
#[cfg(any(target_os = "linux", test))]
use std::path::Path;

#[derive(Subcommand)]
pub enum DaemonAction {
    Install,
    Uninstall,
    Status,
    Run,
}

#[cfg(any(target_os = "linux", test))]
fn escape_systemd_arg(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
}

#[cfg(any(target_os = "linux", test))]
fn format_systemd_service(exe: &Path, cache_dir: &Path) -> String {
    let exe_escaped = escape_systemd_arg(&exe.to_string_lossy());
    let cache_dir = if cache_dir.is_absolute() {
        cache_dir.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(cache_dir))
            .unwrap_or_else(|_| cache_dir.to_path_buf())
    };
    let cache_escaped = escape_systemd_arg(&cache_dir.to_string_lossy());
    format!(
        "[Unit]\nDescription=free-llm-rating catalog refresh\n\n[Service]\nType=oneshot\nExecStart=\"{exe_escaped}\" list --format json\nNoNewPrivileges=true\nPrivateTmp=true\nProtectSystem=strict\nReadWritePaths=\"{cache_escaped}\"\n"
    )
}

pub(crate) async fn handle_daemon(
    action: DaemonAction,
    paths: &AppPaths,
    cfg: &Config,
    kilo_sec: &Option<ResolvedSecret>,
    or_sec: &Option<ResolvedSecret>,
    stats_sec: &Option<ResolvedSecret>,
) -> u8 {
    match action {
        DaemonAction::Run => {
            let secret_vals: Vec<&str> = [kilo_sec.as_ref(), or_sec.as_ref(), stats_sec.as_ref()]
                .into_iter()
                .flatten()
                .map(|s| s.value.as_str())
                .collect();
            let options = ListOptions {
                provider: ProviderFilter::All,
                category: &cfg.default_category,
                format: OutputFormat::Json,
                refresh: false,
                strict_zero_price: false,
                matched_only: false,
                limit: None,
                kilo_key: kilo_sec.as_ref().map(|s| s.value.as_str()),
                or_key: or_sec.as_ref().map(|s| s.value.as_str()),
                stats_key: stats_sec.as_ref().map(|s| s.value.as_str()),
            };
            match handle_list(paths, cfg, options).await {
                Ok(()) => 0,
                Err((c, msg)) => {
                    eprintln!("error: {}", redact_text(&msg, &secret_vals));
                    c
                }
            }
        }
        DaemonAction::Install => {
            #[cfg(target_os = "linux")]
            {
                let exe = std::env::current_exe().unwrap_or_else(|_| "free-llm-rating".into());
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
                let unit_dir = std::path::PathBuf::from(home).join(".config/systemd/user");
                if let Err(e) = std::fs::create_dir_all(&unit_dir) {
                    eprintln!("error: {e}");
                    return 3;
                }
                let service = format_systemd_service(&exe, &paths.cache_dir);
                let timer = "[Unit]\nDescription=Run free-llm-rating every 6 hours\n\n[Timer]\nOnBootSec=5m\nOnUnitActiveSec=6h\nRandomizedDelaySec=15m\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n";
                if let Err(e) = std::fs::write(unit_dir.join("free-llm-rating.service"), service)
                    .and_then(|_| std::fs::write(unit_dir.join("free-llm-rating.timer"), timer))
                {
                    eprintln!("error: {e}");
                    return 3;
                }
                println!("Wrote systemd user units to {}", unit_dir.display());
                println!("Enable with: systemctl --user daemon-reload && systemctl --user enable --now free-llm-rating.timer");
                0
            }
            #[cfg(not(target_os = "linux"))]
            {
                println!("systemd user units are Linux-only.");
                println!(
                    "macOS: create a launchd plist running `free-llm-rating list --format json` every 6h."
                );
                println!("Windows: schedule a Task Scheduler job running `free-llm-rating.exe list --format json` every 6h.");
                0
            }
        }
        DaemonAction::Uninstall => {
            #[cfg(target_os = "linux")]
            {
                let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
                let unit_dir = std::path::PathBuf::from(home).join(".config/systemd/user");
                let _ = std::fs::remove_file(unit_dir.join("free-llm-rating.service"));
                let _ = std::fs::remove_file(unit_dir.join("free-llm-rating.timer"));
                println!("Removed systemd user units from {}", unit_dir.display());
                0
            }
            #[cfg(not(target_os = "linux"))]
            {
                println!(
                    "Remove the scheduled job from launchd (macOS) or Task Scheduler (Windows)."
                );
                0
            }
        }
        DaemonAction::Status => {
            println!("Daemon uses scheduled runs of `free-llm-rating list --format json` (catalogs every 6h, ratings are cached for 30d). Run `free-llm-rating refresh` to force a full catalog/index refresh.");
            #[cfg(target_os = "linux")]
            println!("Check with: systemctl --user status free-llm-rating.timer");
            #[cfg(target_os = "windows")]
            println!("Check with: schtasks /Query /TN free-llm-rating");
            #[cfg(target_os = "macos")]
            println!("Check with: launchctl list | grep free-llm-rating");
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_systemd_service_uses_cache_dir_and_escapes() {
        let exe = Path::new("/opt/free%llm/bin/free-llm-rating");
        let cache_dir = std::env::temp_dir().join("free-llm-rating cache % dir");
        let unit = format_systemd_service(exe, &cache_dir);
        let expected_cache = escape_systemd_arg(&cache_dir.to_string_lossy());
        assert!(
            unit.contains("ExecStart=\"/opt/free%%llm/bin/free-llm-rating\" list --format json\n")
        );
        assert!(unit.contains(&format!("ReadWritePaths=\"{expected_cache}\"\n")));
        assert!(!unit.contains("%h/.cache/free-llm-rating"));
    }
}
