//! 在独立 STA 线程上托管 SAS 9.4 工作区（经 COM 对象管理器），
//! 并通过通道与 UI 线程通信。

use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender as AsyncSender};
use windows::Win32::System::Com::IDispatch;

use super::com::{self, Var};

#[derive(Clone, Debug, Default)]
pub struct DatasetInfo {
    pub lib: String,
    pub name: String,
    pub label: String,
    pub nobs: u64,
    pub nvar: usize,
    pub updated: bool,
}

#[derive(Clone, Debug, Default)]
pub struct LibraryInfo {
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct DatasetPayload {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Clone, Debug)]
pub struct ConnectionConfig {
    pub host: String,
    pub protocol: i32,
    pub port: i32,
    pub user: String,
    pub password: String,
}

impl ConnectionConfig {
    pub fn from_env() -> Self {
        let env_var = |key: &str| {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self {
            host: env_var("SASIDE_SAS_HOST").unwrap_or_else(|| "localhost".to_string()),
            protocol: env_var("SASIDE_SAS_PROTOCOL")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            port: env_var("SASIDE_SAS_PORT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            user: env_var("SASIDE_SAS_USER").unwrap_or_default(),
            password: env_var("SASIDE_SAS_PASSWORD").unwrap_or_default(),
        }
    }

    pub fn iom(host: String, port: i32, user: String, password: String) -> Self {
        Self { host: host.trim().to_string(), protocol: 2, port, user, password }
    }

    pub fn is_local_default(&self) -> bool {
        self.host == "localhost" && self.protocol == 0 && self.port == 0
    }
}

#[derive(Clone, Debug)]
pub enum EngineEvent {
    WorkspaceReady { info: String, libraries: Vec<LibraryInfo> },
    WorkspaceFailed(String),
    ConnectFailed { error: String, still_connected: Option<String> },
    RunStarted,
    RunFinished {
        log: String,
        listing: String,
        elapsed: Duration,
        datasets: Vec<DatasetInfo>,
        libraries: Vec<LibraryInfo>,
    },
    RunFailed(String),
    DatasetLoaded { lib: String, name: String, result: Result<DatasetPayload, String> },
    LibraryMembers { lib: String, result: Result<Vec<DatasetInfo>, String> },
    Stopped,
}

enum Command {
    Start,
    Connect { config: ConnectionConfig },
    Submit { code: String },
    LoadDataset { lib: String, name: String, max_rows: u64 },
    LoadLibrary { lib: String },
    Cancel,
    Shutdown,
}

pub struct EngineHandle {
    tx: Sender<Command>,
    events: Receiver<EngineEvent>,
}

impl EngineHandle {
    pub fn spawn() -> Self {
        let (tx, cmd_rx) = mpsc::channel::<Command>();
        let (ev_tx, ev_rx) = async_channel::unbounded::<EngineEvent>();
        thread::Builder::new()
            .name("sas-engine".to_string())
            .spawn(move || worker(cmd_rx, ev_tx))
            .expect("无法创建 SAS 引擎线程");
        Self { tx, events: ev_rx }
    }

    pub fn start(&self) {
        let _ = self.tx.send(Command::Start);
    }

    pub fn connect(&self, config: ConnectionConfig) {
        let _ = self.tx.send(Command::Connect { config });
    }

    pub fn submit(&self, code: String) {
        let _ = self.tx.send(Command::Submit { code });
    }

    pub fn load_dataset(&self, lib: &str, name: &str, max_rows: u64) {
        let _ = self.tx.send(Command::LoadDataset {
            lib: lib.to_string(),
            name: name.to_string(),
            max_rows,
        });
    }

    pub fn load_library(&self, lib: &str) {
        let _ = self.tx.send(Command::LoadLibrary { lib: lib.to_string() });
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(Command::Cancel);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(Command::Shutdown);
    }

    pub fn events(&self) -> Receiver<EngineEvent> {
        self.events.clone()
    }
}

#[derive(Clone, Debug)]
struct DatasetMeta {
    lib: String,
    name: String,
    label: String,
    nobs: u64,
    nvar: usize,
    modate: String,
}

struct Workspace {
    workspace: IDispatch,
    language: IDispatch,
    datasets: Vec<DatasetMeta>,
}

fn worker(cmd_rx: mpsc::Receiver<Command>, ev_tx: AsyncSender<EngineEvent>) {
    if let Err(e) = com::init_com() {
        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceFailed(e));
        return;
    }
    {
        let mut ws: Option<Workspace> = None;
        let mut config = ConnectionConfig::from_env();
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                Command::Start => match ensure_workspace(&mut ws, &config) {
                    Ok(()) => {
                        let libraries = ws
                            .as_ref()
                            .and_then(|w| query_libraries(&w.language).ok())
                            .unwrap_or_default();
                        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                            info: workspace_info(&config),
                            libraries,
                        });
                    }
                    Err(e) => {
                        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceFailed(e));
                    }
                },
                Command::Connect { config: new_config } => {
                    match create_workspace(&new_config) {
                        Ok(created) => {
                            clear_startup_output(&created.language);
                            if let Some(old) = ws.take() {
                                let _ = com::call_method(&old.workspace, "Close", &[]);
                            }
                            ws = Some(created);
                            config = new_config;
                            let libraries = ws
                                .as_ref()
                                .and_then(|w| query_libraries(&w.language).ok())
                                .unwrap_or_default();
                            let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                                info: workspace_info(&config),
                                libraries,
                            });
                        }
                        Err(error) => {
                            let still_connected =
                                ws.as_ref().map(|_| workspace_info(&config));
                            let _ = ev_tx.send_blocking(EngineEvent::ConnectFailed {
                                error,
                                still_connected,
                            });
                        }
                    }
                }
                Command::Submit { code } => {
                    if ws.is_none() {
                        if let Err(e) = ensure_workspace(&mut ws, &config) {
                            let _ = ev_tx.send_blocking(EngineEvent::RunFailed(format!(
                                "SAS 工作区尚未就绪: {e}"
                            )));
                            continue;
                        }
                        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                            info: workspace_info(&config),
                            libraries: ws
                                .as_ref()
                                .and_then(|w| query_libraries(&w.language).ok())
                                .unwrap_or_default(),
                        });
                    }
                    let Some(w) = ws.as_mut() else { continue };
                    let _ = ev_tx.send_blocking(EngineEvent::RunStarted);
                    let start = Instant::now();
                    match com::call_method(&w.language, "Submit", &[Var::bstr(&code)]) {
                        Ok(_) => {
                            let elapsed = start.elapsed();
                            let (log, listing) = collect_output(&w.language);
                            let datasets = refresh_datasets(&w.language, &mut w.datasets);
                            let libraries = query_libraries(&w.language).unwrap_or_default();
                            let _ = ev_tx.send_blocking(EngineEvent::RunFinished {
                                log,
                                listing,
                                elapsed,
                                datasets,
                                libraries,
                            });
                        }
                        Err(e) => {
                            let _ = ev_tx.send_blocking(EngineEvent::RunFailed(e));
                        }
                    }
                }
                Command::LoadDataset { lib, name, max_rows } => {
                    if ws.is_none() {
                        let failed = match ensure_workspace(&mut ws, &config) {
                            Ok(()) => None,
                            Err(e) => Some(format!("SAS 工作区尚未就绪: {e}")),
                        };
                        if let Some(msg) = failed {
                            let _ = ev_tx.send_blocking(EngineEvent::DatasetLoaded {
                                lib,
                                name,
                                result: Err(msg),
                            });
                            continue;
                        }
                    }
                    let Some(w) = ws.as_ref() else { continue };
                    let result = export_dataset(&w.language, &lib, &name, max_rows);
                    let _ = ev_tx.send_blocking(EngineEvent::DatasetLoaded { lib, name, result });
                }
                Command::LoadLibrary { lib } => {
                    if ws.is_none() {
                        let failed = match ensure_workspace(&mut ws, &config) {
                            Ok(()) => None,
                            Err(e) => Some(format!("SAS 工作区尚未就绪: {e}")),
                        };
                        if let Some(msg) = failed {
                            let _ = ev_tx.send_blocking(EngineEvent::LibraryMembers {
                                lib,
                                result: Err(msg),
                            });
                            continue;
                        }
                    }
                    let Some(w) = ws.as_ref() else { continue };
                    let result = query_library_datasets(&w.language, &lib);
                    let _ = ev_tx.send_blocking(EngineEvent::LibraryMembers { lib, result });
                }
                Command::Cancel => {
                    if let Some(w) = ws.as_ref() {
                        let _ = com::call_method(&w.language, "Cancel", &[]);
                    }
                }
                Command::Shutdown => {
                    if let Some(w) = ws.take() {
                        let _ = com::call_method(&w.workspace, "Close", &[]);
                    }
                    let _ = ev_tx.send_blocking(EngineEvent::Stopped);
                    break;
                }
            }
        }
        // ws 在离开作用域时释放全部 COM 引用，然后才反初始化 COM。
    }
    com::uninit_com();
}

