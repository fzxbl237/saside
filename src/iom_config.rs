//! IOM 连接配置持久化：地址、端口、用户名明文保存，密码用 Windows DPAPI 按当前用户加密保存。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::projects::data_dir;

fn config_file() -> PathBuf {
    data_dir().join("iom.json")
}

fn default_slow_disk_accel() -> bool {
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IomConnectionMode {
    #[default]
    Direct,
    Metadata,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct IomConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protected_password: Option<String>,
    #[serde(default)]
    pub mode: IomConnectionMode,
    #[serde(default)]
    pub logical_name: String,
    #[serde(default)]
    pub use_iwa: bool,
    #[serde(default)]
    pub use_ssl: bool,
    #[serde(default)]
    pub security_package: String,
    #[serde(default)]
    pub security_package_list: String,
    #[serde(default)]
    pub encryption_algorithm: String,
    #[serde(default)]
    pub encryption_level: u8,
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
            mode: IomConnectionMode::Direct,
            logical_name: String::new(),
            use_iwa: false,
            use_ssl: false,
            security_package: String::new(),
            security_package_list: String::new(),
            encryption_algorithm: String::new(),
            encryption_level: 0,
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
            ..Self::default()
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_security_options(
        mut self,
        mode: IomConnectionMode,
        logical_name: &str,
        use_iwa: bool,
        use_ssl: bool,
        security_package: &str,
        security_package_list: &str,
        encryption_algorithm: &str,
        encryption_level: u8,
    ) -> Self {
        self.mode = mode;
        self.logical_name = logical_name.trim().to_string();
        self.use_iwa = use_iwa;
        self.use_ssl = use_ssl;
        self.security_package = security_package.trim().to_string();
        self.security_package_list = security_package_list.trim().to_string();
        self.encryption_algorithm = encryption_algorithm.trim().to_string();
        self.encryption_level = encryption_level.min(2);
        self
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
}

pub fn load() -> Result<IomConfig, String> {
    let path = config_file();
    if !path.exists() {
        return Ok(IomConfig::default());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("无法读取 {}: {e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(IomConfig::default());
    }
    let mut config: IomConfig =
        serde_json::from_str(&text).map_err(|e| format!("iom.json 格式错误: {e}"))?;
    config.host = config.host.trim().to_string();
    config.user = config.user.trim().to_string();
    config.logical_name = config.logical_name.trim().to_string();
    config.security_package = config.security_package.trim().to_string();
    config.security_package_list = config.security_package_list.trim().to_string();
    config.encryption_algorithm = config.encryption_algorithm.trim().to_string();
    config.encryption_level = config.encryption_level.min(2);
    Ok(config)
}

pub fn save(config: &IomConfig) -> Result<(), String> {
    let path = config_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    }
    let text = serde_json::to_string_pretty(config).map_err(|e| format!("序列化失败: {e}"))?;
    std::fs::write(&path, format!("{text}\n")).map_err(|e| format!("写入 iom.json 失败: {e}"))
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
    if text.len() % 2 != 0 {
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
        assert_eq!(old.mode, IomConnectionMode::Direct);
        assert!(!old.use_iwa);
        assert_eq!(old.encryption_level, 0);

        let updated = old.with_io_options(false, true);
        let text = serde_json::to_string(&updated).unwrap();
        let reparsed: IomConfig = serde_json::from_str(&text).unwrap();
        assert!(!reparsed.slow_disk_accel);
        assert!(reparsed.fast_ods_staging);
    }

    #[test]
    fn metadata_iwa_aes_options_roundtrip() {
        let cfg = IomConfig::new("meta.example.com", 8561, "", "")
            .unwrap()
            .with_security_options(
                IomConnectionMode::Metadata,
                " SASApp ",
                true,
                false,
                " Negotiate ",
                " Kerberos,NTLM ",
                " AES ",
                9,
            );
        let text = serde_json::to_string(&cfg).unwrap();
        let reparsed: IomConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(reparsed.mode, IomConnectionMode::Metadata);
        assert_eq!(reparsed.logical_name, "SASApp");
        assert!(reparsed.use_iwa);
        assert!(!reparsed.use_ssl);
        assert_eq!(reparsed.security_package, "Negotiate");
        assert_eq!(reparsed.security_package_list, "Kerberos,NTLM");
        assert_eq!(reparsed.encryption_algorithm, "AES");
        assert_eq!(reparsed.encryption_level, 2);
    }
}
