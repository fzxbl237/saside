//! GitHub Releases 自动更新：使用 Windows 原生 WinHTTP 检查与下载更新（自动兼容系统代理与企业根证书），
//! 内置纯 Rust ZIP 解压、CRC-32 与 PE 文件头校验，以及安全的重命名原位替换重启流程。

use serde::Deserialize;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::projects::data_dir;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_GITHUB_REPO: &str = "fzxbl237/saside";

pub fn github_repo() -> String {
    std::env::var("SASIDE_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().trim_matches('/').to_string())
        .filter(|s| !s.is_empty() && s.contains('/'))
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

pub fn releases_latest_page_url() -> String {
    format!("https://github.com/{}/releases/latest", github_repo())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub version: String,
    pub name: String,
    pub body: String,
    pub html_url: String,
    pub published_at: String,
    pub asset_name: String,
    pub download_url: String,
    pub asset_size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate {
        current: String,
        latest_tag: String,
    },
    UpdateAvailable(ReleaseInfo),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Alpha(String),
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (PreId::Num(a), PreId::Num(b)) => a.cmp(b),
            (PreId::Num(_), PreId::Alpha(_)) => Ordering::Less,
            (PreId::Alpha(_), PreId::Num(_)) => Ordering::Greater,
            (PreId::Alpha(a), PreId::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let s = raw.trim();
    let s = s.strip_prefix('v').or_else(|| s.strip_prefix('V')).unwrap_or(s);
    let s = s.split('+').next().unwrap_or(s);
    let (core, pre_str) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let pre = match pre_str {
        Some(p) if !p.is_empty() => p
            .split('.')
            .map(|id| match id.parse::<u64>() {
                Ok(n) => PreId::Num(n),
                Err(_) => PreId::Alpha(id.to_ascii_lowercase()),
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[derive(Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
}

fn asset_priority(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    let is_zip = lower.ends_with(".zip");
    let is_exe = lower.ends_with(".exe");
    if !is_zip && !is_exe {
        return None;
    }
    let has_win = lower.contains("windows") || lower.contains("win64") || lower.contains("win-x64") || lower.contains("win_x64") || lower.contains("win");
    let has_x64 = lower.contains("x64") || lower.contains("amd64") || lower.contains("x86_64");
    let has_saside = lower.contains("saside");
    if is_zip && has_win && has_x64 {
        Some(0)
    } else if is_zip && (has_win || has_saside) {
        Some(1)
    } else if is_exe && (has_saside || has_win) {
        Some(2)
    } else if is_zip {
        Some(3)
    } else {
        Some(4)
    }
}

pub fn parse_github_release_json(json: &str) -> Result<ReleaseInfo, String> {
    let rel: GhRelease =
        serde_json::from_str(json).map_err(|e| format!("解析 GitHub Release 响应失败: {e}"))?;
    if rel.draft || rel.prerelease {
        return Err("最新 Release 为草稿或预发布版本，已跳过".into());
    }
    let tag_name = rel.tag_name.trim().to_string();
    if tag_name.is_empty() {
        return Err("GitHub Release 缺少 tag_name".into());
    }
    let version = tag_name
        .strip_prefix('v')
        .or_else(|| tag_name.strip_prefix('V'))
        .unwrap_or(&tag_name)
        .to_string();

    let best = rel
        .assets
        .iter()
        .filter_map(|a| asset_priority(&a.name).map(|prio| (prio, a)))
        .min_by_key(|(prio, _)| *prio)
        .map(|(_, a)| a);

    let (asset_name, download_url, asset_size) = match best {
        Some(a) => (a.name.clone(), a.browser_download_url.clone(), a.size),
        None => {
            return Err(format!(
                "版本 {tag_name} 未找到可用的 Windows 安装包（.zip 或 .exe）"
            ));
        }
    };

    let html_url = if rel.html_url.trim().is_empty() {
        format!("https://github.com/{}/releases/tag/{tag_name}", github_repo())
    } else {
        rel.html_url
    };

    let name = rel
        .name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("SAS IDE {tag_name}"));

    Ok(ReleaseInfo {
        tag_name,
        version,
        name,
        body: rel.body.unwrap_or_default(),
        html_url,
        published_at: rel.published_at.unwrap_or_default(),
        asset_name,
        download_url,
        asset_size,
    })
}

pub fn release_from_redirect_url(repo: &str, location: &str) -> Result<ReleaseInfo, String> {
    let trimmed = location.trim().trim_end_matches('/');
    let marker = "/releases/tag/";
    let pos = trimmed
        .find(marker)
        .ok_or_else(|| format!("未能从重定向地址识别版本号: {location}"))?;
    let tag_part = &trimmed[pos + marker.len()..];
    let tag_name = tag_part
        .split(['?', '#', '/'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    if tag_name.is_empty() {
        return Err(format!("未能从重定向地址提取 tag: {location}"));
    }
    let version = tag_name
        .strip_prefix('v')
        .or_else(|| tag_name.strip_prefix('V'))
        .unwrap_or(&tag_name)
        .to_string();
    let asset_name = format!("saside-{tag_name}-windows-x64.zip");
    let download_url = format!(
        "https://github.com/{repo}/releases/download/{tag_name}/{asset_name}"
    );
    let html_url = format!("https://github.com/{repo}/releases/tag/{tag_name}");
    Ok(ReleaseInfo {
        tag_name: tag_name.clone(),
        version,
        name: format!("SAS IDE {tag_name}"),
        body: "当前通过 GitHub 网页重定向获取到最新版本号（API 暂受限速，点击“浏览器打开”可查看完整更新说明）。".into(),
        html_url,
        published_at: String::new(),
        asset_name,
        download_url,
        asset_size: None,
    })
}

pub fn check_for_update() -> Result<CheckOutcome, String> {
    let repo = github_repo();
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let mut headers = String::from("Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n");
    if let Ok(token) = std::env::var("GITHUB_TOKEN") {
        let token = token.trim();
        if !token.is_empty() {
            headers.push_str(&format!("Authorization: Bearer {token}\r\n"));
        }
    }

    let (status, _loc, body) = http::get_text(&api_url, &headers, true)?;
    let release = if status == 200 {
        parse_github_release_json(&body)?
    } else if status == 403 || status == 429 {
        // GitHub 匿名 API 限速时，回退至 releases/latest 网页 302 重定向解析最新 tag。
        let web_url = format!("https://github.com/{repo}/releases/latest");
        let (web_status, location, _) = http::get_text(&web_url, "", false)?;
        if matches!(web_status, 301 | 302 | 303 | 307 | 308) {
            let loc = location.ok_or("GitHub 重定向响应缺少 Location 头")?;
            release_from_redirect_url(&repo, &loc)?
        } else {
            return Err(format!(
                "GitHub API 限速（HTTP {status}），且回退查询失败（HTTP {web_status}）"
            ));
        }
    } else if status == 404 {
        return Err(format!("仓库 {repo} 尚未发布任何 Release（HTTP 404）"));
    } else {
        return Err(format!("检查更新失败（HTTP {status}）"));
    };

    if is_newer_version(CURRENT_VERSION, &release.version) {
        Ok(CheckOutcome::UpdateAvailable(release))
    } else {
        Ok(CheckOutcome::UpToDate {
            current: CURRENT_VERSION.to_string(),
            latest_tag: release.tag_name,
        })
    }
}

/// 纯 Rust ZIP 解压：从压缩包中提取 `saside.exe`（或首个 `.exe`），校验 CRC-32 与 PE 头 `MZ`。
pub fn extract_exe_from_zip(zip_path: &Path, dest_exe: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(zip_path)
        .map_err(|e| format!("打开更新包失败: {e}"))?;
    let file_len = file
        .metadata()
        .map_err(|e| format!("读取更新包信息失败: {e}"))?
        .len();
    if file_len < 22 {
        return Err("更新包过小，不是有效的 ZIP 文件".into());
    }

    // 在文件末尾最多 65557 字节内查找 EOCD 签名 (0x06054b50)。
    let tail_len = file_len.min(65_557) as usize;
    let tail_start = file_len - tail_len as u64;
    file.seek(SeekFrom::Start(tail_start))
        .map_err(|e| format!("读取 ZIP 目录失败: {e}"))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("读取 ZIP 目录失败: {e}"))?;

    let eocd_pos = tail
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("未找到 ZIP 结束目录标记")?;
    if eocd_pos + 22 > tail.len() {
        return Err("ZIP 结束目录记录不完整".into());
    }
    let cd_entries = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]) as u64;

    if cd_offset == u32::MAX as u64 || cd_size == u32::MAX as usize {
        return Err("暂不支持 ZIP64 格式更新包".into());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("定位 ZIP 中央目录失败: {e}"))?;
    let mut cd = vec![0u8; cd_size];
    file.read_exact(&mut cd)
        .map_err(|e| format!("读取 ZIP 中央目录失败: {e}"))?;

    struct ZipEntry {
        name: String,
        method: u16,
        crc32: u32,
        comp_size: u64,
        uncomp_size: u64,
        local_offset: u64,
    }

    let mut cursor = 0usize;
    let mut candidates = Vec::new();
    for _ in 0..cd_entries {
        if cursor + 46 > cd.len() || &cd[cursor..cursor + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err("ZIP 中央目录格式无效".into());
        }
        let method = u16::from_le_bytes([cd[cursor + 10], cd[cursor + 11]]);
        let crc32 = u32::from_le_bytes([
            cd[cursor + 16],
            cd[cursor + 17],
            cd[cursor + 18],
            cd[cursor + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            cd[cursor + 20],
            cd[cursor + 21],
            cd[cursor + 22],
            cd[cursor + 23],
        ]) as u64;
        let uncomp_size = u32::from_le_bytes([
            cd[cursor + 24],
            cd[cursor + 25],
            cd[cursor + 26],
            cd[cursor + 27],
        ]) as u64;
        let name_len = u16::from_le_bytes([cd[cursor + 28], cd[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd[cursor + 30], cd[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([cd[cursor + 32], cd[cursor + 33]]) as usize;
        let local_offset = u32::from_le_bytes([
            cd[cursor + 42],
            cd[cursor + 43],
            cd[cursor + 44],
            cd[cursor + 45],
        ]) as u64;
        cursor += 46;
        if cursor + name_len + extra_len + comment_len > cd.len() {
            return Err("ZIP 条目越界".into());
        }
        let name = String::from_utf8_lossy(&cd[cursor..cursor + name_len]).into_owned();
        cursor += name_len + extra_len + comment_len;
        let base = name.rsplit(['/', '\\']).next().unwrap_or(&name).to_ascii_lowercase();
        if base.ends_with(".exe") {
            candidates.push(ZipEntry {
                name,
                method,
                crc32,
                comp_size,
                uncomp_size,
                local_offset,
            });
        }
    }

    let entry = candidates
        .iter()
        .find(|e| {
            e.name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&e.name)
                .eq_ignore_ascii_case("saside.exe")
        })
        .or_else(|| candidates.first())
        .ok_or("更新包中未找到 saside.exe")?;

    file.seek(SeekFrom::Start(entry.local_offset))
        .map_err(|e| format!("定位 ZIP 文件头失败: {e}"))?;
    let mut lfh = [0u8; 30];
    file.read_exact(&mut lfh)
        .map_err(|e| format!("读取 ZIP 文件头失败: {e}"))?;
    if lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err("ZIP 本地文件头签名无效".into());
    }
    let lf_name_len = u16::from_le_bytes([lfh[26], lfh[27]]) as u64;
    let lf_extra_len = u16::from_le_bytes([lfh[28], lfh[29]]) as u64;
    file.seek(SeekFrom::Start(entry.local_offset + 30 + lf_name_len + lf_extra_len))
        .map_err(|e| format!("定位压缩数据失败: {e}"))?;

    let compressed = (&mut file).take(entry.comp_size);
    let mut reader: Box<dyn std::io::Read> = match entry.method {
        0 => Box::new(compressed),
        8 => Box::new(flate2::read::DeflateDecoder::new(compressed)),
        m => return Err(format!("不支持的 ZIP 压缩方式 ({m})")),
    };

    if let Some(parent) = dest_exe.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目标目录: {e}"))?;
    }
    let mut out = std::fs::File::create(dest_exe)
        .map_err(|e| format!("无法创建临时更新文件 {}: {e}", dest_exe.display()))?;
    let mut buf = [0u8; 64 * 1024];
    let mut hasher = crc32fast::Hasher::new();
    let mut total_written = 0u64;
    let mut header = [0u8; 2];
    let mut header_len = 0usize;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("解压更新包失败: {e}"))?;
        if n == 0 {
            break;
        }
        if header_len < 2 {
            let take = (2 - header_len).min(n);
            header[header_len..header_len + take].copy_from_slice(&buf[..take]);
            header_len += take;
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| format!("写入更新文件失败: {e}"))?;
        total_written += n as u64;
    }
    out.flush()
        .map_err(|e| format!("刷新更新文件失败: {e}"))?;
    drop(out);

    let actual_crc = hasher.finalize();
    if actual_crc != entry.crc32 || total_written != entry.uncomp_size {
        let _ = std::fs::remove_file(dest_exe);
        return Err(format!(
            "更新包校验失败（CRC 或大小不匹配，期望 {} 字节，实际 {} 字节）",
            entry.uncomp_size, total_written
        ));
    }
    if header_len < 2 || header != *b"MZ" {
        let _ = std::fs::remove_file(dest_exe);
        return Err("解压得到的文件不是有效的 Windows 可执行程序（缺少 MZ 头）".into());
    }
    Ok(())
}

fn verify_pe_file(path: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("无法打开文件校验: {e}"))?;
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic)
        .map_err(|_| "下载的文件过小，不是有效的 Windows 可执行程序".to_string())?;
    if magic != *b"MZ" {
        return Err("下载的文件不是有效的 Windows 可执行程序（缺少 MZ 头）".into());
    }
    Ok(())
}

pub fn check_exe_dir_writable(exe_dir: &Path) -> Result<(), String> {
    let probe = exe_dir.join(".saside_update_write_test");
    std::fs::write(&probe, b"")
        .map_err(|e| format!("程序所在目录不可写（请检查权限或手动下载更新）: {}: {e}", exe_dir.display()))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

pub fn download_and_stage_update(
    release: &ReleaseInfo,
    cancel: &AtomicBool,
    on_progress: impl FnMut(u64, Option<u64>),
    on_extracting: impl FnOnce(),
) -> Result<PathBuf, String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let exe_dir = current_exe
        .parent()
        .ok_or("无法获取程序所在目录")?;
    check_exe_dir_writable(exe_dir)?;

    let updates_dir = data_dir().join("updates");
    std::fs::create_dir_all(&updates_dir).map_err(|e| format!("无法创建更新缓存目录: {e}"))?;
    let part_path = updates_dir.join(format!("{}.part", release.asset_name));
    let _ = std::fs::remove_file(&part_path);

    let result = http::download_to_file(
        &release.download_url,
        &part_path,
        release.asset_size,
        cancel,
        on_progress,
    );
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part_path);
        return Err(e);
    }
    if cancel.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&part_path);
        return Err("已取消下载".into());
    }

    on_extracting();
    let staged_exe = staged_binary_path(&current_exe);
    let _ = std::fs::remove_file(&staged_exe);

    let lower = release.asset_name.to_ascii_lowercase();
    let stage_res = if lower.ends_with(".zip") {
        extract_exe_from_zip(&part_path, &staged_exe)
    } else if lower.ends_with(".exe") {
        verify_pe_file(&part_path).and_then(|()| {
            std::fs::copy(&part_path, &staged_exe)
                .map(drop)
                .map_err(|e| format!("复制更新程序失败: {e}"))
        })
    } else {
        Err(format!("不支持的更新包类型: {}", release.asset_name))
    };

    let _ = std::fs::remove_file(&part_path);
    stage_res?;
    Ok(staged_exe)
}