fn ensure_workspace(ws: &mut Option<Workspace>, config: &ConnectionConfig) -> Result<(), String> {
    if ws.is_some() {
        return Ok(());
    }
    let created = create_workspace(config)?;
    clear_startup_output(&created.language);
    *ws = Some(created);
    Ok(())
}

fn workspace_info(config: &ConnectionConfig) -> String {
    if config.is_local_default() {
        "SAS 9.4 本地工作区已连接（COM 对象管理器）".to_string()
    } else if config.protocol == 2 {
        format!("SAS 9.4 工作区已连接（IOM {}:{}）", config.host, config.port)
    } else {
        format!("SAS 9.4 工作区已连接（{}）", config.host)
    }
}

fn create_workspace(config: &ConnectionConfig) -> Result<Workspace, String> {
    let host = &config.host;
    let protocol = config.protocol;
    let port = config.port;
    let user = &config.user;
    let password = &config.password;

    let factory = com::create_dispatch("SASObjectManager.ObjectFactory")?;
    let server_def = com::create_dispatch("SASObjectManager.ServerDef")?;
    com::put_property(&server_def, "MachineDNSName", Var::bstr(host))?;
    com::put_property(&server_def, "Protocol", Var::i4(protocol))?;
    com::put_property(&server_def, "Port", Var::i4(port))?;
    let conn = format!("主机={host}, 协议={protocol}, 端口={port}");
    let ws_var = com::call_method(
        &factory,
        "CreateObjectByServer",
        &[
            Var::bstr("SASIDE"),
            Var::boolean(true),
            Var::dispatch(&server_def),
            Var::bstr(user),
            Var::bstr(password),
        ],
    )
    .map_err(|e| {
        if config.is_local_default() {
            format!(
                "{e} [{conn}]。\n请确认本机已安装并授权与当前 64 位程序匹配的 SAS 9.4 本地工作区提供程序；\
                 若 SAS EG 连接的是远程工作区服务器，可打开“运行 → SAS IOM 连接配置…”填写地址、端口、用户名和密码，\
                 或设置环境变量 SASIDE_SAS_HOST / SASIDE_SAS_PROTOCOL=2 / SASIDE_SAS_PORT / \
                 SASIDE_SAS_USER / SASIDE_SAS_PASSWORD 后重试"
            )
        } else {
            format!("{e} [{conn}]")
        }
    })?;
    let workspace = ws_var.as_dispatch()?;
    let language = com::get_property(&workspace, "LanguageService")?.as_dispatch()?;
    Ok(Workspace { workspace, language, datasets: Vec::new() })
}

