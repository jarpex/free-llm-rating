use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use argon2::Argon2;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use clap::ValueEnum;
use keyring::Entry;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;
use zeroize::{Zeroize, Zeroizing};

const KEYRING_SERVICE: &str = "free-llm-rating";
const ENCRYPTED_FORMAT_VERSION: u8 = 1;
const AES_GCM_NONCE_LEN: usize = 12;

fn keyring_service() -> String {
    std::env::var("FREE_LLM_RATING_KEYRING_SERVICE").unwrap_or_else(|_| KEYRING_SERVICE.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecretProvider {
    Kilo,
    Openrouter,
    #[value(alias = "stats")]
    LlmStats,
}

impl SecretProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kilo => "kilo",
            Self::Openrouter => "openrouter",
            Self::LlmStats => "llm-stats",
        }
    }

    pub fn env_var(self) -> &'static str {
        match self {
            Self::Kilo => "FREE_LLM_RATING_KILO_KEY",
            Self::Openrouter => "FREE_LLM_RATING_OPENROUTER_KEY",
            Self::LlmStats => "FREE_LLM_RATING_STATS_KEY",
        }
    }

    pub fn all() -> [Self; 3] {
        [Self::Kilo, Self::Openrouter, Self::LlmStats]
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SecretSource {
    CliFlag,
    EnvVar,
    Keyring,
    EncryptedFile,
}

impl SecretSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CliFlag => "cli-flag",
            Self::EnvVar => "env",
            Self::Keyring => "keyring",
            Self::EncryptedFile => "secrets.enc",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedSecret {
    /// Kept as a plain `String` (not `Zeroizing<String>`) so the secret cache can
    /// clone it out of `ZeroizingSecretMap`; the `Drop` impl zeroizes this clone
    /// when the resolved value goes out of scope.
    pub value: String,
    pub source: SecretSource,
}

impl Drop for ResolvedSecret {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

pub fn mask_secret(val: &str) -> String {
    let chars: Vec<char> = val.chars().collect();
    if chars.len() <= 8 {
        return "***".to_string();
    }
    let prefix: String = chars.iter().take(3).collect();
    let suffix: String = chars.iter().skip(chars.len() - 4).collect();
    format!("{prefix}...{suffix}")
}

pub fn redact_text(input: &str, secrets: &[&str]) -> String {
    let mut out = input.to_string();
    for s in secrets {
        if !s.is_empty() {
            out = out.replace(s, "[REDACTED]");
        }
    }
    out
}

pub fn harden_file(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("chmod 0600 {}: {e}", path.display()))
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME")
            .map_err(|_| "USERNAME is not set; cannot build an icacls ACL".to_string())?;
        let output = Command::new("icacls")
            .arg(path)
            .args(["/inheritance:r", "/grant:r", &format!("{user}:F")])
            .output()
            .map_err(|e| format!("run icacls for {}: {e}", path.display()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "icacls failed for {} ({}): {}",
                path.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

struct TempCleanup(Option<PathBuf>);

impl Drop for TempCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

struct ZeroizingSecretMap(BTreeMap<String, String>);

impl ZeroizingSecretMap {
    fn new(map: BTreeMap<String, String>) -> Self {
        Self(map)
    }

    fn as_map(&self) -> &BTreeMap<String, String> {
        &self.0
    }

    fn get(&self, key: &str) -> Option<&String> {
        self.0.get(key)
    }

    fn remove(&mut self, key: &str) -> bool {
        match self.0.remove(key) {
            Some(mut value) => {
                value.zeroize();
                true
            }
            None => false,
        }
    }

    fn insert(&mut self, key: String, value: String) {
        self.0.insert(key, value);
    }
}

impl Drop for ZeroizingSecretMap {
    fn drop(&mut self) {
        for value in self.0.values_mut() {
            value.zeroize();
        }
        self.0.clear();
    }
}

pub(crate) struct SecretCache {
    secrets_path: PathBuf,
    encrypted: Option<ZeroizingSecretMap>,
    encrypted_loaded: bool,
}

impl SecretCache {
    fn load(secrets_path: &Path) -> Self {
        Self {
            secrets_path: secrets_path.to_path_buf(),
            encrypted: None,
            encrypted_loaded: false,
        }
    }

    fn encrypted_map(&mut self) -> Option<&ZeroizingSecretMap> {
        if self.encrypted_loaded {
            return self.encrypted.as_ref();
        }
        self.encrypted_loaded = true;
        if self.secrets_path.exists() {
            if let Ok(pass) = std::env::var("FREE_LLM_RATING_SECRETS_PASSPHRASE") {
                let pass = Zeroizing::new(pass);
                match read_encrypted_file(&self.secrets_path, &pass) {
                    Ok(map) => {
                        self.encrypted = Some(ZeroizingSecretMap::new(map));
                    }
                    Err(e) => {
                        eprintln!(
                            "warning: failed to decrypt {}: {e}",
                            self.secrets_path.display()
                        );
                    }
                }
            }
        }
        self.encrypted.as_ref()
    }

    pub(crate) fn resolve(
        &mut self,
        provider: SecretProvider,
        cli_override: Option<&str>,
    ) -> Option<ResolvedSecret> {
        if let Some(v) = cli_override.filter(|s| !s.is_empty()) {
            eprintln!(
                "warning: passing {} API key via CLI flag can leak in process lists; use `free-llm-rating auth set {}` or {}",
                provider.as_str(),
                provider.as_str(),
                provider.env_var()
            );
            return Some(ResolvedSecret {
                value: v.to_string(),
                source: SecretSource::CliFlag,
            });
        }

        if let Ok(v) = std::env::var(provider.env_var()) {
            if !v.is_empty() {
                return Some(ResolvedSecret {
                    value: v,
                    source: SecretSource::EnvVar,
                });
            }
        }

        if let Ok(entry) = Entry::new(&keyring_service(), provider.as_str()) {
            if let Ok(v) = entry.get_password() {
                if !v.is_empty() {
                    return Some(ResolvedSecret {
                        value: v,
                        source: SecretSource::Keyring,
                    });
                }
            }
        }

        let map = self.encrypted_map()?;
        map.get(provider.as_str())
            .filter(|s| !s.is_empty())
            .map(|v| ResolvedSecret {
                value: v.clone(),
                source: SecretSource::EncryptedFile,
            })
    }
}

pub(crate) fn resolve_secrets_with_cache(secrets_path: &Path) -> SecretCache {
    SecretCache::load(secrets_path)
}

fn make_temp_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("secrets.enc");
    let pid = std::process::id();
    let random = rand::random::<u64>();
    parent.join(format!("{file_name}.{pid}.{random}.tmp"))
}

fn create_temp_file(path: &Path) -> Result<(PathBuf, File), String> {
    let mut last_err = None;
    for _ in 0..8 {
        let candidate = make_temp_path(path);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last_err = Some(e),
            Err(e) => {
                return Err(format!(
                    "failed to create temp secrets file {}: {e}",
                    candidate.display()
                ))
            }
        }
    }
    Err(format!(
        "failed to create unique temp secrets file: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".to_string())
    ))
}

fn read_passphrase_with_prompt(prompt: &str) -> Result<Zeroizing<String>, String> {
    match std::env::var("FREE_LLM_RATING_SECRETS_PASSPHRASE") {
        Ok(pass) => Ok(Zeroizing::new(pass)),
        Err(_) => {
            let value = rpassword::prompt_password(prompt)
                .map_err(|e| format!("failed to read passphrase: {e}"))?;
            Ok(Zeroizing::new(value))
        }
    }
}

fn read_passphrase(path: &Path) -> Result<Zeroizing<String>, String> {
    read_passphrase_with_prompt(&format!("Passphrase for {}: ", path.display()))
}

pub fn set_secret(
    provider: SecretProvider,
    value: &str,
    secrets_path: &Path,
) -> Result<SecretSource, String> {
    if value.trim().is_empty() {
        return Err("secret cannot be empty".to_string());
    }
    let val = value.trim();

    if let Ok(entry) = Entry::new(&keyring_service(), provider.as_str()) {
        if entry.set_password(val).is_ok() {
            return Ok(SecretSource::Keyring);
        }
    }

    let pass = read_passphrase_with_prompt(
        "OS keyring unavailable. Enter passphrase for secrets.enc fallback: ",
    )?;

    set_encrypted_secret(provider, val, secrets_path, &pass)?;
    Ok(SecretSource::EncryptedFile)
}

fn set_encrypted_secret(
    provider: SecretProvider,
    val: &str,
    secrets_path: &Path,
    passphrase: &str,
) -> Result<(), String> {
    let mut map = if secrets_path.exists() {
        ZeroizingSecretMap::new(read_encrypted_file(secrets_path, passphrase)?)
    } else {
        ZeroizingSecretMap::new(BTreeMap::new())
    };
    map.insert(provider.as_str().to_string(), val.to_string());
    write_encrypted_file(secrets_path, map.as_map(), passphrase)
}

fn remove_encrypted_secret(
    provider: SecretProvider,
    secrets_path: &Path,
    passphrase: &str,
) -> Result<bool, String> {
    if !secrets_path.exists() {
        return Ok(false);
    }
    let mut map = ZeroizingSecretMap::new(read_encrypted_file(secrets_path, passphrase)?);
    let removed = map.remove(provider.as_str());
    if removed {
        write_encrypted_file(secrets_path, map.as_map(), passphrase)?;
    }
    Ok(removed)
}

fn delete_secret_with<F>(
    provider: SecretProvider,
    secrets_path: &Path,
    passphrase: Option<&str>,
    delete_keyring: F,
) -> Result<bool, String>
where
    F: FnOnce() -> bool,
{
    // Remove/decrypt the encrypted copy first so a missing or wrong passphrase
    // cannot leave the keyring entry deleted with a stale encrypted copy.
    let encrypted_removed = if secrets_path.exists() {
        let pass = passphrase.ok_or_else(|| "missing passphrase for secrets.enc".to_string())?;
        remove_encrypted_secret(provider, secrets_path, pass)?
    } else {
        false
    };

    let keyring_removed = delete_keyring();
    Ok(encrypted_removed || keyring_removed)
}

pub fn delete_secret(provider: SecretProvider, secrets_path: &Path) -> Result<bool, String> {
    let pass = if secrets_path.exists() {
        Some(read_passphrase(secrets_path)?)
    } else {
        None
    };
    let pass_ref = pass.as_ref().map(|pass| pass.as_str());
    delete_secret_with(provider, secrets_path, pass_ref, || {
        if let Ok(entry) = Entry::new(&keyring_service(), provider.as_str()) {
            entry.delete_credential().is_ok()
        } else {
            false
        }
    })
}

#[derive(Serialize, Deserialize)]
struct EncryptedPayload {
    v: u8,
    salt: String,
    nonce: String,
    ciphertext: String,
}

fn derive_key(passphrase: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, String> {
    let mut key = Zeroizing::new([0u8; 32]);
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, key.as_mut())
        .map_err(|e| format!("argon2 error: {e}"))?;
    Ok(key)
}

fn write_encrypted_file(
    path: &Path,
    data: &BTreeMap<String, String>,
    passphrase: &str,
) -> Result<(), String> {
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; AES_GCM_NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    let key = derive_key(passphrase, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_slice()).map_err(|e| e.to_string())?;
    let plain = Zeroizing::new(serde_json::to_vec(data).map_err(|e| e.to_string())?);
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plain.as_slice())
        .map_err(|e| format!("encrypt failed: {e}"))?;

    let payload = EncryptedPayload {
        v: ENCRYPTED_FORMAT_VERSION,
        salt: B64.encode(salt),
        nonce: B64.encode(nonce_bytes),
        ciphertext: B64.encode(ciphertext),
    };
    let encoded = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let (tmp, mut file) = create_temp_file(path)?;
    let mut cleanup = TempCleanup(Some(tmp.clone()));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
    }
    file.write_all(&encoded).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);

    harden_file(&tmp)?;
    fs::rename(&tmp, path).map_err(|e| e.to_string())?;
    cleanup.0 = None;
    Ok(())
}