fn old_binary_path(current_exe: &Path) -> PathBuf {
    let mut name = current_exe
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "saside.exe".into());
    name.push(".old");
    current_exe.with_file_name(name)
}

fn staged_binary_path(current_exe: &Path) -> PathBuf {
    let mut name = current_exe
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "saside.exe".into());
    name.push(".new");
    current_exe.with_file_name(name)
}

/// 启动时静默清理上次自动更新遗留的 `.old` / `.new` 文件。
pub fn cleanup_old_binary() {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    let old = old_binary_path(&current_exe);
    if old.exists() {
        let _ = std::fs::remove_file(old);
    }
    let staged = staged_binary_path(&current_exe);
    if staged.exists() {
        let _ = std::fs::remove_file(staged);
    }
}

/// Windows 下正在运行的 EXE 允许被重命名，因此先将旧 EXE 改名为 `.old`，再将新 EXE 改名为原名；若第二步失败则回滚。
pub fn swap_binary(current_exe: &Path, staged_exe: &Path) -> Result<PathBuf, String> {
    if !staged_exe.exists() {
        return Err("更新文件不存在，请重新下载".into());
    }
    let old = old_binary_path(current_exe);
    if old.exists() {
        let _ = std::fs::remove_file(&old);
    }
    std::fs::rename(current_exe, &old)
        .map_err(|e| format!("无法备份当前程序（{}）: {e}", old.display()))?;
    if let Err(e) = std::fs::rename(staged_exe, current_exe) {
        let _ = std::fs::rename(&old, current_exe);
        return Err(format!("替换为新版本程序失败，已自动回滚: {e}"));
    }
    Ok(old)
}