/// 启动时 SAS 会自动写入版权与初始化日志，先清空避免污染首次运行输出。
fn clear_startup_output(language: &IDispatch) {
    for _ in 0..6 {
        match call_retry(language, "FlushLog", 300) {
            Ok(s) if s.is_empty() => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    for _ in 0..4 {
        match call_retry(language, "FlushList", 150) {
            Ok(s) if s.is_empty() => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }
}

/// 反复读取日志与 Listing 直到为空。FlushLog 偶发在 SAS 内部写日志的瞬间报转换错误，这里做重试。
fn collect_output(language: &IDispatch) -> (String, String) {
    let mut log = String::new();
    let mut idle = 0;
    let mut timeout = 2000;
    for _ in 0..600 {
        match call_retry(language, "FlushLog", timeout) {
            Ok(chunk) => {
                if chunk.is_empty() {
                    idle += 1;
                    if idle >= 2 {
                        break;
                    }
                } else {
                    log.push_str(&chunk);
                    idle = 0;
                }
            }
            Err(e) => {
                if log.is_empty() {
                    log.push_str(&format!("[SASIDE] 读取 SAS 日志失败: {e}\n"));
                }
                break;
            }
        }
        timeout = 80;
    }

    let mut listing = String::new();
    for _ in 0..200 {
        match call_retry(language, "FlushList", 200) {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => listing.push_str(&chunk),
            Err(_) => break,
        }
    }
    (log, listing)
}

fn call_retry(language: &IDispatch, method: &str, timeout_ms: i32) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 0..4 {
        match com::call_method(language, method, &[Var::i4(timeout_ms)]) {
            Ok(v) => return Ok(v.as_bstr().unwrap_or_default()),
            Err(e) => {
                last_err = e;
                if attempt < 3 {
                    thread::sleep(Duration::from_millis(150));
                }
            }
        }
    }
    Err(last_err)
}

fn temp_file(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("saside-{}-{}.csv", tag, std::process::id()))
}

fn sas_quote(s: &str) -> String {
    s.replace('\'', "''")
}

fn valid_sas_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    s.chars().count() <= 64 && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn parse_uint(s: &str) -> u64 {
    let s = s.trim();
    s.parse::<u64>()
        .ok()
        .or_else(|| s.parse::<f64>().ok().map(|v| v.max(0.0) as u64))
        .unwrap_or(0)
}

/// 读取 sashelp.vtable 中的用户数据集元数据（写入临时 CSV 再解析，避免依赖不稳定的 COM 集合遍历）。
fn query_datasets(language: &IDispatch) -> Result<Vec<DatasetMeta>, String> {
    let path = temp_file("meta");
    let _ = std::fs::remove_file(&path);
    let code = format!(
        "data _null_; file '{p}' dsd lrecl=32767; if _n_ = 1 then put \"libname,memname,memlabel,nobs,nvar,crdate,modate\"; \
         set sashelp.vtable end=last; where memtype=\"DATA\" and libname not in (\"SASHELP\",\"SASUSER\",\"SASMSG\",\"MAPS\",\"MAPSGFK\",\"MAPSSAS\"); \
         put libname memname memlabel nobs nvar crdate :datetime19. modate :datetime19.; run;",
        p = sas_quote(&path.to_string_lossy())
    );
    com::call_method(language, "Submit", &[Var::bstr(&code)])
        .map_err(|e| format!("查询数据集元数据失败: {e}"))?;
    let _ = collect_output(language);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取数据集元数据失败: {e}"))?;
    let _ = std::fs::remove_file(&path);
    let rows = parse_csv(&text);
    let mut out = Vec::new();
    for row in rows.into_iter().skip(1) {
        if row.len() < 7 {
            continue;
        }
        let lib = row[0].trim().to_string();
        let name = row[1].trim().to_string();
        if lib.is_empty() || name.is_empty() {
            continue;
        }
        out.push(DatasetMeta {
            lib,
            name,
            label: row[2].trim().to_string(),
            nobs: parse_uint(&row[3]),
            nvar: parse_uint(&row[4]) as usize,
            modate: row[6].trim().to_string(),
        });
    }
    Ok(out)
}

/// 列出当前 SAS 会话中的全部逻辑库（来自 sashelp.vslib）。
fn query_libraries(language: &IDispatch) -> Result<Vec<LibraryInfo>, String> {
    let path = temp_file("libs");
    let _ = std::fs::remove_file(&path);
    let code = format!(
        "data _null_; file '{p}' dsd lrecl=32767; if _n_ = 1 then put \"libname\"; \
         set sashelp.vslib; put libname; run;",
        p = sas_quote(&path.to_string_lossy())
    );
    com::call_method(language, "Submit", &[Var::bstr(&code)])
        .map_err(|e| format!("查询逻辑库失败: {e}"))?;
    let _ = collect_output(language);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取逻辑库失败: {e}"))?;
    let _ = std::fs::remove_file(&path);
    let mut libs: Vec<LibraryInfo> = parse_csv(&text)
        .into_iter()
        .skip(1)
        .filter_map(|row| {
            let name = row.first()?.trim().to_string();
            if name.is_empty() {
                None
            } else {
                Some(LibraryInfo { name })
            }
        })
        .collect();
    libs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(libs)
}

/// 查询指定逻辑库下的数据集成员（来自 sashelp.vtable），按名称排序。
fn query_library_datasets(language: &IDispatch, lib: &str) -> Result<Vec<DatasetInfo>, String> {
    if !valid_sas_name(lib) {
        return Err(format!("无效的逻辑库名: {lib}"));
    }
    let lib_up = lib.to_ascii_uppercase();
    let path = temp_file("libmembers");
    let _ = std::fs::remove_file(&path);
    let code = format!(
        "data _null_; file '{p}' dsd lrecl=32767; if _n_ = 1 then put \"memname,memlabel,nobs,nvar\"; \
         set sashelp.vtable end=last; where memtype=\"DATA\" and libname=\"{lib}\"; \
         put memname memlabel nobs nvar; run;",
        p = sas_quote(&path.to_string_lossy()),
        lib = sas_quote(&lib_up)
    );
    com::call_method(language, "Submit", &[Var::bstr(&code)])
        .map_err(|e| format!("查询逻辑库 {lib_up} 失败: {e}"))?;
    let _ = collect_output(language);
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("读取逻辑库 {lib_up} 失败: {e}"))?;
    let _ = std::fs::remove_file(&path);
    let mut out: Vec<DatasetInfo> = Vec::new();
    for row in parse_csv(&text).into_iter().skip(1) {
        if row.len() < 4 {
            continue;
        }
        let name = row[0].trim().to_string();
        if name.is_empty() {
            continue;
        }
        out.push(DatasetInfo {
            lib: lib_up.clone(),
            name,
            label: row[1].trim().to_string(),
            nobs: parse_uint(&row[2]),
            nvar: parse_uint(&row[3]) as usize,
            updated: false,
        });
    }
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

/// 与上次运行时的元数据快照比较，标出本次新建或更新的数据集。
fn refresh_datasets(language: &IDispatch, snapshot: &mut Vec<DatasetMeta>) -> Vec<DatasetInfo> {
    let meta = match query_datasets(language) {
        Ok(m) => m,
        Err(_) => snapshot.clone(),
    };
    let mut out: Vec<DatasetInfo> = meta
        .iter()
        .map(|m| {
            let updated = match snapshot.iter().find(|o| {
                o.lib.eq_ignore_ascii_case(&m.lib) && o.name.eq_ignore_ascii_case(&m.name)
            }) {
                None => true,
                Some(o) => {
                    o.modate != m.modate
                        || o.nobs != m.nobs
                        || o.nvar != m.nvar
                        || o.label != m.label
                }
            };
            DatasetInfo {
                lib: m.lib.clone(),
                name: m.name.clone(),
                label: m.label.clone(),
                nobs: m.nobs,
                nvar: m.nvar,
                updated,
            }
        })
        .collect();
    *snapshot = meta;
    out.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| a.lib.to_ascii_lowercase().cmp(&b.lib.to_ascii_lowercase()))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

fn first_error_line(log: &str) -> String {
    let mut lines = Vec::new();
    for line in log.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t.to_ascii_uppercase().starts_with("ERROR") || t.starts_with("错误") {
            lines.push(t.to_string());
            if lines.len() >= 2 {
                break;
            }
        }
    }
    if lines.is_empty() {
        "数据集不存在或无法读取".to_string()
    } else {
        lines.join(" ")
    }
}

