//! 在独立 STA 线程上托管 SAS 9.4 工作区（经 COM 对象管理器），
//! 并通过通道与 UI 线程通信。

use std::collections::VecDeque;
use std::io::Write as _;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender as AsyncSender};
use windows::Win32::System::Com::IDispatch;

use super::com::{self, Var};

// ILanguageService::FlushLog / FlushList 的参数为 NumCharsRequested（单次最多拉取字符数）。
const FLUSH_CHARS: i32 = 32_768;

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
    WorkspaceReady { info: String, libraries: Result<Vec<LibraryInfo>, String> },
    LibrariesRefreshed(Result<Vec<LibraryInfo>, String>),
    WorkspaceFailed(String),
    ConnectFailed { error: String, still_connected: Option<String> },
    RunStarted,
    LogChunk(String),
    RunFinished {
        log: String,
        listing: String,
        elapsed: Duration,
        datasets: Result<Vec<DatasetInfo>, String>,
        libraries: Result<Vec<LibraryInfo>, String>,
    },
    RunFailed(String),
    DatasetLoaded { lib: String, name: String, result: Result<DatasetPayload, String> },
    LibraryMembers { lib: String, result: Result<Vec<DatasetInfo>, String> },
    Stopped,
}

pub(crate) enum Command {
    Start,
    Connect { config: ConnectionConfig },
    Submit { code: String },
    LoadDataset { lib: String, name: String, max_rows: u64 },
    RefreshLibraries,
    LoadLibrary { lib: String },
    Cancel,
    Shutdown,
}

pub struct EngineHandle {
    tx: Sender<Command>,
    events: Receiver<EngineEvent>,
}

impl EngineHandle {
    pub(crate) fn channels() -> (Self, mpsc::Receiver<Command>, AsyncSender<EngineEvent>) {
        let (tx, cmd_rx) = mpsc::channel();
        let (ev_tx, events) = async_channel::unbounded();
        (Self { tx, events }, cmd_rx, ev_tx)
    }

    #[cfg(test)]
    pub fn disconnected() -> Self {
        Self::channels().0
    }

