//! 读取本机 SAS Enterprise Guide 保存的 IOM 工作区服务器配置，用于预填连接对话框。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgIomProfile {
    pub name: String,
    pub host: String,
    pub port: i32,
    pub user: String,
    pub use_iwa: bool,
    pub use_ssl: bool,
    pub security_package: String,
    pub security_package_list: String,
    pub encryption_algorithm: String,
    pub encryption_level: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EgMetadataProfile {
    pub name: String,
    pub hosts: Vec<String>,
    pub user: String,
    pub use_iwa: bool,
    pub use_ssl: bool,
    pub security_package: String,
    pub security_package_list: String,
    pub encryption_algorithm: String,
    pub encryption_level: u8,
}

impl EgMetadataProfile {
    pub fn primary_host_port(&self) -> Option<(String, i32)> {
        let raw = self.hosts.first()?.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some((host, port_s)) = raw.rsplit_once(':')
            && let Ok(port) = port_s.trim().parse::<i32>()
            && (1..=65535).contains(&port)
        {
            let h = host.trim();
            return (!h.is_empty()).then(|| (h.to_string(), port));
        }
        Some((raw.to_string(), 8561))
    }
}

#[derive(Clone, Debug, Default)]
pub struct EgConfigScan {
    pub iom_servers: Vec<EgIomProfile>,
    pub metadata_profiles: Vec<EgMetadataProfile>,
    pub active_metadata_profile: Option<String>,
    pub servers_file: Option<PathBuf>,
}

impl EgConfigScan {
    pub fn empty_notice(&self) -> String {
        if let Some(meta) = self.metadata_profiles.first() {
            let host_text = if meta.hosts.is_empty() {
                "主机未记录".to_string()
            } else {
                meta.hosts.join(" / ")
            };
            let user_text = if meta.user.is_empty() {
                String::new()
            } else {
                format!("，用户 {}", meta.user)
            };
            format!(
                "未找到 SAS EG 的 IOM 工作区服务器配置。发现元数据服务器配置“{}”（{}{}），但元数据服务器（通常端口 8561）不是 IOM 工作区端口；工作区地址保存在元数据中，请在 EG 的“服务器”列表中查看工作区服务器的主机和端口。",
                meta.name, host_text, user_text
            )
        } else if let Some(path) = &self.servers_file {
            format!(
                "未找到 SAS EG 的 IOM 工作区服务器配置（已检查 {}）",
                path.display()
            )
        } else {
            let path = sas_appdata_dir()
                .map(|p| {
                    p.join("SharedSettings")
                        .join("8")
                        .join("ServersFileProvider.xml")
                        .display()
                        .to_string()
                })
                .unwrap_or_else(|| {
                    r"%APPDATA%\SAS\SharedSettings\8\ServersFileProvider.xml".to_string()
                });
            format!("未找到 SAS EG 配置文件（已检查 {path}）")
        }
    }
}

pub fn scan() -> EgConfigScan {
    let Some(sas_dir) = sas_appdata_dir() else {
        return EgConfigScan::default();
    };
    scan_from_sas_dir(&sas_dir)
}

fn sas_appdata_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("APPDATA") {
        return Some(PathBuf::from(dir).join("SAS"));
    }
    std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("AppData").join("Roaming").join("SAS"))
}

pub fn scan_from_sas_dir(sas_dir: &Path) -> EgConfigScan {
    let servers_files = server_provider_files(sas_dir);
    let mut scan = EgConfigScan {
        servers_file: servers_files.first().cloned(),
        ..EgConfigScan::default()
    };
    for file in &servers_files {
        if let Ok(xml) = fs::read_to_string(file) {
            scan.iom_servers.extend(parse_servers_file(&xml));
        }
    }
    scan.iom_servers.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.port.cmp(&b.port))
    });
    scan.iom_servers.dedup_by(|a, b| {
        a.host.eq_ignore_ascii_case(&b.host)
            && a.port == b.port
            && a.name.eq_ignore_ascii_case(&b.name)
    });

    for file in metadata_profile_files(sas_dir) {
        if let Ok(xml) = fs::read_to_string(&file) {
            let parsed = parse_metadata_xml(&xml);
            if scan.metadata_profiles.is_empty() {
                scan.metadata_profiles = parsed.profiles;
                scan.active_metadata_profile = parsed.active_profile;
            }
        }
    }
    scan
}