/// 通过 PROC EXPORT 把数据集前 max_rows 行导出为临时 CSV，再读入内存供表格展示。
fn export_dataset(
    language: &IDispatch,
    lib: &str,
    name: &str,
    max_rows: u64,
) -> Result<DatasetPayload, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    let path = temp_file("data");
    let _ = std::fs::remove_file(&path);
    let limit = max_rows.max(1);
    let code = format!(
        "proc export data={lib}.{name}(obs={limit}) outfile='{p}' dbms=csv replace; run;",
        p = sas_quote(&path.to_string_lossy())
    );
    if let Err(e) = com::call_method(language, "Submit", &[Var::bstr(&code)]) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("导出数据集 {lib}.{name} 失败: {e}"));
    }
    let (log, _listing) = collect_output(language);
    let bytes = std::fs::read(&path).map_err(|_| {
        format!("无法打开数据集 {lib}.{name}: {}", first_error_line(&log))
    })?;
    let _ = std::fs::remove_file(&path);
    if bytes.is_empty() {
        return Err(format!("数据集 {lib}.{name} 导出失败: {}", first_error_line(&log)));
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut rows = parse_csv(&text);
    if rows.is_empty() {
        return Err(format!("数据集 {lib}.{name} 导出失败: 输出为空"));
    }
    let columns = rows.remove(0);
    Ok(DatasetPayload { columns, rows })
}

