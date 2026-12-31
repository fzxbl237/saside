//! IOM 连接配置持久化：地址、端口、用户名明文保存，密码用 Windows DPAPI 按当前用户加密保存。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::projects::{data_dir, load_json_with_backup, with_file_lock, write_text_with_backup};

fn config_file() -> PathBuf {
    data_dir().join("iom.json")
}

fn default_slow_disk_accel() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IomConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_password: Option<String>,
    #[serde(default = "default_slow_disk_accel")]
    pub slow_disk_accel: bool,
    #[serde(default)]
    pub fast_ods_staging: bool,
}

impl Default for IomConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 0,
            user: String::new(),
            protected_password: None,
            slow_disk_accel: true,
            fast_ods_staging: false,
        }
    }
}

impl IomConfig {
    pub fn new(host: &str, port: u16, user: &str, password: &str) -> Result<Self, String> {
        let protected_password = if password.is_empty() {
            None
        } else {
            let encrypted = protect(password.as_bytes())?;
            Some(hex_encode(&encrypted))
        };
        Ok(Self {
            host: host.trim().to_string(),
            port,
            user: user.trim().to_string(),
            protected_password,
            slow_disk_accel: true,
            fast_ods_staging: false,
        })
    }

    pub fn with_io_options(mut self, slow_disk_accel: bool, fast_ods_staging: bool) -> Self {
        self.slow_disk_accel = slow_disk_accel;
        self.fast_ods_staging = fast_ods_staging;
        self
    }

    pub fn password(&self) -> String {
        self.protected_password
            .as_deref()
            .and_then(hex_decode)
            .and_then(|bytes| unprotect(&bytes).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_default()
    }

    pub fn to_connection_config(&self) -> Option<crate::sas::engine::ConnectionConfig> {
        let host = self.host.trim();
        if host.is_empty() || host.chars().any(char::is_whitespace) || self.port == 0 {
            return None;
        }
        Some(crate::sas::engine::ConnectionConfig::iom(
            host.to_string(),
            i32::from(self.port),
            self.user.trim().to_string(),
            self.password(),
        ))
    }
}

fn parse_config(text: &str) -> Result<IomConfig, String> {
    let config = serde_json::from_str::<IomConfig>(text)
        .map_err(|e| format!("iom.json 格式错误: {e}"))?;
    if config.protected_password.as_deref().is_some_and(|s| hex_decode(s).is_none()) {
        return Err("iom.json 加密密码字段格式错误".into());
    }
    Ok(config)
}

fn validate_config(text: &str) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("iom.json 格式错误: {e}"))?;
    if value.get("password").is_some() {
        return Err("iom.json 不允许保存明文密码字段".to_string());
    }
    parse_config(text).map(|_| ())
}

fn load_from_path(path: &Path) -> Result<IomConfig, String> {
    let mut config = load_json_with_backup(path, "iom.json", parse_config)?
        .unwrap_or_default();
    config.host = config.host.trim().to_string();
    config.user = config.user.trim().to_string();
    Ok(config)
}

fn save_to_path(path: &Path, config: &IomConfig) -> Result<(), String> {
    let mut text =
        serde_json::to_string_pretty(config).map_err(|e| format!("序列化失败: {e}"))?;
    text.push('\n');
    with_file_lock(path, || {
        write_text_with_backup(path, &text, "iom.json", &validate_config)
    })
}

pub fn load() -> Result<IomConfig, String> {
    load_from_path(&config_file())
}

pub fn save(config: &IomConfig) -> Result<(), String> {
    save_to_path(&config_file(), config)
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

#[cfg(windows)]
mod secret {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn take_blob(blob: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let bytes = if blob.pbData.is_null() || blob.cbData == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(blob.pbData, blob.cbData as usize).to_vec() }
        };
        if !blob.pbData.is_null() {
            unsafe {
                LocalFree(Some(HLOCAL(blob.pbData as *mut core::ffi::c_void)));
            }
        }
        bytes
    }

    pub fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|e| format!("Windows DPAPI 加密失败: {e}"))?;
        Ok(take_blob(output))
    }

    pub fn unprotect(encrypted: &[u8]) -> Result<Vec<u8>, String> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: encrypted.len() as u32,
            pbData: encrypted.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
        .map_err(|e| format!("Windows DPAPI 解密失败: {e}"))?;
        Ok(take_blob(output))
    }
}

#[cfg(windows)]
use secret::{protect, unprotect};

#[cfg(not(windows))]
fn protect(_plain: &[u8]) -> Result<Vec<u8>, String> {
    Err("当前平台不支持 Windows DPAPI 密码加密".to_string())
}