pub fn apply_and_spawn_restart(
    staged_exe: &Path,
    workspace_dir: Option<&Path>,
) -> Result<(), String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    swap_binary(&current_exe, staged_exe)?;
    let mut cmd = std::process::Command::new(&current_exe);
    if let Some(dir) = workspace_dir.filter(|p| p.is_dir()) {
        cmd.arg(dir);
    }
    cmd.spawn()
        .map_err(|e| format!("新版本已就绪，但自动启动失败，请手动打开程序: {e}"))?;
    Ok(())
}

pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("仅支持打开 http/https 链接".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{PCWSTR, w};

        let url_w: Vec<u16> = std::ffi::OsStr::new(trimmed)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let hinst = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(url_w.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        let code = hinst.0 as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(format!("打开浏览器失败（错误码 {code}）"))
        }
    }
    #[cfg(not(windows))]
    {
        Err("当前平台不支持自动打开浏览器".into())
    }
}

#[cfg(windows)]
mod http {
    use std::ffi::c_void;
    use std::io::Write as _;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use windows::Win32::Networking::WinHttp::{
        URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
        WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3,
        WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_REDIRECT_POLICY,
        WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
        WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
        WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
        WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
        WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::{PCWSTR, PWSTR, w};

    struct HInternet(*mut c_void);

    impl HInternet {
        fn new(raw: *mut c_void, ctx: &str) -> Result<Self, String> {
            if raw.is_null() {
                Err(format!("{ctx} 失败: {}", std::io::Error::last_os_error()))
            } else {
                Ok(Self(raw))
            }
        }
    }

    impl Drop for HInternet {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn env_proxy() -> Option<String> {
        std::env::var("HTTPS_PROXY")
            .or_else(|_| std::env::var("https_proxy"))
            .or_else(|_| std::env::var("HTTP_PROXY"))
            .or_else(|_| std::env::var("http_proxy"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.strip_prefix("http://")
                    .or_else(|| s.strip_prefix("https://"))
                    .unwrap_or(&s)
                    .trim_end_matches('/')
                    .to_string()
            })
    }

    fn open_session() -> Result<HInternet, String> {
        let agent = to_wide_null(&format!("saside/{}", super::CURRENT_VERSION));
        let raw = if let Some(proxy) = env_proxy() {
            let proxy_w = to_wide_null(&proxy);
            unsafe {
                WinHttpOpen(
                    PCWSTR(agent.as_ptr()),
                    WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                    PCWSTR(proxy_w.as_ptr()),
                    PCWSTR::null(),
                    0,
                )
            }
        } else {
            let auto = unsafe {
                WinHttpOpen(
                    PCWSTR(agent.as_ptr()),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                )
            };
            if !auto.is_null() {
                auto
            } else {
                unsafe {
                    WinHttpOpen(
                        PCWSTR(agent.as_ptr()),
                        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                        PCWSTR::null(),
                        PCWSTR::null(),
                        0,
                    )
                }
            }
        };
        let session = HInternet::new(raw, "WinHttpOpen")?;
        unsafe {
            let _ = WinHttpSetTimeouts(session.0, 10_000, 15_000, 15_000, 30_000);
            let tls12_13 = (WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3)
                .to_ne_bytes();
            if WinHttpSetOption(Some(session.0), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&tls12_13))
                .is_err()
            {
                let tls12 = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2.to_ne_bytes();
                let _ = WinHttpSetOption(
                    Some(session.0),
                    WINHTTP_OPTION_SECURE_PROTOCOLS,
                    Some(&tls12),
                );
            }
        }
        Ok(session)
    }

    struct ParsedUrl {
        host: String,
        port: u16,
        path: String,
        secure: bool,
    }

    fn crack_url(url: &str) -> Result<ParsedUrl, String> {
        let url_w: Vec<u16> = url.encode_utf16().collect();
        let mut scheme = vec![0u16; 16];
        let mut host = vec![0u16; 256];
        let mut path = vec![0u16; 2048];
        let mut extra = vec![0u16; 2048];
        let mut comps = URL_COMPONENTS {
            dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
            lpszScheme: PWSTR(scheme.as_mut_ptr()),
            dwSchemeLength: scheme.len() as u32,
            lpszHostName: PWSTR(host.as_mut_ptr()),
            dwHostNameLength: host.len() as u32,
            lpszUrlPath: PWSTR(path.as_mut_ptr()),
            dwUrlPathLength: path.len() as u32,
            lpszExtraInfo: PWSTR(extra.as_mut_ptr()),
            dwExtraInfoLength: extra.len() as u32,
            ..Default::default()
        };
        unsafe { WinHttpCrackUrl(&url_w, 0, &mut comps) }
            .map_err(|e| format!("解析 URL 失败 ({url}): {e}"))?;

        let scheme_str = String::from_utf16_lossy(&scheme[..comps.dwSchemeLength as usize]);
        let host_str = String::from_utf16_lossy(&host[..comps.dwHostNameLength as usize]);
        let mut full_path = String::from_utf16_lossy(&path[..comps.dwUrlPathLength as usize]);
        full_path.push_str(&String::from_utf16_lossy(
            &extra[..comps.dwExtraInfoLength as usize],
        ));
        if full_path.is_empty() {
            full_path.push('/');
        }
        Ok(ParsedUrl {
            host: host_str,
            port: comps.nPort,
            path: full_path,
            secure: scheme_str.eq_ignore_ascii_case("https"),
        })
    }

    fn query_status_code(request: *mut c_void) -> Result<u32, String> {
        let mut status: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut index = 0u32;
        unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut size,
                &mut index,
            )
        }
        .map_err(|e| format!("读取 HTTP 状态码失败: {e}"))?;
        Ok(status)
    }

    fn query_header_string(request: *mut c_void, header_id: u32) -> Option<String> {
        let mut size: u32 = 0;
        let mut index = 0u32;
        let _ = unsafe {
            WinHttpQueryHeaders(request, header_id, PCWSTR::null(), None, &mut size, &mut index)
        };
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize / 2) + 1];
        let mut actual_size = (buf.len() * 2) as u32;
        let mut index = 0u32;
        unsafe {
            WinHttpQueryHeaders(
                request,
                header_id,
                PCWSTR::null(),
                Some(buf.as_mut_ptr().cast()),
                &mut actual_size,
                &mut index,
            )
        }
        .ok()?;
        let len = (actual_size as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]).trim_end_matches('\0').trim().to_string())
    }

    fn send_get(
        session: &HInternet,
        url: &str,
        extra_headers: &str,
        follow_redirects: bool,
    ) -> Result<(HInternet, HInternet, u32), String> {
        let parsed = crack_url(url)?;
        let host_w = to_wide_null(&parsed.host);
        let path_w = to_wide_null(&parsed.path);
        let conn = HInternet::new(
            unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) },
            "WinHttpConnect",
        )?;
        let flags = if parsed.secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req = HInternet::new(
            unsafe {
                WinHttpOpenRequest(
                    conn.0,
                    w!("GET"),
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    core::ptr::null(),
                    flags,
                )
            },
            "WinHttpOpenRequest",
        )?;
        let policy = if follow_redirects {
            WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS
        } else {
            WINHTTP_OPTION_REDIRECT_POLICY_NEVER
        }
        .to_ne_bytes();
        unsafe {
            let _ = WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy));
        }

        let headers_w: Vec<u16> = extra_headers.encode_utf16().collect();
        let headers_opt = if headers_w.is_empty() {
            None
        } else {
            Some(headers_w.as_slice())
        };
        unsafe { WinHttpSendRequest(req.0, headers_opt, None, 0, 0, 0) }
            .map_err(|e| format!("网络请求失败: {e}"))?;
        unsafe { WinHttpReceiveResponse(req.0, core::ptr::null_mut()) }
            .map_err(|e| format!("接收响应失败: {e}"))?;
        let status = query_status_code(req.0)?;
        Ok((conn, req, status))
    }

    pub fn get_text(
        url: &str,
        extra_headers: &str,
        follow_redirects: bool,
    ) -> Result<(u32, Option<String>, String), String> {
        let session = open_session()?;
        let (_conn, req, status) = send_get(&session, url, extra_headers, follow_redirects)?;
        let location = query_header_string(req.0, WINHTTP_QUERY_LOCATION);
        let mut body = Vec::new();
        loop {
            let mut avail = 0u32;
            unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) }
                .map_err(|e| format!("读取响应大小失败: {e}"))?;
            if avail == 0 {
                break;
            }
            let chunk_len = avail.min(64 * 1024) as usize;
            let mut buf = vec![0u8; chunk_len];
            let mut read = 0u32;
            unsafe { WinHttpReadData(req.0, buf.as_mut_ptr().cast(), chunk_len as u32, &mut read) }
                .map_err(|e| format!("读取响应内容失败: {e}"))?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&buf[..read as usize]);
        }
        Ok((status, location, String::from_utf8_lossy(&body).into_owned()))
    }

    pub fn download_to_file(
        url: &str,
        dest: &Path,
        fallback_total: Option<u64>,
        cancel: &AtomicBool,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<(), String> {
        let session = open_session()?;
        unsafe {
            let _ = WinHttpSetTimeouts(session.0, 10_000, 20_000, 20_000, 60_000);
        }
        let (_conn, req, status) = send_get(&session, url, "", true)?;
        if status != 200 {
            return Err(format!("下载更新包失败（HTTP {status}）"));
        }
        let total = query_header_string(req.0, WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0)
            .or(fallback_total);

        let mut file = std::fs::File::create(dest)
            .map_err(|e| format!("创建临时下载文件失败: {e}"))?;
        let mut received = 0u64;
        let mut last_emit = Instant::now()
            .checked_sub(Duration::from_millis(200))
            .unwrap_or_else(Instant::now);
        let mut buf = vec![0u8; 64 * 1024];
        on_progress(0, total);

        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("已取消下载".into());
            }
            let mut read = 0u32;
            unsafe { WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut read) }
                .map_err(|e| format!("下载数据中断: {e}"))?;
            if read == 0 {
                break;
            }
            file.write_all(&buf[..read as usize])
                .map_err(|e| format!("写入下载文件失败: {e}"))?;
            received += read as u64;
            if last_emit.elapsed() >= Duration::from_millis(80) {
                on_progress(received, total);
                last_emit = Instant::now();
            }
        }
        file.flush()
            .map_err(|e| format!("刷新下载文件失败: {e}"))?;
        on_progress(received, total.or(Some(received)));
        Ok(())
    }
}