/// 极简 RFC4180 CSV 解析：支持引号字段、转义双引号、字段内逗号与换行、CRLF/LF。
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut at_field_start = true;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' if at_field_start => {
                    in_quotes = true;
                    at_field_start = false;
                }
                ',' => {
                    row.push(std::mem::take(&mut field));
                    at_field_start = true;
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    at_field_start = true;
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    at_field_start = true;
                }
                _ => {
                    field.push(c);
                    at_field_start = false;
                }
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    while rows.last().map(|r| r.len() == 1 && r[0].is_empty()).unwrap_or(false) {
        rows.pop();
    }
    rows
}

/// 无界面自检：启动工作区、提交一段 SAS 代码并打印日志/结果，返回进程退出码。
pub fn run_engine_cli(code: String) -> i32 {
    let handle = EngineHandle::spawn();
    let events = handle.events();
    handle.start();
    let mut pending = Some(code);
    loop {
        match events.recv_blocking() {
            Ok(EngineEvent::WorkspaceReady { info, .. }) => {
                println!("[engine] {info}");
                if let Some(code) = pending.take() {
                    handle.submit(code);
                }
            }
            Ok(EngineEvent::WorkspaceFailed(e)) => {
                eprintln!("[engine] 工作区创建失败: {e}");
                return 1;
            }
            Ok(EngineEvent::ConnectFailed { error, .. }) => {
                eprintln!("[engine] 连接失败: {error}");
                return 1;
            }
            Ok(EngineEvent::RunStarted) => println!("[engine] 提交 SAS 程序..."),
            Ok(EngineEvent::RunFinished {
                log,
                listing,
                elapsed,
                datasets,
                ..
            }) => {
                println!("===== SAS LOG =====\n{log}");
                if !listing.is_empty() {
                    println!("===== LISTING =====\n{listing}");
                }
                if !datasets.is_empty() {
                    println!("===== DATASETS =====");
                    for d in &datasets {
                        println!(
                            "{}.{}  nobs={} nvar={} updated={} label={}",
                            d.lib, d.name, d.nobs, d.nvar, d.updated, d.label
                        );
                    }
                }
                println!("===== 完成，用时 {} ms =====", elapsed.as_millis());
                handle.shutdown();
                return 0;
            }
            Ok(EngineEvent::DatasetLoaded { .. }) => {}
            Ok(EngineEvent::LibraryMembers { .. }) => {}
            Ok(EngineEvent::RunFailed(e)) => {
                eprintln!("[engine] 运行失败: {e}");
                return 1;
            }
            Ok(EngineEvent::Stopped) => return 0,
            Err(_) => return 0,
        }
    }
}