fn version_dir(base: &Path, preferred: &str) -> Option<PathBuf> {
    let pref = base.join(preferred);
    if pref.is_dir() {
        return Some(pref);
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(base)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_digit()))
                    .unwrap_or(false)
        })
        .collect();
    dirs.sort();
    dirs.pop()
}

fn server_provider_files(sas_dir: &Path) -> Vec<PathBuf> {
    let base = sas_dir.join("SharedSettings");
    let Some(dir) = version_dir(&base, "8") else {
        return Vec::new();
    };
    let file = dir.join("ServersFileProvider.xml");
    if file.is_file() {
        vec![file]
    } else {
        Vec::new()
    }
}

fn metadata_profile_files(sas_dir: &Path) -> Vec<PathBuf> {
    let base = sas_dir.join("MetadataServerProfiles");
    let preferred = base.join("ConfigurationV8.xml");
    if preferred.is_file() {
        return vec![preferred];
    }
    let mut files: Vec<PathBuf> = fs::read_dir(&base)
        .map(|rd| {
            rd.filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| {
                    path.is_file()
                        && path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .map(|name| name.starts_with("Configuration") && name.ends_with(".xml"))
                            .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn find_tag_contents<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find(&prefix) {
        let after = &rest[pos + prefix.len()..];
        if !after.starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace()) {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else {
            break;
        };
        if after[..gt].trim_end().ends_with('/') {
            out.push("");
            rest = &after[gt + 1..];
            continue;
        }
        let body_start = gt + 1;
        if let Some(end) = after[body_start..].find(&close_tag) {
            out.push(&after[body_start..body_start + end]);
            rest = &after[body_start + end + close_tag.len()..];
        } else {
            break;
        }
    }
    out
}

fn opening_tag_bodies<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let prefix = format!("<{tag}");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(pos) = rest.find(&prefix) {
        let after = &rest[pos + prefix.len()..];
        if !after.starts_with(|c: char| c == '>' || c == '/' || c.is_whitespace()) {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else {
            break;
        };
        out.push(&after[..gt]);
        rest = &after[gt + 1..];
    }
    out
}

fn attr_value(attrs: &str, name: &str) -> Option<String> {
    let mut rest = attrs;
    while let Some(idx) = rest.find(name) {
        let before_ok = rest[..idx]
            .chars()
            .next_back()
            .map(|c| c.is_whitespace() || c == '/')
            .unwrap_or(true);
        let after_name = &rest[idx + name.len()..];
        let after_name_trim = after_name.trim_start();
        if before_ok && after_name_trim.starts_with('=') {
            let value_part = after_name_trim[1..].trim_start();
            let quote = value_part.chars().next()?;
            if quote == '"' || quote == '\'' {
                let value_rest = &value_part[1..];
                let end = value_rest.find(quote)?;
                return Some(decode_xml_entities(&value_rest[..end]));
            }
        }
        rest = &rest[idx + name.len()..];
    }
    None
}

fn element_text(block: &str, tag: &str) -> Option<String> {
    let body = find_tag_contents(block, tag).into_iter().next()?;
    let decoded = decode_xml_entities(body.trim());
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            let decoded: Option<String> = match entity {
                "amp" => Some("&".to_string()),
                "lt" => Some("<".to_string()),
                "gt" => Some(">".to_string()),
                "quot" => Some("\"".to_string()),
                "apos" => Some("'".to_string()),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(decoded) = decoded {
                out.push_str(&decoded);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

struct SecurityFields {
    use_iwa: bool,
    use_ssl: bool,
    security_package: String,
    security_package_list: String,
    encryption_algorithm: String,
    encryption_level: u8,
}

fn first_element_text_any(block: &str, tags: &[&str]) -> Option<String> {
    for tag in tags {
        if let Some(val) = element_text(block, tag) {
            return Some(val);
        }
    }
    None
}

fn parse_bool_text(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "true" | "1" | "yes"
    )
}

fn parse_security_fields(block: &str, protocol_hint: &str) -> SecurityFields {
    let use_iwa = first_element_text_any(block, &["UseIWA", "IntegratedWindowsAuth"])
        .is_some_and(|v| parse_bool_text(&v));
    let use_ssl = first_element_text_any(block, &["UseSSL", "SSL"])
        .is_some_and(|v| parse_bool_text(&v))
        || protocol_hint.to_ascii_lowercase().contains("ssl")
        || protocol_hint.to_ascii_lowercase().contains("tls");
    let mut security_package =
        first_element_text_any(block, &["SecurityPackage", "BridgeSecurityPackage"])
            .unwrap_or_default();
    let mut security_package_list =
        first_element_text_any(block, &["SecurityPackageList", "BridgeSecurityPackageList"])
            .unwrap_or_default();
    if use_iwa {
        if security_package.is_empty() {
            security_package = "Negotiate".to_string();
        }
        if security_package_list.is_empty() {
            security_package_list = "Kerberos,NTLM".to_string();
        }
    }
    let encryption_algorithm =
        first_element_text_any(block, &["EncryptionAlgorithm", "BridgeEncryptionAlgorithm"])
            .unwrap_or_default();
    let encryption_level = first_element_text_any(
        block,
        &["EncryptionLevel", "EncryptionContent", "BridgeEncryptionLevel"],
    )
    .map(|raw| {
        let lower = raw.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "all" | "everything" | "encryptall" | "2") {
            2
        } else if matches!(
            lower.as_str(),
            "credentials" | "userandpassword" | "encryptuserandpassword" | "1"
        ) {
            1
        } else {
            0
        }
    })
    .unwrap_or_else(|| if encryption_algorithm.is_empty() { 0 } else { 2 });

    SecurityFields {
        use_iwa,
        use_ssl,
        security_package,
        security_package_list,
        encryption_algorithm,
        encryption_level,
    }
}

pub fn parse_servers_file(xml: &str) -> Vec<EgIomProfile> {
    let mut logins: HashMap<String, String> = HashMap::new();
    for block in find_tag_contents(xml, "Login") {
        if let (Some(name), Some(user)) =
            (element_text(block, "Name"), element_text(block, "Userid"))
        {
            logins.insert(name.trim().to_lowercase(), user);
        }
    }

    let mut servers = Vec::new();
    for block in find_tag_contents(xml, "Server") {
        let protocol = element_text(block, "Protocol").unwrap_or_default();
        if !protocol.eq_ignore_ascii_case("IOM") && !protocol.eq_ignore_ascii_case("IOM-SSL") {
            continue;
        }
        let Some(host) = element_text(block, "HostName")
            .map(|h| h.trim().to_string())
            .filter(|h| !h.is_empty())
        else {
            continue;
        };
        let Some(port) = element_text(block, "Port")
            .and_then(|p| p.trim().parse::<i32>().ok())
            .filter(|p| (1..=65535).contains(p))
        else {
            continue;
        };
        let raw_name = element_text(block, "Name").unwrap_or_default();
        let display_name = element_text(block, "DisplayName")
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| {
                if raw_name.is_empty() {
                    format!("{host}:{port}")
                } else {
                    raw_name.clone()
                }
            });
        let key_name = if raw_name.is_empty() {
            display_name.clone()
        } else {
            raw_name
        };
        let login_key = format!("ServerState:{key_name}:{host}:{port}").to_lowercase();
        let user = logins.get(&login_key).cloned().unwrap_or_default();
        let sec = parse_security_fields(block, &protocol);
        servers.push(EgIomProfile {
            name: display_name,
            host,
            port,
            user,
            use_iwa: sec.use_iwa,
            use_ssl: sec.use_ssl,
            security_package: sec.security_package,
            security_package_list: sec.security_package_list,
            encryption_algorithm: sec.encryption_algorithm,
            encryption_level: sec.encryption_level,
        });
    }
    servers
}

struct ParsedMetadata {
    profiles: Vec<EgMetadataProfile>,
    active_profile: Option<String>,
}

fn parse_metadata_xml(xml: &str) -> ParsedMetadata {
    let mut profiles = Vec::new();
    for block in find_tag_contents(xml, "Profile") {
        let name = element_text(block, "Name").unwrap_or_else(|| "未命名配置".to_string());
        let user = element_text(block, "User").unwrap_or_default();
        let hosts = opening_tag_bodies(block, "Host")
            .into_iter()
            .filter_map(|attrs| {
                let machine = attr_value(attrs, "machine")?;
                let machine = machine.trim();
                if machine.is_empty() {
                    return None;
                }
                let port = attr_value(attrs, "port").unwrap_or_default();
                let port = port.trim();
                if port.is_empty() {
                    Some(machine.to_string())
                } else {
                    Some(format!("{machine}:{port}"))
                }
            })
            .collect();
        let sec = parse_security_fields(block, "");
        profiles.push(EgMetadataProfile {
            name,
            hosts,
            user,
            use_iwa: sec.use_iwa,
            use_ssl: sec.use_ssl,
            security_package: sec.security_package,
            security_package_list: sec.security_package_list,
            encryption_algorithm: sec.encryption_algorithm,
            encryption_level: sec.encryption_level,
        });
    }
    let active_profile = element_text(xml, "ActiveProfile");
    ParsedMetadata {
        profiles,
        active_profile,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVERS_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<WorkspaceServers>
  <Objects>
    <NameValuePair>
      <ID>NullProvider.DefaultServer</ID>
      <Name>NullProvider.DefaultServer</Name>
      <Value>Local</Value>
    </NameValuePair>
    <Server>
      <Name>SASApp WS</Name>
      <ID>SASApp WS</ID>
      <DisplayName>生产工作区服务器</DisplayName>
      <SaveCredentials>true</SaveCredentials>
      <LoginMode>FileProvider</LoginMode>
      <Protocol>IOM</Protocol>
      <HostName>sas-ws.example.com</HostName>
      <Port>8591</Port>
    </Server>
    <Login>
      <ID>SASApp WS</ID>
      <Name>ServerState:SASApp WS:sas-ws.example.com:8591</Name>
      <Userid>q1062865</Userid>
      <Password>{ecd225}0123456789ABCDEF</Password>
    </Login>
    <Server>
      <Name>Local Server</Name>
      <ID>Local Server</ID>
      <DisplayName>本地</DisplayName>
      <Protocol>COM</Protocol>
      <HostName>localhost</HostName>
    </Server>
    <Server>
      <Name>Backup WS</Name>
      <ID>Backup WS</ID>
      <DisplayName>备用 &amp; 测试服务器</DisplayName>
      <Protocol>iom</Protocol>
      <HostName>sas-backup.example.com</HostName>
      <Port>9621</Port>
    </Server>
  </Objects>
</WorkspaceServers>"#;

    const METADATA_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<Configuration LastWrittenBy="Engine Configuration Manager" FileVersion="2">
  <Profiles>
    <Profile>
      <Name>My Server</Name>
      <Type>OMS</Type>
      <Hosts>
        <Host machine="dubssasmetad02p.example.net" port="8561" />
        <Host machine="dubssasmetad01p.example.net" port="8561" />
      </Hosts>
      <UseIWA>False</UseIWA>
      <SaveLogin>True</SaveLogin>
      <User>q1062865</User>
      <Password>{ecd225}AABB</Password>
    </Profile>
  </Profiles>
  <Settings>
    <ActiveProfile>Null Provider</ActiveProfile>
    <GenerateLocalServer>True</GenerateLocalServer>
  </Settings>
</Configuration>"#;

    #[test]
    fn parses_iom_servers_with_login_and_entities() {
        let servers = parse_servers_file(SERVERS_XML);
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0].name, "生产工作区服务器");
        assert_eq!(servers[0].host, "sas-ws.example.com");
        assert_eq!(servers[0].port, 8591);
        assert_eq!(servers[0].user, "q1062865");
        assert_eq!(servers[1].name, "备用 & 测试服务器");
        assert_eq!(servers[1].host, "sas-backup.example.com");
        assert_eq!(servers[1].port, 9621);
        assert_eq!(servers[1].user, "");
    }

    #[test]
    fn parses_metadata_profile_without_confusing_hosts_tag() {
        let parsed = parse_metadata_xml(METADATA_XML);
        assert_eq!(parsed.active_profile.as_deref(), Some("Null Provider"));
        assert_eq!(parsed.profiles.len(), 1);
        let profile = &parsed.profiles[0];
        assert_eq!(profile.name, "My Server");
        assert_eq!(profile.user, "q1062865");
        assert_eq!(
            profile.hosts,
            vec![
                "dubssasmetad02p.example.net:8561",
                "dubssasmetad01p.example.net:8561"
            ]
        );
    }

    #[test]
    fn scan_reads_servers_and_metadata_from_appdata_layout() {
        let root = std::env::temp_dir().join(format!(
            "saside-eg-config-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let shared = root.join("SharedSettings").join("8");
        let metadata = root.join("MetadataServerProfiles");
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(&metadata).unwrap();
        fs::write(shared.join("ServersFileProvider.xml"), SERVERS_XML).unwrap();
        fs::write(metadata.join("ConfigurationV8.xml"), METADATA_XML).unwrap();

        let scan = scan_from_sas_dir(&root);
        assert_eq!(scan.iom_servers.len(), 2);
        assert_eq!(scan.iom_servers[1].user, "q1062865");
        assert_eq!(scan.metadata_profiles.len(), 1);
        assert_eq!(scan.metadata_profiles[0].name, "My Server");
        assert!(scan.servers_file.is_some());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_notice_explains_metadata_server_profile() {
        let parsed = parse_metadata_xml(METADATA_XML);
        let scan = EgConfigScan {
            metadata_profiles: parsed.profiles,
            active_metadata_profile: parsed.active_profile,
            ..EgConfigScan::default()
        };
        let notice = scan.empty_notice();
        assert!(notice.contains("My Server"));
        assert!(notice.contains("dubssasmetad02p.example.net:8561"));
        assert!(notice.contains("不是 IOM 工作区端口"));
    }

    #[test]
    fn parses_metadata_iwa_and_aes_security_fields() {
        let xml = r#"<Configuration>
          <Profiles>
            <Profile>
              <Name>Corp IWA</Name>
              <Hosts><Host machine="meta.corp.net" port="8561" /></Hosts>
              <UseIWA>True</UseIWA>
              <SecurityPackage>Negotiate</SecurityPackage>
              <SecurityPackageList>Kerberos,NTLM</SecurityPackageList>
              <EncryptionAlgorithm>AES</EncryptionAlgorithm>
            </Profile>
          </Profiles>
        </Configuration>"#;
        let parsed = parse_metadata_xml(xml);
        assert_eq!(parsed.profiles.len(), 1);
        let p = &parsed.profiles[0];
        assert_eq!(p.primary_host_port(), Some(("meta.corp.net".into(), 8561)));
        assert!(p.use_iwa);
        assert_eq!(p.security_package, "Negotiate");
        assert_eq!(p.security_package_list, "Kerberos,NTLM");
        assert_eq!(p.encryption_algorithm, "AES");
        assert_eq!(p.encryption_level, 2);
    }
}