#[cfg(not(windows))]
mod http {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    pub fn get_text(
        _url: &str,
        _extra_headers: &str,
        _follow_redirects: bool,
    ) -> Result<(u32, Option<String>, String), String> {
        Err("当前平台暂不支持 WinHTTP 自动更新".into())
    }

    pub fn download_to_file(
        _url: &str,
        _dest: &Path,
        _fallback_total: Option<u64>,
        _cancel: &AtomicBool,
        _on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<(), String> {
        Err("当前平台暂不支持 WinHTTP 自动更新".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_test_zip(entries: &[(&str, u16, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut cd = Vec::new();
        for (name, method, raw_data) in entries {
            let local_offset = zip.len() as u32;
            let crc = crc32fast::hash(raw_data);
            let comp_data = match *method {
                0 => raw_data.to_vec(),
                8 => {
                    let mut enc = flate2::write::DeflateEncoder::new(
                        Vec::new(),
                        flate2::Compression::default(),
                    );
                    enc.write_all(raw_data).unwrap();
                    enc.finish().unwrap()
                }
                _ => panic!("unsupported"),
            };
            let name_bytes = name.as_bytes();
            zip.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&method.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&(comp_data.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(raw_data.len() as u32).to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(&comp_data);

            cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(comp_data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(raw_data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }
        let cd_offset = zip.len() as u32;
        let cd_size = cd.len() as u32;
        zip.extend_from_slice(&cd);
        zip.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    #[test]
    fn semver_parsing_and_ordering() {
        assert!(is_newer_version("0.1.12", "v0.1.13"));
        assert!(is_newer_version("0.1.12", "0.2.0"));
        assert!(is_newer_version("0.1.12", "1.0"));
        assert!(is_newer_version("0.1.12-alpha.1", "0.1.12"));
        assert!(!is_newer_version("0.1.12", "v0.1.12"));
        assert!(!is_newer_version("0.1.12", "0.1.11"));
        assert!(!is_newer_version("0.1.12", "0.1.12-beta.1"));
        assert!(!is_newer_version("0.1.12", "not-a-version"));
    }

    #[test]
    fn parse_github_release_json_selects_windows_x64_zip() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "name": "SAS IDE v0.2.0",
            "body": "- 新增自动更新",
            "html_url": "https://github.com/fzxbl237/saside/releases/tag/v0.2.0",
            "published_at": "2026-12-28T00:00:00Z",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "saside-v0.2.0-linux-x64.tar.gz",
                    "browser_download_url": "https://example.com/linux.tar.gz",
                    "size": 100
                },
                {
                    "name": "saside-v0.2.0-windows-x64.zip",
                    "browser_download_url": "https://example.com/win.zip",
                    "size": 11940837
                }
            ]
        }"#;
        let info = parse_github_release_json(json).unwrap();
        assert_eq!(info.tag_name, "v0.2.0");
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.asset_name, "saside-v0.2.0-windows-x64.zip");
        assert_eq!(info.asset_size, Some(11940837));
    }

    #[test]
    fn release_from_redirect_url_constructs_standard_asset() {
        let info = release_from_redirect_url(
            "fzxbl237/saside",
            "https://github.com/fzxbl237/saside/releases/tag/v0.1.13",
        )
        .unwrap();
        assert_eq!(info.tag_name, "v0.1.13");
        assert_eq!(info.version, "0.1.13");
        assert_eq!(info.asset_name, "saside-v0.1.13-windows-x64.zip");
        assert_eq!(
            info.download_url,
            "https://github.com/fzxbl237/saside/releases/download/v0.1.13/saside-v0.1.13-windows-x64.zip"
        );
    }

    #[test]
    fn extract_exe_from_zip_supports_stored_and_deflate_and_validates_crc_and_mz() {
        let dir = tempfile::tempdir().unwrap();
        let fake_exe = b"MZ\x90\x00test-binary-payload-1234567890";

        for method in [0u16, 8u16] {
            let zip_bytes = build_test_zip(&[("saside.exe", method, fake_exe)]);
            let zip_path = dir.path().join(format!("upd_{method}.zip"));
            let out_path = dir.path().join(format!("out_{method}.exe"));
            std::fs::write(&zip_path, &zip_bytes).unwrap();
            extract_exe_from_zip(&zip_path, &out_path).unwrap();
            assert_eq!(std::fs::read(&out_path).unwrap(), fake_exe);
        }

        // 无 MZ 头应被拒绝
        let bad_zip = build_test_zip(&[("saside.exe", 8, b"NOT_A_PE_FILE")]);
        let bad_path = dir.path().join("bad.zip");
        let bad_out = dir.path().join("bad.exe");
        std::fs::write(&bad_path, &bad_zip).unwrap();
        assert!(extract_exe_from_zip(&bad_path, &bad_out).is_err());
        assert!(!bad_out.exists());

        // 损坏 CRC 应被拒绝
        let mut corrupt_zip = build_test_zip(&[("saside.exe", 0, fake_exe)]);
        let payload_pos = corrupt_zip
            .windows(fake_exe.len())
            .position(|w| w == fake_exe)
            .unwrap();
        corrupt_zip[payload_pos + 5] ^= 0xFF;
        let corrupt_path = dir.path().join("corrupt.zip");
        let corrupt_out = dir.path().join("corrupt.exe");
        std::fs::write(&corrupt_path, &corrupt_zip).unwrap();
        assert!(extract_exe_from_zip(&corrupt_path, &corrupt_out).is_err());
        assert!(!corrupt_out.exists());
    }

    #[test]
    fn swap_binary_replaces_and_rolls_back_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let cur = dir.path().join("saside.exe");
        let staged = dir.path().join("saside.exe.new");
        std::fs::write(&cur, b"OLD").unwrap();
        std::fs::write(&staged, b"NEW").unwrap();

        let old = swap_binary(&cur, &staged).unwrap();
        assert_eq!(std::fs::read(&cur).unwrap(), b"NEW");
        assert_eq!(std::fs::read(&old).unwrap(), b"OLD");
        assert!(!staged.exists());

        // 目标不存在的 staged 应报错且不破坏 cur
        assert!(swap_binary(&cur, &dir.path().join("missing.new")).is_err());
        assert_eq!(std::fs::read(&cur).unwrap(), b"NEW");
    }
}