#[cfg(not(windows))]
fn unprotect(_encrypted: &[u8]) -> Result<Vec<u8>, String> {
    Err("当前平台不支持 Windows DPAPI 密码解密".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let bytes = [0u8, 1, 15, 16, 127, 128, 255];
        let hex = hex_encode(&bytes);
        assert_eq!(hex, "00010f107f80ff");
        assert_eq!(hex_decode(&hex).unwrap(), bytes);
        assert!(hex_decode("abc").is_none());
        assert!(hex_decode("中a").is_none());
        assert!(parse_config(r#"{"protectedPassword":"中a"}"#).is_err());
    }

    #[test]
    fn password_is_encrypted_and_roundtrips() {
        let cfg = IomConfig::new("sas.example.com", 8591, "alice", "P@ss 密码!").unwrap();
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("P@ss"));
        assert!(!json.contains("密码"));
        let parsed: IomConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.host, "sas.example.com");
        assert_eq!(parsed.port, 8591);
        assert_eq!(parsed.user, "alice");
        assert_eq!(parsed.password(), "P@ss 密码!");
    }

    #[test]
    fn empty_password_is_not_stored() {
        let cfg = IomConfig::new("host", 8591, "user", "").unwrap();
        assert!(cfg.protected_password.is_none());
        assert_eq!(cfg.password(), "");
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(!json.contains("protectedPassword"));
    }

    #[test]
    fn invalid_protected_password_decrypts_to_empty() {
        let cfg = IomConfig {
            host: "host".to_string(),
            port: 8591,
            user: "user".to_string(),
            protected_password: Some("not-valid-hex".to_string()),
            ..IomConfig::default()
        };
        assert_eq!(cfg.password(), "");
    }

    #[test]
    fn old_json_defaults_io_options_and_roundtrips_new_fields() {
        let old_json = r#"{"host":"srv","port":8591,"user":"alice"}"#;
        let old: IomConfig = serde_json::from_str(old_json).unwrap();
        assert!(old.slow_disk_accel);
        assert!(!old.fast_ods_staging);

        let updated = old.with_io_options(false, true);
        let text = serde_json::to_string(&updated).unwrap();
        let reparsed: IomConfig = serde_json::from_str(&text).unwrap();
        assert!(!reparsed.slow_disk_accel);
        assert!(reparsed.fast_ods_staging);
    }

    #[test]
    fn to_connection_config_validates_host_and_port_and_decrypts_password() {
        let cfg = IomConfig::new("  sas.example.com  ", 8591, "  alice ", "S3cr3t!").unwrap();
        let conn = cfg.to_connection_config().expect("valid config");
        assert_eq!(conn.host, "sas.example.com");
        assert_eq!(conn.protocol, 2);
        assert_eq!(conn.port, 8591);
        assert_eq!(conn.user, "alice");
        assert_eq!(conn.password, "S3cr3t!");

        let sso = IomConfig::new("sas.example.com", 8591, "", "").unwrap();
        let sso_conn = sso.to_connection_config().expect("SSO config allowed");
        assert_eq!(sso_conn.user, "");
        assert_eq!(sso_conn.password, "");

        assert!(IomConfig::default().to_connection_config().is_none());
        assert!(
            IomConfig::new("bad host", 8591, "alice", "")
                .unwrap()
                .to_connection_config()
                .is_none()
        );
        assert!(
            IomConfig::new("sas.example.com", 0, "alice", "")
                .unwrap()
                .to_connection_config()
                .is_none()
        );
    }

    fn persisted(host: &str, protected: &str) -> IomConfig {
        IomConfig {
            host: host.to_string(),
            port: 8591,
            user: "user".to_string(),
            protected_password: Some(protected.to_string()),
            slow_disk_accel: true,
            fast_ods_staging: false,
        }
    }

    #[test]
    fn persistence_keeps_encrypted_password_backup_and_recovers_without_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("iom.json");
        let backup = crate::projects::backup_path(&path);
        save_to_path(&path, &persisted("h1", "aabbcc")).unwrap();
        assert!(!backup.exists());
        save_to_path(&path, &persisted("h2", "ddeeff")).unwrap();
        assert_eq!(load_from_path(&backup).unwrap().host, "h1");
        assert_eq!(load_from_path(&backup).unwrap().protected_password.as_deref(), Some("aabbcc"));

        // 损坏主文件不能被写入备份。
        std::fs::write(&path, "{broken").unwrap();
        save_to_path(&path, &persisted("h3", "112233")).unwrap();
        let backup_cfg = load_from_path(&backup).unwrap();
        assert_eq!(backup_cfg.host, "h1");
        assert_eq!(backup_cfg.protected_password.as_deref(), Some("aabbcc"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("\"password\""));
        assert!(text.contains("\"protectedPassword\""));

        // 读取损坏主文件时从备份恢复，原文件保持不变。
        std::fs::write(&path, "{broken").unwrap();
        let recovered = load_from_path(&path).unwrap();
        assert_eq!(recovered.host, "h1");
        assert_eq!(recovered.protected_password.as_deref(), Some("aabbcc"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");

        // 旧文件中的明文 password 字段不会被合并保留，也不能污染备份。
        std::fs::write(
            &path,
            r#"{"host":"legacy","port":8591,"user":"u","password":"plaintext-secret","protectedPassword":"aabbcc"}"#,
        )
        .unwrap();
        save_to_path(&path, &persisted("h2", "ddeeff")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("plaintext-secret"));
        assert!(!text.contains("\"password\""));
        let backup_cfg = load_from_path(&backup).unwrap();
        assert_eq!(backup_cfg.host, "h1");
        assert_eq!(backup_cfg.protected_password.as_deref(), Some("aabbcc"));
    }
}
