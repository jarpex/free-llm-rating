use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

const STATS_JSON: &str = r#"{"models":[{"id":"test/model","name":"Test Model","top_scores":{"general":1.0,"reasoning":0.0,"coding":0.0,"agents":0.0}}],"total":1}"#;

struct MockServer {
    base: String,
    _handle: thread::JoinHandle<()>,
}

impl MockServer {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 8192];
                let Ok(n) = stream.read(&mut buf) else {
                    continue;
                };
                if n == 0 {
                    continue;
                }
                let request = String::from_utf8_lossy(&buf);
                let raw_path = request.split_whitespace().nth(1).unwrap_or("/");
                let path = raw_path.split('?').next().unwrap_or(raw_path);
                let (status, body) = if path.contains("/index") {
                    (200, "{}".to_string())
                } else if path.contains("stats") {
                    (200, STATS_JSON.to_string())
                } else if path.contains("kilo") {
                    (
                        200,
                        r#"{"data":[{"id":"test/model","name":"Test Model"}]}"#.to_string(),
                    )
                } else {
                    (200, "{}".to_string())
                };
                let response = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        Self {
            base,
            _handle: handle,
        }
    }
}

struct TestEnv {
    root: PathBuf,
    config_dir: PathBuf,
    cache_dir: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = format!(
            "{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(format!("free-llm-rating-cli-{id}"));
        let config_dir = root.join("config");
        let cache_dir = root.join("cache");
        fs::create_dir_all(&config_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        Self {
            root,
            config_dir,
            cache_dir,
        }
    }

    fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    fn write_config(&self, base: &str) {
        let contents = format!(
            "include_attribution = true\n\
             kilo_models_url = \"{base}/kilo/models\"\n\
             openrouter_models_url = \"{base}/openrouter/models\"\n\
             llm_stats_base_url = \"{base}/stats\"\n"
        );
        fs::write(self.config_path(), contents).unwrap();
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_free-llm-rating"));
        cmd.env("FREE_LLM_RATING_CONFIG_DIR", &self.config_dir)
            .env("FREE_LLM_RATING_CACHE_DIR", &self.cache_dir)
            .env("HOME", self.root.join("home"))
            .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
            .env("XDG_CACHE_HOME", self.root.join("xdg-cache"))
            .env_remove("FREE_LLM_RATING_SECRETS_PASSPHRASE")
            .env_remove("FREE_LLM_RATING_KILO_KEY")
            .env_remove("FREE_LLM_RATING_OPENROUTER_KEY")
            .env_remove("FREE_LLM_RATING_STATS_KEY")
            .env(
                "FREE_LLM_RATING_KEYRING_SERVICE",
                format!("free-llm-rating-cli-test-{}", self.root.display()),
            );
        cmd
    }

    fn command_with_keys(&self, kilo: &str, openrouter: &str, stats: &str) -> Command {
        let mut cmd = self.command();
        cmd.env("FREE_LLM_RATING_KILO_KEY", kilo)
            .env("FREE_LLM_RATING_OPENROUTER_KEY", openrouter)
            .env("FREE_LLM_RATING_STATS_KEY", stats);
        cmd
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn missing_stats_key_exits_2_for_quota_and_refresh() {
    let env = TestEnv::new();
    let mock = MockServer::new();
    env.write_config(&mock.base);

    for args in [["quota"], ["refresh"]] {
        let output = env.command().args(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?} should exit 2, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn malformed_config_exits_2() {
    let env = TestEnv::new();
    fs::write(env.config_path(), "not = [valid").unwrap();

    let output = env
        .command()
        .args(["list", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "malformed config should exit 2, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn daemon_status_exits_0() {
    let env = TestEnv::new();
    let mock = MockServer::new();
    env.write_config(&mock.base);

    let output = env
        .command_with_keys("kilo-test", "openrouter-test", "stats-test")
        .args(["daemon", "status"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "daemon status should exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn list_json_with_mock_returns_attribution() {
    let env = TestEnv::new();
    let mock = MockServer::new();
    env.write_config(&mock.base);

    let output = env
        .command_with_keys("kilo-test", "openrouter-test", "stats-test")
        .args(["list", "--format", "json", "--provider", "kilo"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "list should exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&stdout).expect("list output should be valid JSON");
    assert_eq!(
        json.get("attribution").and_then(serde_json::Value::as_str),
        Some("Data by LLM Stats")
    );
}

#[test]
fn quota_rate_limit_exits_4() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let _handle = thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buf = [0u8; 8192];
            let Ok(n) = stream.read(&mut buf) else {
                continue;
            };
            if n == 0 {
                continue;
            }
            let response = "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let env = TestEnv::new();
    env.write_config(&base);
    let output = env
        .command_with_keys("kilo-test", "openrouter-test", "stats-test")
        .args(["quota"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(4),
        "quota should exit 4 on 429, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn auth_status_warns_when_secrets_file_cannot_be_decrypted() {
    let env = TestEnv::new();
    let secrets_path = env.config_dir.join("secrets.enc");
    fs::write(
        &secrets_path,
        r#"{"v":2,"salt":"AAAAAAAAAAAAAAAAAAAAAA==","nonce":"AAAAAAAAAAAAAAAA","ciphertext":"AAAAAAAAAAAAAAAAAAAAAA=="}"#,
    )
    .unwrap();

    let output = env
        .command()
        .env("FREE_LLM_RATING_SECRETS_PASSPHRASE", "pw123")
        .args(["auth", "status"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("warning: failed to decrypt"),
        "expected decrypt warning in stderr, got: {stderr}"
    );
    assert!(
        stderr.contains("unsupported secrets.enc format version: 2"),
        "expected version error in stderr, got: {stderr}"
    );
}