fn read_encrypted_file(path: &Path, passphrase: &str) -> Result<BTreeMap<String, String>, String> {
    let raw = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let payload: EncryptedPayload = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    if payload.v != ENCRYPTED_FORMAT_VERSION {
        return Err(format!(
            "unsupported secrets.enc format version: {} (expected {ENCRYPTED_FORMAT_VERSION})",
            payload.v
        ));
    }
    let salt = B64.decode(payload.salt).map_err(|e| e.to_string())?;
    let nonce_bytes = B64.decode(payload.nonce).map_err(|e| e.to_string())?;
    if nonce_bytes.len() != AES_GCM_NONCE_LEN {
        return Err(format!(
            "invalid nonce length in secrets.enc: got {}, expected {AES_GCM_NONCE_LEN}",
            nonce_bytes.len()
        ));
    }
    let ct = B64.decode(payload.ciphertext).map_err(|e| e.to_string())?;

    let key = derive_key(passphrase, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_slice()).map_err(|e| e.to_string())?;
    let plain = Zeroizing::new(
        cipher
            .decrypt(Nonce::from_slice(&nonce_bytes), ct.as_ref())
            .map_err(|_| "failed to decrypt secrets.enc (wrong passphrase?)".to_string())?,
    );
    serde_json::from_slice(plain.as_slice()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEMP_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn test_mask_and_redact() {
        assert_eq!(mask_secret("or-123456789a1f"), "or-...9a1f");
        assert_eq!(mask_secret("short"), "***");
        assert_eq!(
            redact_text("err Bearer secret-token-123", &["secret-token-123"]),
            "err Bearer [REDACTED]"
        );
    }

    #[test]
    fn test_encrypted_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-enc-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        let mut map = BTreeMap::new();
        map.insert("openrouter".to_string(), "not-a-real-secret".to_string());
        write_encrypted_file(&path, &map, "pw123").unwrap();
        let out = read_encrypted_file(&path, "pw123").unwrap();
        assert_eq!(
            out.get("openrouter").map(String::as_str),
            Some("not-a-real-secret")
        );
        assert!(read_encrypted_file(&path, "wrong").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_encrypted_file_is_hardened() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-hard-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        let mut map = BTreeMap::new();
        map.insert("openrouter".to_string(), "value".to_string());
        write_encrypted_file(&path, &map, "pw123").unwrap();
        harden_file(&path).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        #[cfg(windows)]
        {
            let output = std::process::Command::new("icacls")
                .arg(&path)
                .output()
                .unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !text.contains("(I)"),
                "expected no inherited ACEs in:\n{text}"
            );
            let user = std::env::var("USERNAME").unwrap();
            assert!(
                text.contains(&user),
                "expected current user {user} in ACL:\n{text}"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_delete_encrypted_secret() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-del-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        let mut map = BTreeMap::new();
        map.insert("openrouter".to_string(), "value-1".to_string());
        map.insert("kilo".to_string(), "value-2".to_string());
        write_encrypted_file(&path, &map, "pw123").unwrap();

        assert!(remove_encrypted_secret(SecretProvider::Openrouter, &path, "pw123").unwrap());
        let out = read_encrypted_file(&path, "pw123").unwrap();
        assert_eq!(out.len(), 1);
        assert!(out.contains_key("kilo"));
        assert!(!remove_encrypted_secret(SecretProvider::Openrouter, &path, "pw123").unwrap());
        assert!(remove_encrypted_secret(SecretProvider::Openrouter, &path, "wrong").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_delete_secret_wrong_passphrase_skips_keyring() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-del-preflight-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        let mut map = BTreeMap::new();
        map.insert("openrouter".to_string(), "value".to_string());
        write_encrypted_file(&path, &map, "pw123").unwrap();

        let mut keyring_called = false;
        let result = delete_secret_with(SecretProvider::Openrouter, &path, Some("wrong"), || {
            keyring_called = true;
            true
        });
        assert!(result.is_err());
        assert!(
            !keyring_called,
            "keyring must not be deleted when the passphrase is wrong"
        );
        let out = read_encrypted_file(&path, "pw123").unwrap();
        assert!(out.contains_key("openrouter"), "encrypted copy must remain");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_delete_secret_removes_encrypted_before_keyring() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-del-order-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        let mut map = BTreeMap::new();
        map.insert("openrouter".to_string(), "value".to_string());
        write_encrypted_file(&path, &map, "pw123").unwrap();

        let mut keyring_saw_removed = false;
        let removed = delete_secret_with(SecretProvider::Openrouter, &path, Some("pw123"), || {
            keyring_saw_removed = !read_encrypted_file(&path, "pw123")
                .unwrap()
                .contains_key("openrouter");
            true
        })
        .unwrap();

        assert!(removed);
        assert!(
            keyring_saw_removed,
            "keyring must run after the encrypted removal"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_temp_path_is_unique_and_prefixed() {
        let path = std::env::temp_dir().join("secrets.enc");
        let first = make_temp_path(&path);
        let second = make_temp_path(&path);
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(std::env::temp_dir().as_path()));
        let name = first.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("secrets.enc."));
        assert!(name.ends_with(".tmp"));
        assert!(name.contains(&std::process::id().to_string()));
    }

    #[test]
    fn test_write_encrypted_file_cleans_temp_on_error() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-temp-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let target = dir.join("secrets.enc");
        let _ = fs::remove_dir_all(&target);
        fs::create_dir(&target).unwrap();

        let mut map = BTreeMap::new();
        map.insert("openrouter".to_string(), "value".to_string());
        assert!(write_encrypted_file(&target, &map, "pw123").is_err());

        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_read_encrypted_file_rejects_unsupported_version() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-ver-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        let payload = serde_json::json!({
            "v": 2,
            "salt": B64.encode([0u8; 16]),
            "nonce": B64.encode([0u8; 12]),
            "ciphertext": B64.encode([0u8; 16]),
        });
        fs::write(&path, payload.to_string()).unwrap();
        let err = read_encrypted_file(&path, "pw123").unwrap_err();
        assert!(
            err.contains("unsupported secrets.enc format version: 2"),
            "unexpected error: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_read_encrypted_file_rejects_invalid_nonce_length() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-nonce-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        let payload = serde_json::json!({
            "v": 1,
            "salt": B64.encode([0u8; 16]),
            "nonce": B64.encode([0u8; 8]),
            "ciphertext": B64.encode([0u8; 16]),
        });
        fs::write(&path, payload.to_string()).unwrap();
        let err = read_encrypted_file(&path, "pw123").unwrap_err();
        assert!(
            err.contains("invalid nonce length in secrets.enc: got 8, expected 12"),
            "unexpected error: {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_set_encrypted_secret_preserves_existing() {
        let dir = std::env::temp_dir().join(format!(
            "free-llm-rating-test-set-enc-{}-{}",
            std::process::id(),
            TEMP_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("secrets.enc");
        set_encrypted_secret(SecretProvider::Kilo, "k1", &path, "pw123").unwrap();
        set_encrypted_secret(SecretProvider::Openrouter, "o1", &path, "pw123").unwrap();
        let out = read_encrypted_file(&path, "pw123").unwrap();
        assert_eq!(out.get("kilo").map(String::as_str), Some("k1"));
        assert_eq!(out.get("openrouter").map(String::as_str), Some("o1"));
        let _ = fs::remove_dir_all(&dir);
    }
}