    pub fn spawn() -> Self {
        let (handle, cmd_rx, ev_tx) = Self::channels();
        thread::Builder::new()
            .name("sas-engine".to_string())
            .spawn(move || worker(cmd_rx, ev_tx))
            .expect("无法创建 SAS 引擎线程");
        handle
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

    pub fn refresh_libraries(&self) -> Result<(), String> {
        self.tx.send(Command::RefreshLibraries).map_err(|_| "SAS 引擎已停止".to_string())
    }

    pub fn load_library(&self, lib: &str) -> Result<(), String> {
        self.tx.send(Command::LoadLibrary { lib: lib.to_string() })
            .map_err(|_| "SAS 引擎已停止".to_string())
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

fn user_code_arg(code: &str) -> Var {
    // IOM 会把文件开头的 BOM 当作 SAS 语句（ERROR 217-322），仅在提交时去掉它。
    Var::bstr(code.strip_prefix('\u{feff}').unwrap_or(code))
}

fn worker(cmd_rx: mpsc::Receiver<Command>, ev_tx: AsyncSender<EngineEvent>) {
    if let Err(e) = com::init_com() {
        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceFailed(e));
        return;
    }
    {
        let mut ws: Option<Workspace> = None;
        let mut config = ConnectionConfig::from_env();
        let mut deferred: VecDeque<Command> = VecDeque::new();
        while let Some(cmd) = deferred.pop_front().or_else(|| cmd_rx.recv().ok()) {
            match cmd {
                Command::Start => match ensure_workspace(&mut ws, &config) {
                    Ok(()) => {
                        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                            info: workspace_info(&config),
                            libraries: query_libraries(ws.as_ref()),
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
                            let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                                info: workspace_info(&config),
                                libraries: query_libraries(ws.as_ref()),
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
                            libraries: query_libraries(ws.as_ref()),
                        });
                    }
                    let Some(w) = ws.as_mut() else { continue };
                    let _ = ev_tx.send_blocking(EngineEvent::RunStarted);
                    let shutdown_requested = run_submit(w, &code, &cmd_rx, &mut deferred, &ev_tx);
                    if shutdown_requested {
                        if let Some(w) = ws.take() {
                            let _ = com::call_method(&w.workspace, "Close", &[]);
                        }
                        let _ = ev_tx.send_blocking(EngineEvent::Stopped);
                        break;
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
                    let result = read_dataset(&w.workspace, &lib, &name, max_rows);
                    let _ = ev_tx.send_blocking(EngineEvent::DatasetLoaded { lib, name, result });
                }
                Command::RefreshLibraries => {
                    let result = query_libraries(ws.as_ref());
                    let _ = ev_tx.send_blocking(EngineEvent::LibrariesRefreshed(result));
                }
                Command::LoadLibrary { lib } => {
                    let result = match ws.as_ref() {
                        Some(w) => query_library_datasets(&w.language, &lib),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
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

/// 确保离开作用域时把 LanguageService::Async 恢复为 false（元数据查询依赖同步模式）。
struct AsyncGuard<'a>(&'a IDispatch);

impl Drop for AsyncGuard<'_> {
    fn drop(&mut self) {
        let _ = com::put_property(self.0, "Async", Var::boolean(false));
    }
}

/// 优先以 Async=true + CILanguageEvents 流式执行并实时推送 LogChunk；
/// 若连接点或 Async 设置失败，则自动回退到同步 Submit。
/// 返回是否收到 Shutdown 命令。
fn run_submit(
    w: &mut Workspace,
    code: &str,
    cmd_rx: &mpsc::Receiver<Command>,
    deferred: &mut VecDeque<Command>,
    ev_tx: &AsyncSender<EngineEvent>,
) -> bool {
    let start = Instant::now();
    let async_setup = com::LanguageEventSubscription::attach(&w.language).and_then(|sub| {
        if let Err(e) = com::put_property(&w.language, "Async", Var::boolean(true)) {
            return Err(e);
        }
        Ok(sub)
    });

    match async_setup {
        Ok(sub) => {
            let async_guard = AsyncGuard(&w.language);
            if let Err(e) = com::call_method(&w.language, "Submit", &[user_code_arg(code)]) {
                drop(async_guard);
                drop(sub);
                let _ = ev_tx.send_blocking(EngineEvent::RunFailed(e));
                return false;
            }

            let mut listing = String::new();
            let mut cancel_at: Option<Instant> = None;
            let mut shutdown_requested = false;
            let mut flush_errors = 0u32;

            while !sub.signal().is_done() {
                com::pump_messages();

                let mut got_log = false;
                for _ in 0..16 {
                    match com::call_method(&w.language, "FlushLog", &[Var::i4(FLUSH_CHARS)]) {
                        Ok(v) => {
                            flush_errors = 0;
                            let chunk = v.as_bstr().unwrap_or_default();
                            if chunk.is_empty() {
                                break;
                            }
                            got_log = true;
                            let _ = ev_tx.send_blocking(EngineEvent::LogChunk(chunk));
                        }
                        Err(_) => {
                            // SAS 正在写入日志瞬间偶发转换异常，下一轮继续拉取。
                            flush_errors += 1;
                            break;
                        }
                    }
                }
                let _ = flush_errors;

                for _ in 0..8 {
                    match com::call_method(&w.language, "FlushList", &[Var::i4(FLUSH_CHARS)]) {
                        Ok(v) => {
                            let chunk = v.as_bstr().unwrap_or_default();
                            if chunk.is_empty() {
                                break;
                            }
                            listing.push_str(&chunk);
                        }
                        Err(_) => break,
                    }
                }

                while let Ok(cmd) = cmd_rx.try_recv() {
                    match cmd {
                        Command::Cancel => {
                            if cancel_at.is_none() {
                                let _ = com::call_method(&w.language, "Cancel", &[]);
                                cancel_at = Some(Instant::now());
                            }
                        }
                        Command::Shutdown => {
                            if cancel_at.is_none() {
                                let _ = com::call_method(&w.language, "Cancel", &[]);
                                cancel_at = Some(Instant::now());
                            }
                            shutdown_requested = true;
                        }
                        other => deferred.push_back(other),
                    }
                }

                if cancel_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(5)) {
                    break;
                }
                if !got_log && !sub.signal().is_done() {
                    com::wait_for_messages(40);
                }
            }

            let elapsed = start.elapsed();
            com::pump_messages();

            // 冲刷完成前最后残留的日志与 Listing。
            let mut idle = 0;
            for _ in 0..600 {
                match call_retry(&w.language, "FlushLog", FLUSH_CHARS) {
                    Ok(chunk) if chunk.is_empty() => {
                        idle += 1;
                        if idle >= 2 {
                            break;
                        }
                    }
                    Ok(chunk) => {
                        idle = 0;
                        let _ = ev_tx.send_blocking(EngineEvent::LogChunk(chunk));
                    }
                    Err(e) => {
                        let _ = ev_tx.send_blocking(EngineEvent::LogChunk(format!(
                            "[SASIDE] 读取 SAS 日志失败: {e}\n"
                        )));
                        break;
                    }
                }
            }
            for _ in 0..200 {
                match call_retry(&w.language, "FlushList", FLUSH_CHARS) {
                    Ok(chunk) if chunk.is_empty() => break,
                    Ok(chunk) => listing.push_str(&chunk),
                    Err(_) => break,
                }
            }

            // 必须在元数据查询前恢复同步模式并注销事件回调。
            drop(async_guard);
            drop(sub);

            if shutdown_requested {
                return true;
            }
            let libraries = query_libraries(Some(w));
            let datasets = refresh_datasets(&w.language, &mut w.datasets);
            let _ = ev_tx.send_blocking(EngineEvent::RunFinished {
                log: String::new(),
                listing,
                elapsed,
                datasets,
                libraries,
            });
            false
        }
        Err(_) => {
            let _ = com::put_property(&w.language, "Async", Var::boolean(false));
            match com::call_method(&w.language, "Submit", &[user_code_arg(code)]) {
                Ok(_) => {
                    let elapsed = start.elapsed();
                    let (log, listing) = collect_output(&w.language);
                    let libraries = query_libraries(Some(w));
                    let datasets = refresh_datasets(&w.language, &mut w.datasets);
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
            false
        }
    }
}

/// 启动时 SAS 会自动写入版权与初始化日志，先清空避免污染首次运行输出。
fn clear_startup_output(language: &IDispatch) {
    for _ in 0..6 {
        match call_retry(language, "FlushLog", FLUSH_CHARS) {
            Ok(s) if s.is_empty() => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    for _ in 0..4 {
        match call_retry(language, "FlushList", FLUSH_CHARS) {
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
    for _ in 0..600 {
        match call_retry(language, "FlushLog", FLUSH_CHARS) {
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
    }

    let mut listing = String::new();
    for _ in 0..200 {
        match call_retry(language, "FlushList", FLUSH_CHARS) {
            Ok(chunk) if chunk.is_empty() => break,
            Ok(chunk) => listing.push_str(&chunk),
            Err(_) => break,
        }
    }
    (log, listing)
}

fn call_retry(language: &IDispatch, method: &str, num_chars: i32) -> Result<String, String> {
    let mut last_err = String::new();
    for attempt in 0..4 {
        match com::call_method(language, method, &[Var::i4(num_chars)]) {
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

fn valid_sas_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    s.chars().count() <= 64 && chars.all(|c| c.is_alphanumeric() || c == '_')
}

fn parse_uint(s: &str) -> Result<u64, String> {
    // 部分远程库不提供观测数，SAS 用缺失值表示。
    let s = s.trim();
    if s == "." {
        return Ok(0);
    }
    s.parse::<u64>()
        .ok()
        .or_else(|| s.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v.max(0.0) as u64))
        .ok_or_else(|| format!("无法解析数据集统计值：{s}"))
}

/// IOM 工作区可能在另一台机器上。只通过同一会话的 LanguageService 回传元数据，
/// 不把客户端临时路径交给 SAS，也不将内部查询输出并入用户日志。
fn metadata_log(language: &IDispatch, body: &str) -> Result<String, String> {
    // SET 读到空表会立即结束当前 DATA 步，结束标记必须独立输出。
    let code = format!(
        "data _null_;\nif _n_=1 then putlog '@SI:BEGIN';\n{body}\nrun;\n\
         data _null_; putlog '@SI:END'; run;"
    );
    let submitted = com::call_method(language, "Submit", &[Var::bstr(&code)]);
    // Submit 抛出 COM 异常时也可能已经写入了内部日志。
    let log = read_metadata_log(|| call_retry(language, "FlushLog", FLUSH_CHARS));
    submitted?;
    log
}

fn read_metadata_log(mut flush: impl FnMut() -> Result<String, String>) -> Result<String, String> {
    // 一次 FlushLog 可能在任意位置断开。超限后仍排空，避免串入下一次运行。
    const MAX_METADATA: usize = 32 * 1024 * 1024;
    let mut log = String::new();
    let mut too_large = false;
    loop {
        let chunk = flush()?;
        if chunk.is_empty() {
            break;
        }
        if chunk.len() > MAX_METADATA - log.len() {
            too_large = true;
        } else if !too_large {
            log.push_str(&chunk);
        }
    }
    if too_large {
        return Err("SAS 元数据超过 32 MiB，请按库读取".into());
    }
    Ok(log)
}

fn metadata_rows(log: &str) -> Result<Vec<&str>, String> {
    let mut rows = Vec::new();
    let mut started = false;
    let mut finished = false;
    for line in log.split(['\r', '\n']) {
        // $CHAR48. 只填充普通空格，制表符和全角空格可能属于标签。
        let line = line.trim_start().trim_end_matches(' ');
        // 仅匹配行首标记，忽略 SAS 语句回显、页眉和 NOTE。
        match line.strip_prefix("@SI:") {
            Some("BEGIN") if !started => started = true,
            Some("END") if started && !finished => finished = true,
            Some("BEGIN" | "END") => return Err("SAS 元数据起止标记异常".into()),
            Some(row) if started && !finished => rows.push(row),
            Some(_) => return Err("SAS 元数据记录超出标记范围".into()),
            None if super::log::classify_line(line) == super::log::LogKind::Error => {
                return Err(line.to_string());
            }
            None => {}
        }
    }
    if !finished {
        return Err("未收到完整的 SAS 元数据，请检查会话是否处于语法检查模式或日志已重定向".into());
    }
    Ok(rows)
}

fn query_libraries(ws: Option<&Workspace>) -> Result<Vec<LibraryInfo>, String> {
    let ws = ws.ok_or("SAS 工作区尚未连接")?;
    let log = metadata_log(
        &ws.language,
        "set sashelp.vlibnam(keep=libname);\nputlog '@SI:L|' libname;",
    )?;
    parse_libraries(&log)
}

fn parse_libraries(log: &str) -> Result<Vec<LibraryInfo>, String> {
    let mut libs = Vec::new();
    for row in metadata_rows(log)? {
        let name = row.strip_prefix("L|").ok_or("无法解析 SAS 逻辑库记录")?.trim();
        if !valid_sas_name(name) {
            return Err(format!("无效的逻辑库名: {name}"));
        }
        libs.push(LibraryInfo { name: name.to_ascii_uppercase() });
    }
    if libs.is_empty() {
        return Err("SASHELP.VLIBNAM 未返回逻辑库".into());
    }
    // 串联库的多个物理路径会返回相同的 libref，别名则应分别显示。
    libs.sort_by(|a, b| a.name.cmp(&b.name));
    libs.dedup_by(|a, b| a.name == b.name);
    Ok(libs)
}

/// 自动刷新和按需展开共用一套元数据查询。按字符拆分长标签，避免日志折行截断中文。
fn query_datasets(language: &IDispatch, lib: Option<&str>) -> Result<Vec<DatasetMeta>, String> {
    let filter = match lib {
        Some(name) if valid_sas_name(name) => format!("libname='{}'", name.to_ascii_uppercase()),
        Some(name) => return Err(format!("无效的逻辑库名: {name}")),
        None => "libname not in ('SASHELP','SASUSER','SASMSG','MAPS','MAPSGFK','MAPSSAS')".into(),
    };
    let body = format!(r#"
        length _si_part $48;
        set sashelp.vtable(keep=libname memname memtype nobs nvar modate memlabel);
        where memtype='DATA' and {filter};
        putlog '@SI:D|' libname '|' memname;
        if missing(nobs) then nobs=0;
        if missing(nvar) then nvar=0;
        if missing(modate) then modate=0;
        putlog '@SI:N|' nobs :best32. '|' nvar :best32. '|' modate :best32.;
        if not missing(memlabel) then do;
            memlabel=translate(memlabel,'  ','0D0A'x);
            _si_len=klength(memlabel);
            do _si_i=1 to _si_len by 12;
                _si_part=ksubstr(memlabel,_si_i,min(12,_si_len-_si_i+1));
                putlog '@SI:A|' _si_part $char48.;
            end;
        end;"#);
    parse_datasets(&metadata_log(language, &body)?)
}

fn parse_datasets(log: &str) -> Result<Vec<DatasetMeta>, String> {
    let mut rows = metadata_rows(log)?.into_iter().peekable();
    let mut out = Vec::new();
    while let Some(row) = rows.next() {
        let (lib, name) = row.strip_prefix("D|").and_then(|r| r.split_once('|'))
            .ok_or("无法解析数据集名称")?;
        if !valid_sas_name(lib.trim()) || name.trim().is_empty() {
            return Err("无法解析数据集名称".into());
        }
        let numbers = rows.next().and_then(|r| r.strip_prefix("N|"))
            .ok_or("缺少数据集统计信息")?;
        let mut fields = numbers.split('|');
        let nobs = parse_uint(fields.next().ok_or("缺少观测数")?)?;
        let nvar = parse_uint(fields.next().ok_or("缺少变量数")?)? as usize;
        let modate = fields.next().ok_or("缺少数据集修改时间")?.trim();
        if fields.next().is_some() || modate.is_empty() {
            return Err("无法解析数据集统计信息".into());
        }
        let mut label = String::new();
        while let Some(part) = rows.peek().and_then(|r| r.strip_prefix("A|")) {
            // FlushLog 可能移除片段末尾的空格，非末段固定为 12 个字符。
            label.push_str(part);
            rows.next();
            if rows.peek().is_some_and(|r| r.starts_with("A|")) {
                label.extend(std::iter::repeat_n(' ', 12usize.saturating_sub(part.chars().count())));
            }
        }
        out.push(DatasetMeta {
            lib: lib.trim().to_ascii_uppercase(),
            name: name.trim().to_string(),
            label,
            nobs,
            nvar,
            modate: modate.to_string(),
        });
    }
    Ok(out)
}

fn query_library_datasets(language: &IDispatch, lib: &str) -> Result<Vec<DatasetInfo>, String> {
    let mut out: Vec<_> = query_datasets(language, Some(lib))?.into_iter()
        .map(|m| DatasetInfo {
            lib: m.lib,
            name: m.name,
            label: m.label,
            nobs: m.nobs,
            nvar: m.nvar,
            updated: false,
        }).collect();
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

/// 与上次运行时的元数据快照比较，标出本次新建或更新的数据集。
fn refresh_datasets(
    language: &IDispatch,
    snapshot: &mut Vec<DatasetMeta>,
) -> Result<Vec<DatasetInfo>, String> {
    let meta = query_datasets(language, None)?;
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
    Ok(out)
}

/// 绑定现有 IOM 工作区，复用用户的库分配、WORK 和格式目录，不要求共享文件系统。
fn read_dataset(
    workspace: &IDispatch,
    lib: &str,
    name: &str,
    max_rows: u64,
) -> Result<DatasetPayload, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    let id = com::get_property(workspace, "UniqueIdentifier")?.as_bstr()
        .filter(|s| !s.is_empty()).ok_or("无法获取 SAS 工作区标识")?;
    let keeper = com::create_dispatch("SASObjectManager.ObjectKeeper")?;
    com::call_method(&keeper, "AddObject", &[Var::i4(1), Var::bstr(&id), Var::dispatch(workspace)])?;
    let table = format!("{lib}.{name}");
    let result = read_iom_table(&id, &table, max_rows);
    let _ = com::call_method(&keeper, "RemoveObject", &[Var::dispatch(workspace)]);
    result.map_err(|e| format!("读取数据集 {table} 失败: {e}"))
}

fn read_iom_table(id: &str, table: &str, max_rows: u64) -> Result<DatasetPayload, String> {
    let connection = com::create_dispatch("ADODB.Connection")?;
    let source = format!("Provider=SAS.IOMProvider.1;SAS Workspace ID={id}");
    com::call_method(&connection, "Open", &[Var::bstr(&source)])
        .map_err(|e| format!("无法连接当前工作区，请检查 64 位 SAS IOM OLE DB 提供程序: {e}"))?;
    let result = read_formatted_table(&connection, table, max_rows);
    let _ = com::call_method(&connection, "Close", &[]);
    result
}

fn read_formatted_table(
    connection: &IDispatch,
    table: &str,
    max_rows: u64,
) -> Result<DatasetPayload, String> {
    const AD_OPEN_FORWARD_ONLY: i32 = 0;
    const AD_LOCK_READ_ONLY: i32 = 1;
    const AD_CMD_TABLE_DIRECT: i32 = 512;
    let rs = com::create_dispatch("ADODB.Recordset")?;
    com::put_property(&rs, "ActiveConnection", Var::dispatch(connection))?;
    let props = com::get_property(&rs, "Properties")?.as_dispatch()?;
    let formats = com::call_method(&props, "Item", &[Var::bstr("SAS Formats")])?.as_dispatch()?;
    com::put_property(&formats, "Value", Var::bstr("_ALL_"))?;
    // Open 时再次传入连接会重置 SAS Formats，导致日期和自定义格式退回到原始值。
    com::call_method(&rs, "Open", &[
        Var::bstr(table), Var::missing(), Var::i4(AD_OPEN_FORWARD_ONLY),
        Var::i4(AD_LOCK_READ_ONLY), Var::i4(AD_CMD_TABLE_DIRECT),
    ])?;
    let result = read_recordset(&rs, max_rows);
    let _ = com::call_method(&rs, "Close", &[]);
    result
}

fn read_recordset(rs: &IDispatch, max_rows: u64) -> Result<DatasetPayload, String> {
    let fields = com::get_property(rs, "Fields")?.as_dispatch()?;
    let count = com::get_property(&fields, "Count")?.as_i32()?;
    if count <= 0 {
        return Err("数据集没有可读取的变量".into());
    }
    let mut columns = Vec::with_capacity(count as usize);
    for i in 0..count {
        let field = com::call_method(&fields, "Item", &[Var::i4(i)])?.as_dispatch()?;
        columns.push(com::get_property(&field, "Name")?.as_bstr().ok_or("无法读取变量名")?);
    }
    // 宽表缩小批次；空表只返回列名，不对 EOF 调用 GetRows。
    let batch = (32_768 / columns.len()).clamp(1, 512);
    let limit = usize::try_from(max_rows).unwrap_or(usize::MAX);
    let mut rows = Vec::new();
    while rows.len() < limit && !com::get_property(rs, "EOF")?.as_bool()? {
        let n = batch.min(limit - rows.len());
        let page = com::call_method(rs, "GetRows", &[Var::i4(n as i32)])?;
        rows.extend(page.formatted_rows(columns.len(), n)?);
    }
    Ok(DatasetPayload { columns, rows })
}

/// 无界面自检：启动工作区、提交一段 SAS 代码并打印日志/结果，返回进程退出码。
pub fn run_engine_cli(code: String) -> i32 {
    let handle = EngineHandle::spawn();
    let events = handle.events();
    handle.start();
    let mut pending = Some(code);
    let mut printed_log_header = false;
    loop {
        match events.recv_blocking() {
            Ok(EngineEvent::WorkspaceReady { info, libraries }) => {
                println!("[engine] {info}");
                if let Err(e) = libraries {
                    eprintln!("[engine] 读取逻辑库失败: {e}");
                }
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
            Ok(EngineEvent::RunStarted) => {
                printed_log_header = false;
                println!("[engine] 提交 SAS 程序...");
            }
            Ok(EngineEvent::LogChunk(chunk)) => {
                if !printed_log_header {
                    println!("===== SAS LOG =====");
                    printed_log_header = true;
                }
                print!("{chunk}");
                let _ = std::io::stdout().flush();
            }
            Ok(EngineEvent::RunFinished {
                log,
                listing,
                elapsed,
                datasets,
                libraries,
            }) => {
                if !log.is_empty() {
                    if !printed_log_header {
                        println!("===== SAS LOG =====");
                    }
                    println!("{log}");
                } else if printed_log_header {
                    println!();
                }
                match libraries {
                    Ok(libs) => println!("===== LIBRARIES =====\n{}", libs.iter()
                        .map(|lib| lib.name.as_str()).collect::<Vec<_>>().join(", ")),
                    Err(e) => eprintln!("[engine] 读取逻辑库失败: {e}"),
                }
                if !listing.is_empty() {
                    println!("===== LISTING =====\n{listing}");
                }
                match datasets {
                    Ok(datasets) if !datasets.is_empty() => {
                        println!("===== DATASETS =====");
                        for d in &datasets {
                            println!(
                                "{}.{}  nobs={} nvar={} updated={} label={}",
                                d.lib, d.name, d.nobs, d.nvar, d.updated, d.label
                            );
                        }
                    }
                    Ok(_) => {}
                    Err(e) => eprintln!("[engine] 读取数据集列表失败: {e}"),
                }
                println!("===== 完成，用时 {} ms =====", elapsed.as_millis());
                handle.shutdown();
                return 0;
            }
            Ok(EngineEvent::DatasetLoaded { .. }) => {}
            Ok(EngineEvent::LibrariesRefreshed(_) | EngineEvent::LibraryMembers { .. }) => {}
            Ok(EngineEvent::RunFailed(e)) => {
                eprintln!("[engine] 运行失败: {e}");
                return 1;
            }
            Ok(EngineEvent::Stopped) => return 0,
            Err(_) => return 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_datasets, parse_libraries, query_libraries, read_metadata_log, user_code_arg};

    #[test]
    fn iom_submit_strips_only_the_leading_bom() {
        let code = "\r\n  data _null_; putlog '中文\u{feff}内容'; run;\r\n";
        let with_bom = format!("\u{feff}{code}");
        assert_eq!(user_code_arg(&with_bom).as_bstr().unwrap(), code);
        assert_eq!(user_code_arg(code).as_bstr().unwrap(), code);
        assert_eq!(user_code_arg("\u{feff}").as_bstr().unwrap(), "");
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区和 64 位 SAS IOM Provider"]
    fn iom_preview_reads_formatted_work_tables() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        match next() {
            EngineEvent::WorkspaceReady { .. } => {}
            event => panic!("{event:?}"),
        }
        engine.submit(r#"
            options missing=' ' validvarname=upcase;
            proc format;
                value status 1='Yes' .='Unknown';
                value $group 'A'='甲组';
            run;
            data work.preview;
                length note $80;
                do seq=1 to 1025;
                    day='03mar2023'd; amount=1234.5; flag=1; arm='A';
                    note='中文,"abc"'||'0D0A'x||'end';
                    if seq=2 then call missing(day,amount,flag,note);
                    output;
                end;
                format seq z5. day yymmdd10. amount comma12.2 flag status. arm $group.;
            run;
            data work.blank; set work.preview(obs=0); run;
            data work.wide;
                array v[80] v1-v80;
                format v1-v80 z6.;
                do seq=1 to 2710;
                    do idx=1 to dim(v);
                        v[idx]=seq*100+idx;
                    end;
                    output;
                end;
                drop idx;
            run;
        "#.into());
        assert!(matches!(next(), EngineEvent::RunStarted));
        let mut streamed_log = String::new();
        loop {
            match next() {
                EngineEvent::LogChunk(chunk) => streamed_log.push_str(&chunk),
                EngineEvent::RunFinished { datasets, log, .. } => {
                    streamed_log.push_str(&log);
                    assert!(datasets.is_ok(), "{streamed_log}");
                    break;
                }
                event => panic!("{event:?}"),
            }
        }
        let load = |name, limit| {
            engine.load_dataset("WORK", name, limit);
            match next() {
                EngineEvent::DatasetLoaded { result, .. } => result,
                event => panic!("{event:?}"),
            }
        };
        let data = load("PREVIEW", 1024).unwrap();
        assert_eq!(data.columns, ["NOTE", "SEQ", "DAY", "AMOUNT", "FLAG", "ARM"]);
        assert_eq!(data.rows.len(), 1024);
        assert_eq!(data.rows[0], ["中文,\"abc\"\r\nend", "00001", "2023-03-03", "1,234.50", "Yes", "甲组"]);
        assert_eq!(data.rows[1], ["", "00002", "", "", "Unknown", "甲组"]);
        assert_eq!(data.rows[1023][1], "01024");
        assert!(load("NOT_FOUND", 1).is_err());
        let empty = load("BLANK", 10).unwrap();
        assert_eq!(empty.columns, data.columns);
        assert!(empty.rows.is_empty());
        let all = load("PREVIEW", 50_000).unwrap();
        assert_eq!(all.rows.len(), 1025);
        assert_eq!(all.rows[1024][1], "01025");
        let wide = load("WIDE", 50_000).unwrap();
        assert_eq!((wide.rows.len(), wide.columns.len()), (2710, 81));
        for (i, row) in wide.rows.iter().enumerate() {
            assert_eq!(row[0], format!("{:06}", (i + 1) * 100 + 1));
            assert_eq!(row[79], format!("{:06}", (i + 1) * 100 + 80));
            assert_eq!(row[80], (i + 1).to_string());
        }
        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_streams_log_and_supports_cancel() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        // 多步 sleep 程序应在 RunFinished 之前持续产生多个 LogChunk。
        engine.submit(
            "data _null_; do i=1 to 3; putlog 'STREAM_TICK ' i; rc=sleep(0.4,1); end; run;".into(),
        );
        assert!(matches!(next(), EngineEvent::RunStarted));
        let mut chunk_count = 0usize;
        let mut log = String::new();
        loop {
            match next() {
                EngineEvent::LogChunk(chunk) => {
                    chunk_count += 1;
                    log.push_str(&chunk);
                }
                EngineEvent::RunFinished { datasets, .. } => {
                    assert!(datasets.is_ok(), "{log}");
                    break;
                }
                event => panic!("{event:?}"),
            }
        }
        assert!(chunk_count >= 2, "期望流式分多次返回日志，实际 chunk_count={chunk_count}, log={log}");
        assert!(log.contains("STREAM_TICK 1") && log.contains("STREAM_TICK 3"), "{log}");

        // 长时间任务在收到 Cancel 后应迅速中断并结束。
        let cancel_start = std::time::Instant::now();
        engine.submit(
            "data _null_; do i=1 to 30; putlog 'CANCEL_TICK ' i; rc=sleep(0.5,1); end; run;".into(),
        );
        assert!(matches!(next(), EngineEvent::RunStarted));
        let mut cancelled = false;
        loop {
            match next() {
                EngineEvent::LogChunk(_) => {
                    if !cancelled {
                        engine.cancel();
                        cancelled = true;
                    }
                }
                EngineEvent::RunFinished { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        assert!(cancelled);
        assert!(
            cancel_start.elapsed() < std::time::Duration::from_secs(3),
            "取消耗时过长: {:?}",
            cancel_start.elapsed()
        );

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn iom_reads_chunked_libraries_without_echoes_or_duplicate_paths() {
        let mut chunks = [
            "1  if _n_=1 then putlog '@SI:BEGIN';\r\n2  putlog '@SI:L|' libname;\r\n  @SI:BE",
            "GIN\r\n @SI:L|work   \r\n@SI:L| RAW",
            "DATA1\r\n@SI:L|SASHELP\r\n@SI:L|rawdata1\r",
            "\n注意：已从 SASHELP.VLIBNAM 读取 4 个观测。\n3  putlog '@SI:END';\n@SI:END\n",
            "NOTE: DATA statement used.\r\n",
            "",
        ].into_iter();
        let log = read_metadata_log(|| Ok(chunks.next().unwrap().into())).unwrap();
        let libs = parse_libraries(&log).unwrap();
        let names: Vec<_> = libs.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["RAWDATA1", "SASHELP", "WORK"]);
        assert_eq!(chunks.len(), 0);
    }

    #[test]
    fn iom_preserves_sas_and_transport_errors() {
        let error = "错误：无法访问 SASHELP.VLIBNAM。";
        assert_eq!(parse_libraries(error).unwrap_err(), error);
        let log = "@SI:BEGIN\n@SI:L|WORK\n  ERROR 22-322: Syntax error.\n@SI:END";
        assert_eq!(parse_libraries(log).unwrap_err(), "ERROR 22-322: Syntax error.");
        let log = "@SI:BEGIN\n@SI:END\nERROR: Access denied";
        assert_eq!(parse_datasets(log).unwrap_err(), "ERROR: Access denied");
        assert!(query_libraries(None).unwrap_err().contains("尚未连接"));
        let err = read_metadata_log(|| Err("FlushLog failed".into())).unwrap_err();
        assert_eq!(err, "FlushLog failed");
    }

    #[test]
    fn iom_rejects_missing_or_malformed_library_records() {
        for log in [
            "", "3  putlog '@SI:BEGIN';\n4  putlog '@SI:END';",
            "@SI:L|WORK\n@SI:END", "@SI:BEGIN\n@SI:L|WORK",
            "@SI:BEGIN\n@SI:L|WORK\n@SI:BEGIN\n@SI:END",
            "@SI:BEGIN\n@SI:L|WORK\n@SI:L|\n@SI:END",
            "@SI:BEGIN\n@SI:L|WORK\n@SI:L|BAD|LIB\n@SI:END",
            "@SI:BEGIN\n@SI:D|WORK|A\n@SI:END",
            "@SI:BEGIN\n@SI:END",
        ] {
            assert!(parse_libraries(log).is_err(), "{log:?}");
        }
    }

    #[test]
    fn iom_parses_member_counts_dates_and_split_multibyte_labels() {
        let log = "@SI:BEGIN\r\n\
                   @SI:D|rawdata1 |数据表\r\n@SI:N| 1.2E3 | 8 | 2030405060.25\r\n\
                   @SI:A|中文|12345678  \r\n@SI:A| 标签,二\t\u{3000}   \r\n\
                   @SI:D|WORK|SECOND\r\n@SI:N|. | 3 | .\r\n@SI:END";
        let members = parse_datasets(log).unwrap();
        assert_eq!(members.len(), 2);
        let first = &members[0];
        assert_eq!((&*first.lib, &*first.name), ("RAWDATA1", "数据表"));
        assert_eq!((first.nobs, first.nvar), (1200, 8));
        assert_eq!(first.modate, "2030405060.25");
        assert_eq!(first.label, "中文|12345678  标签,二\t\u{3000}");
        assert_eq!(members[1].name, "SECOND");
        assert_eq!(members[1].nobs, 0);
        assert!(members[1].label.is_empty());
    }

    #[test]
    fn iom_distinguishes_empty_library_from_incomplete_member_records() {
        assert!(parse_datasets("@SI:BEGIN\rNOTE: 0 rows\r@SI:END").unwrap().is_empty());
        for rows in [
            "@SI:D|WORK|A", "@SI:D|WORK|\n@SI:N|1|2|3", "@SI:A|orphan",
            "@SI:D|WORK|A\n@SI:N|1|2", "@SI:D|WORK|A\n@SI:N|1|2|",
            "@SI:D|WORK|A\n@SI:N|x|2|3", "@SI:D|WORK|A\n@SI:N|1||3",
        ] {
            let log = format!("@SI:BEGIN\n{rows}\n@SI:END");
            assert!(parse_datasets(&log).is_err(), "{log:?}");
        }
    }

    #[test]
    fn iom_drains_oversized_metadata_before_next_submit() {
        let mut chunks = ["x".repeat(32 * 1024 * 1024 + 1), "@SI:END".into(), String::new()].into_iter();
        let err = read_metadata_log(|| Ok(chunks.next().unwrap())).unwrap_err();
        assert!(err.contains("32 MiB"));
        assert_eq!(chunks.len(), 0);
    }
}
