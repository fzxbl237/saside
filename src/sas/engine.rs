//! 在独立 STA 线程上托管 SAS 9.4 工作区（经 COM 对象管理器），
//! 并通过通道与 UI 线程通信。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender as AsyncSender};
use regex::Regex;
use windows::Win32::System::Com::IDispatch;

use super::com::{self, Var};
use crate::diff::engine::{FullOptions, FullReport, compare_full};

// ILanguageService::FlushLog / FlushList 的参数为 NumCharsRequested（单次最多拉取字符数）。
const FLUSH_CHARS: i32 = 32_768;
const MAX_REMOTE_OUTPUT_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputFileInfo {
    pub path: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtfPageCheck {
    pub path: String,
    pub file_name: String,
    pub result: Result<crate::rtf::RtfPageCount, String>,
}

impl OutputFileInfo {
    pub fn file_name(&self) -> &str {
        self.path
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.path)
    }
}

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
    pub truncated: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DatasetPagePayload {
    pub rows: Vec<Vec<String>>,
    pub has_more: bool,
    pub total_rows: Option<u64>,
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SasautosInfo {
    pub dirs: Vec<String>,
    pub remote_files: HashMap<String, Vec<String>>,
}

#[derive(Clone, Debug)]
pub enum EngineEvent {
    WorkspaceReady { info: String, libraries: Result<Vec<LibraryInfo>, String> },
    LibrariesRefreshed(Result<Vec<LibraryInfo>, String>),
    LibrariesReset {
        libraries: Result<Vec<LibraryInfo>, String>,
        notice: Result<String, String>,
        reconnected: bool,
    },
    WorkspaceFailed(String),
    AutoConnectingIom {
        host: String,
        port: i32,
        local_error: String,
    },
    ConnectFailed { error: String, still_connected: Option<String> },
    RunStarted { debug: bool },
    LogChunk(String),
    IdeWarning(String),
    OutputFiles(Vec<OutputFileInfo>),
    RtfPageChecks(Vec<RtfPageCheck>),
    ProcCompareDetected(Vec<crate::diff::CompareRequest>),
    RunFinished {
        log: String,
        listing: String,
        elapsed: Duration,
        datasets: Result<Vec<DatasetInfo>, String>,
        libraries: Result<Vec<LibraryInfo>, String>,
    },
    RunFailed(String),
    RunCancelled { listing: String, elapsed: Duration, reset: bool, libraries: Vec<LibraryInfo> },
    RunConnectionLost(String),
    RunSkipped,
    OutputFileFetched { path: String, result: Result<PathBuf, String> },
    RtfPdfConverted { path: String, result: Result<PathBuf, String> },
    DatasetLoaded {
        lib: String,
        name: String,
        filter: Option<String>,
        request_seq: u64,
        result: Result<DatasetPayload, String>,
    },
    DatasetPageLoaded {
        lib: String,
        name: String,
        filter: Option<String>,
        offset: usize,
        request_seq: u64,
        result: Result<DatasetPagePayload, String>,
    },
    DiffLoaded {
        seq: u64,
        req: crate::diff::CompareRequest,
        result: Result<(crate::diff::Dataset, crate::diff::Dataset), String>,
    },
    FullDiffProgress { seq: u64, left: usize, right: usize },
    FullDiffLoaded { seq: u64, result: Result<FullReport, String> },
    LibraryMembers { lib: String, result: Result<Vec<DatasetInfo>, String> },
    CompletionCatalogLoaded(Result<Vec<(String, Vec<String>)>, String>),
    DatasetColumnsLoaded {
        lib: String,
        name: String,
        result: Result<Vec<crate::annotations::ColumnMeta>, String>,
    },
    SasautosLoaded(Result<SasautosInfo, String>),
    RemoteMacroFetched {
        seq: u64,
        macro_name: String,
        remote_path: String,
        result: Result<String, String>,
    },
    IoTuningApplied {
        enabled: bool,
        result: Result<(), String>,
    },
    FastCacheStatus {
        cached_libs: Vec<CachedLibState>,
        sasfile_pins: Vec<(String, String)>,
        notice: Result<String, String>,
    },
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedLibState {
    pub lib: String,
    pub cached_tables: usize,
    pub full_cached: bool,
}

pub(crate) enum Command {
    Start { fallback: Option<ConnectionConfig> },
    Connect { config: ConnectionConfig },
    Submit { code: String, debug: bool, epoch: u64 },
    LoadDataset {
        lib: String,
        name: String,
        max_rows: u64,
        filter: Option<String>,
        request_seq: u64,
    },
    LoadDatasetPage {
        lib: String,
        name: String,
        filter: Option<String>,
        offset: u64,
        limit: u64,
        request_seq: u64,
    },
    LoadDiff { seq: u64, req: crate::diff::CompareRequest, max_rows: u64 },
    FullDiff { seq: u64, req: crate::diff::CompareRequest, options: FullOptions },
    FetchOutputFile { path: String },
    ConvertRtfToPdf { path: String },
    RefreshLibraries,
    ResetLibraries,
    LoadLibrary { lib: String },
    LoadCompletionCatalog { libs: Option<Vec<String>> },
    LoadDatasetColumns { lib: String, name: String },
    QuerySasautos,
    FetchRemoteMacroSource {
        seq: u64,
        macro_name: String,
        remote_path: String,
    },
    ApplyIoTuning { enabled: bool },
    CacheLibrary { lib: String, tables: Option<Vec<String>>, refresh: bool },
    RestoreLibrary { lib: String },
    SasfilePin { lib: String, name: String, load: bool },
    ClearAllFastCache,
    Cancel,
    Shutdown,
}

impl Command {
    fn session_control(&self) -> bool {
        matches!(self, Self::Connect { .. } | Self::ResetLibraries | Self::Shutdown | Self::Cancel)
    }
}

#[derive(Clone)]
pub struct CommandSender {
    tx: Sender<Command>,
    open: Arc<std::sync::Mutex<bool>>,
}

impl CommandSender {
    // 与切换会话共用同一把锁：旧表格即使还持有发送端，也不能越过重连命令。
    fn send(&self, command: Command) -> Result<(), ()> {
        let open = self.open.lock().unwrap();
        if !*open && !command.session_control() { return Err(()); }
        self.tx.send(command).map_err(|_| ())
    }

    pub(crate) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.open, &other.open)
    }

    pub fn load_library(&self, lib: &str) -> bool {
        self.send(Command::LoadLibrary { lib: lib.to_string() }).is_ok()
    }

    pub fn load_dataset_columns(&self, lib: &str, name: &str) -> bool {
        self.send(Command::LoadDatasetColumns {
            lib: lib.to_string(),
            name: name.to_string(),
        }).is_ok()
    }

    pub fn load_dataset_page(
        &self,
        lib: &str,
        name: &str,
        filter: Option<String>,
        offset: u64,
        limit: u64,
        request_seq: u64,
    ) -> bool {
        self.send(Command::LoadDatasetPage {
            lib: lib.to_string(),
            name: name.to_string(),
            filter,
            offset,
            limit,
            request_seq,
        }).is_ok()
    }
}

pub struct EngineHandle {
    tx: CommandSender,
    events: Receiver<EngineEvent>,
    run_epoch: Arc<AtomicU64>,
}

impl EngineHandle {
    pub(crate) fn channels() -> (Self, mpsc::Receiver<Command>, AsyncSender<EngineEvent>) {
        let (tx, cmd_rx) = mpsc::channel();
        let (ev_tx, events) = async_channel::unbounded();
        let tx = CommandSender { tx, open: Arc::new(std::sync::Mutex::new(true)) };
        (Self { tx, events, run_epoch: Arc::default() }, cmd_rx, ev_tx)
    }

    #[cfg(test)]
    pub fn disconnected() -> Self {
        Self::channels().0
    }

    pub fn spawn() -> Self {
        let (handle, cmd_rx, ev_tx) = Self::channels();
        let run_epoch = handle.run_epoch.clone();
        thread::Builder::new()
            .name("sas-engine".to_string())
            .spawn(move || worker(cmd_rx, ev_tx, run_epoch))
            .expect("无法创建 SAS 引擎线程");
        handle
    }

    pub fn start(&self) {
        self.start_with_fallback(None);
    }

    pub fn start_with_fallback(&self, fallback: Option<ConnectionConfig>) {
        let _ = self.tx.send(Command::Start { fallback });
    }

    pub fn connect(&self, config: ConnectionConfig) -> bool {
        self.tx.send(Command::Connect { config }).is_ok()
    }

    pub(crate) fn session_open(&self) -> bool {
        *self.tx.open.lock().unwrap()
    }

    pub(crate) fn pause_session(&self) {
        *self.tx.open.lock().unwrap() = false;
    }

    pub(crate) fn resume_session(&mut self, new_workspace: bool) {
        if new_workspace {
            self.pause_session();
            self.tx.open = Arc::new(std::sync::Mutex::new(true));
        } else {
            *self.tx.open.lock().unwrap() = true;
        }
    }

    pub fn submit(&self, code: String) -> bool {
        self.send_submit(code, false)
    }

    pub fn submit_debug(&self, code: &str) -> bool {
        self.send_submit(debug_code(code), true)
    }

    fn send_submit(&self, code: String, debug: bool) -> bool {
        let epoch = self.run_epoch.load(Ordering::Acquire);
        self.tx.send(Command::Submit { code, debug, epoch }).is_ok()
    }

    pub fn load_dataset(&self, lib: &str, name: &str, max_rows: u64) {
        self.load_dataset_filtered(lib, name, max_rows, None, 0);
    }

    pub fn load_dataset_filtered(
        &self,
        lib: &str,
        name: &str,
        max_rows: u64,
        filter: Option<String>,
        request_seq: u64,
    ) {
        let _ = self.tx.send(Command::LoadDataset {
            lib: lib.to_string(),
            name: name.to_string(),
            max_rows,
            filter,
            request_seq,
        });
    }

    #[allow(dead_code)]
    pub fn load_dataset_page(
        &self,
        lib: &str,
        name: &str,
        filter: Option<String>,
        offset: u64,
        limit: u64,
        request_seq: u64,
    ) {
        let _ = self.tx.send(Command::LoadDatasetPage {
            lib: lib.to_string(),
            name: name.to_string(),
            filter,
            offset,
            limit,
            request_seq,
        });
    }

    pub fn load_diff(&self, seq: u64, req: crate::diff::CompareRequest, max_rows: u64) -> bool {
        self.tx.send(Command::LoadDiff { seq, req, max_rows }).is_ok()
    }

    pub(crate) fn full_diff(&self, seq: u64, req: crate::diff::CompareRequest, options: FullOptions) -> bool {
        self.tx.send(Command::FullDiff { seq, req, options }).is_ok()
    }

    pub fn refresh_libraries(&self) -> Result<(), String> {
        self.tx.send(Command::RefreshLibraries).map_err(|_| "SAS 引擎已停止".to_string())
    }

    pub fn reset_libraries(&self) -> Result<(), String> {
        self.tx.send(Command::ResetLibraries).map_err(|_| "SAS 引擎已停止".to_string())
    }

    pub fn command_sender(&self) -> CommandSender {
        self.tx.clone()
    }

    pub fn load_library(&self, lib: &str) -> Result<(), String> {
        self.tx.send(Command::LoadLibrary { lib: lib.to_string() })
            .map_err(|_| "SAS 引擎已停止".to_string())
    }

    pub fn load_completion_catalog(&self, libs: Option<Vec<String>>) {
        let _ = self.tx.send(Command::LoadCompletionCatalog { libs });
    }

    pub fn query_sasautos(&self) {
        let _ = self.tx.send(Command::QuerySasautos);
    }

    pub fn fetch_remote_macro_source(
        &self,
        seq: u64,
        macro_name: String,
        remote_path: String,
    ) -> Result<(), String> {
        self.tx
            .send(Command::FetchRemoteMacroSource {
                seq,
                macro_name,
                remote_path,
            })
            .map_err(|_| "SAS 引擎已停止".to_string())
    }

    pub fn apply_io_tuning(&self, enabled: bool) {
        let _ = self.tx.send(Command::ApplyIoTuning { enabled });
    }

    pub fn cache_library(&self, lib: &str, tables: Option<Vec<String>>, refresh: bool) {
        let _ = self.tx.send(Command::CacheLibrary {
            lib: lib.to_string(),
            tables,
            refresh,
        });
    }

    pub fn restore_library(&self, lib: &str) {
        let _ = self.tx.send(Command::RestoreLibrary { lib: lib.to_string() });
    }

    pub fn sasfile_pin(&self, lib: &str, name: &str, load: bool) {
        let _ = self.tx.send(Command::SasfilePin {
            lib: lib.to_string(),
            name: name.to_string(),
            load,
        });
    }

    pub fn clear_all_fast_cache(&self) {
        let _ = self.tx.send(Command::ClearAllFastCache);
    }

    #[cfg(test)]
    pub fn load_dataset_columns(&self, lib: &str, name: &str) {
        let _ = self.tx.send(Command::LoadDatasetColumns {
            lib: lib.to_string(),
            name: name.to_string(),
        });
    }

    pub fn fetch_output_file(&self, path: &str) -> Result<(), String> {
        self.tx
            .send(Command::FetchOutputFile { path: path.to_string() })
            .map_err(|_| "SAS 引擎已停止".to_string())
    }

    pub fn convert_rtf_to_pdf(&self, path: &str) -> Result<(), String> {
        self.tx
            .send(Command::ConvertRtfToPdf { path: path.to_string() })
            .map_err(|_| "SAS 引擎已停止".to_string())
    }

    pub fn cancel(&self) -> bool {
        // 同步 Submit 阻塞时，Cancel 可能排在多条旧提交之后。先让它们失效。
        self.run_epoch.fetch_add(1, Ordering::AcqRel);
        self.tx.send(Command::Cancel).is_ok()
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
    #[cfg_attr(not(test), allow(dead_code))]
    modate: String,
}

struct CachedLibRecord {
    orig_paths: Vec<String>,
    cache_dir: String,
    cached_tables: HashSet<String>,
    full_cached: bool,
}

struct Workspace {
    workspace: IDispatch,
    language: IDispatch,
    // 在工作区生命周期内只 Advise/Unadvise 一次，避免每次 Submit 竞态或死锁。
    event_sub: Option<com::LanguageEventSubscription>,
    ods_sub: Option<com::OdsFileSubscription>,
    data_mem_sub: Option<com::DataMemberSubscription>,
    cached_libs: HashMap<String, CachedLibRecord>,
    sasfile_pins: HashSet<(String, String)>,
    user_set_listing_gpath: bool,
}

impl Workspace {
    fn close(mut self) {
        self.data_mem_sub.take();
        self.ods_sub.take();
        self.event_sub.take();
        let _ = com::call_method(&self.workspace, "Close", &[]);
    }
}

/// 调试只改提交副本。LOG=LOG 是 SAS 的标准日志目标；保留 PRINT=、NEW 和原有行数。
fn debug_code(code: &str) -> String {
    use std::sync::LazyLock;
    // 将引号（含双写转义）和注释当作一个词，避免改动示例文字和路径中的分号。
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?s)/\*.*?(?:\*/|\z)|%\*[^;]*;|'(?:''|[^'])*'|"(?:""|[^"])*"|\s+|\w+|."#,
    ).unwrap());
    let mut out = String::with_capacity(code.len());
    let mut copied = 0;
    let mut pos = 0;
    let mut start = true;
    let mut proc_name = false;
    let mut printto = false;
    let mut data_end = None;
    let mut log = false;
    let mut value = false;
    while let Some(token) = TOKEN.find_at(code, pos) {
        let t = token.as_str();
        pos = token.end();
        if t.starts_with(char::is_whitespace) || t == "\u{feff}" || t.starts_with("/*") || t.starts_with("%*") {
            continue;
        }
        if start && t == "*" {
            let Some(end) = code[pos..].find(';') else { break };
            pos += end + 1;
            continue;
        }
        if t == ";" {
            // 行内数据不是 SAS 语句，即使其中有完整的 PROC PRINTTO 字样。
            if let Some(end) = data_end.take() {
                for line in code[pos..].split_inclusive('\n') {
                    pos += line.len();
                    if line.trim_start().starts_with(end) { break; }
                }
            }
            start = true;
            proc_name = false;
            printto = false;
            log = false;
            value = false;
            continue;
        }
        if value {
            // 文件引用、目录项和宏表达式可能由多个词组成，如 %sysfunc(pathname(mylog))。
            let mut depth = usize::from(t == "(");
            while let Some(next) = TOKEN.find_at(code, pos) {
                let part = next.as_str();
                if part == ";" || (depth == 0 && (part.starts_with(char::is_whitespace) || part.starts_with("/*"))) { break; }
                match part {
                    "(" => depth += 1,
                    ")" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                pos = next.end();
            }
            out.push_str(&code[copied..token.start()]);
            out.push_str("log");
            out.extend(code[token.start()..pos].chars().filter(|c| matches!(c, '\r' | '\n')));
            copied = pos;
            value = false;
            continue;
        }
        data_end = if start {
            match t.to_ascii_lowercase().as_str() {
                "datalines" | "cards" | "lines" | "parmcards" => Some(";"),
                "datalines4" | "cards4" | "lines4" | "parmcards4" => Some(";;;;"),
                _ => None,
            }
        } else {
            None // 例如 lines=1; 是赋值语句，不是行内数据。
        };
        if proc_name { printto = t.eq_ignore_ascii_case("printto"); }
        proc_name = start && t.eq_ignore_ascii_case("proc");
        start = t.eq_ignore_ascii_case("then") || t.eq_ignore_ascii_case("else");
        value = log && t == "=";
        log = printto && t.eq_ignore_ascii_case("log");
    }
    out.push_str(&code[copied..]);
    out
}

fn user_code_arg(code: &str) -> Var {
    // IOM 会把文件开头的 BOM 当作 SAS 语句（ERROR 217-322），仅在提交时去掉它。
    Var::bstr(code.strip_prefix('\u{feff}').unwrap_or(code))
}

// 普通队列和异步执行期间的 deferred 共用此检查。每条提交都必须按序返回一个结束事件。
fn skip_cancelled_submit(epoch: u64, current: &AtomicU64, ev_tx: &AsyncSender<EngineEvent>) -> bool {
    if epoch == current.load(Ordering::Acquire) {
        return false;
    }
    let _ = ev_tx.send_blocking(EngineEvent::RunSkipped);
    true
}

// 断线到 UI 确认重建之间，两种队列中的旧请求都不得走 ensure_workspace。
fn reject_disconnected(cmd: &Command, events: &AsyncSender<EngineEvent>) -> bool {
    if matches!(cmd, Command::Submit { .. }) {
        let _ = events.send_blocking(EngineEvent::RunSkipped);
    }
    !cmd.session_control()
}

fn worker(cmd_rx: mpsc::Receiver<Command>, ev_tx: AsyncSender<EngineEvent>, run_epoch: Arc<AtomicU64>) {
    if let Err(e) = com::init_com() {
        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceFailed(e));
        return;
    }
    {
        let mut ws: Option<Workspace> = None;
        let mut config = ConnectionConfig::from_env();
        let mut deferred: VecDeque<Command> = VecDeque::new();
        let mut fetch_seq: u64 = 0;
        let mut pdf_seq: u64 = 0;
        let mut disconnected = false;
        while let Some(cmd) = deferred.pop_front().or_else(|| cmd_rx.recv().ok()) {
            if disconnected && reject_disconnected(&cmd, &ev_tx) { continue; }
            match cmd {
                Command::Start { fallback } => match ensure_workspace(&mut ws, &config) {
                    Ok(()) => {
                        let libraries = query_libraries(ws.as_ref());
                        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                            info: workspace_info(&config),
                            libraries,
                        });
                    }
                    Err(local_error) => {
                        if let Some(iom_cfg) = fallback {
                            let _ = ev_tx.send_blocking(EngineEvent::AutoConnectingIom {
                                host: iom_cfg.host.clone(),
                                port: iom_cfg.port,
                                local_error,
                            });
                            match create_workspace(&iom_cfg) {
                                Ok(created) => {
                                    prepare_workspace(&created.language);
                                    ws = Some(created);
                                    config = iom_cfg;
                                    let libraries = query_libraries(ws.as_ref());
                                    let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                                        info: workspace_info(&config),
                                        libraries,
                                    });
                                }
                                Err(error) => {
                                    let _ = ev_tx.send_blocking(EngineEvent::ConnectFailed {
                                        error,
                                        still_connected: None,
                                    });
                                }
                            }
                        } else {
                            let _ = ev_tx.send_blocking(EngineEvent::WorkspaceFailed(local_error));
                        }
                    }
                },
                Command::Connect { config: new_config } => {
                    match create_workspace(&new_config) {
                        Ok(created) => {
                            prepare_workspace(&created.language);
                            if let Some(old) = ws.take() {
                                old.close();
                            }
                            ws = Some(created);
                            config = new_config;
                            disconnected = false;
                            let libraries = query_libraries(ws.as_ref());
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
                Command::Submit { code, debug, epoch } => {
                    if skip_cancelled_submit(epoch, &run_epoch, &ev_tx) { continue; }
                    if ws.is_none() {
                        if let Err(e) = ensure_workspace(&mut ws, &config) {
                            run_epoch.fetch_add(1, Ordering::AcqRel);
                            disconnected = true;
                            let _ = ev_tx.send_blocking(EngineEvent::RunConnectionLost(format!(
                                "SAS 工作区尚未就绪: {e}"
                            )));
                            continue;
                        }
                        let libraries = query_libraries(ws.as_ref());
                        let _ = ev_tx.send_blocking(EngineEvent::WorkspaceReady {
                            info: workspace_info(&config),
                            libraries,
                        });
                    }
                    // 连接工作区期间也可能收到停止请求。
                    if skip_cancelled_submit(epoch, &run_epoch, &ev_tx) { continue; }
                    let Some(w) = ws.as_mut() else { continue };
                    match run_submit(w, &code, debug, &cmd_rx, &mut deferred, &ev_tx, epoch, &run_epoch) {
                        SubmitExit::Done => {}
                        SubmitExit::Shutdown => {
                            if let Some(w) = ws.take() { w.close(); }
                            let _ = ev_tx.send_blocking(EngineEvent::Stopped);
                            break;
                        }
                        SubmitExit::Lost(error) => {
                            // 未能确认会话可用时不能继续消费同批程序或复用失效的工作区。
                            run_epoch.fetch_add(1, Ordering::AcqRel);
                            disconnected = true;
                            let _ = ev_tx.send_blocking(EngineEvent::RunConnectionLost(error));
                            if let Some(w) = ws.take() { w.close(); }
                        }
                    }
                }
                Command::LoadDataset {
                    lib,
                    name,
                    max_rows,
                    filter,
                    request_seq,
                } => {
                    if ws.is_none() {
                        let failed = match ensure_workspace(&mut ws, &config) {
                            Ok(()) => None,
                            Err(e) => Some(format!("SAS 工作区尚未就绪: {e}")),
                        };
                        if let Some(msg) = failed {
                            let _ = ev_tx.send_blocking(EngineEvent::DatasetLoaded {
                                lib,
                                name,
                                filter,
                                request_seq,
                                result: Err(msg),
                            });
                            continue;
                        }
                    }
                    let Some(w) = ws.as_ref() else { continue };
                    let result = read_dataset(
                        &w.workspace,
                        &w.language,
                        &lib,
                        &name,
                        max_rows,
                        filter.as_deref(),
                    );
                    let _ = ev_tx.send_blocking(EngineEvent::DatasetLoaded {
                        lib,
                        name,
                        filter,
                        request_seq,
                        result,
                    });
                }
                Command::LoadDatasetPage {
                    lib,
                    name,
                    filter,
                    offset,
                    limit,
                    request_seq,
                } => {
                    let offset_usize = usize::try_from(offset).unwrap_or(usize::MAX);
                    if ws.is_none() {
                        let failed = match ensure_workspace(&mut ws, &config) {
                            Ok(()) => None,
                            Err(e) => Some(format!("SAS 工作区尚未就绪: {e}")),
                        };
                        if let Some(msg) = failed {
                            let _ = ev_tx.send_blocking(EngineEvent::DatasetPageLoaded {
                                lib,
                                name,
                                filter,
                                offset: offset_usize,
                                request_seq,
                                result: Err(msg),
                            });
                            continue;
                        }
                    }
                    let Some(w) = ws.as_ref() else { continue };
                    let result = read_dataset_page(
                        &w.workspace,
                        &w.language,
                        &lib,
                        &name,
                        filter.as_deref(),
                        offset,
                        limit,
                    );
                    let _ = ev_tx.send_blocking(EngineEvent::DatasetPageLoaded {
                        lib,
                        name,
                        filter,
                        offset: offset_usize,
                        request_seq,
                        result,
                    });
                }
                Command::LoadDiff { seq, req, max_rows } => {
                    if ws.is_none() {
                        let failed = match ensure_workspace(&mut ws, &config) {
                            Ok(()) => None,
                            Err(e) => Some(format!("SAS 工作区尚未就绪: {e}")),
                        };
                        if let Some(msg) = failed {
                            let _ = ev_tx.send_blocking(EngineEvent::DiffLoaded {
                                seq,
                                req,
                                result: Err(msg),
                            });
                            continue;
                        }
                    }
                    let Some(w) = ws.as_ref() else { continue };
                    let result = read_diff_dataset(
                        &w.workspace,
                        &w.language,
                        &req.base_lib,
                        &req.base_name,
                        max_rows,
                    )
                    .and_then(|left| {
                        let right = read_diff_dataset(
                            &w.workspace,
                            &w.language,
                            &req.comp_lib,
                            &req.comp_name,
                            max_rows,
                        )?;
                        Ok((left, right))
                    });
                    let _ = ev_tx.send_blocking(EngineEvent::DiffLoaded { seq, req, result });
                }
                Command::FullDiff { seq, req, options } => {
                    if options.active.strong_count() == 0 { continue; }
                    let result = ensure_workspace(&mut ws, &config)
                        .map_err(|e| format!("SAS 工作区尚未就绪: {e}"))
                        .and_then(|_| {
                            let w = ws.as_ref().ok_or("SAS 工作区尚未就绪")?;
                            read_full_diff(&w.workspace, &req, &options, seq, &ev_tx)
                        });
                    if options.active.strong_count() != 0 {
                        let _ = ev_tx.send_blocking(EngineEvent::FullDiffLoaded { seq, result });
                    }
                }
                Command::FetchOutputFile { path } => {
                    let result = match ws.as_ref() {
                        Some(w) => {
                            fetch_seq = fetch_seq.wrapping_add(1);
                            fetch_remote_output_file(&w.workspace, &path, fetch_seq)
                        }
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::OutputFileFetched { path, result });
                }
                Command::ConvertRtfToPdf { path } => {
                    pdf_seq = pdf_seq.wrapping_add(1);
                    let result = convert_rtf_to_pdf(
                        ws.as_ref().map(|w| &w.workspace),
                        &path,
                        pdf_seq,
                    );
                    let _ = ev_tx.send_blocking(EngineEvent::RtfPdfConverted { path, result });
                }
                Command::RefreshLibraries => {
                    let result = query_libraries(ws.as_ref());
                    let _ = ev_tx.send_blocking(EngineEvent::LibrariesRefreshed(result));
                }
                Command::ResetLibraries => {
                    deferred.retain(|c| {
                        !matches!(
                            c,
                            Command::LoadDataset { .. }
                                | Command::LoadDatasetPage { .. }
                                | Command::LoadLibrary { .. }
                                | Command::LoadCompletionCatalog { .. }
                                | Command::LoadDatasetColumns { .. }
                                | Command::RefreshLibraries
                                | Command::CacheLibrary { .. }
                                | Command::RestoreLibrary { .. }
                                | Command::SasfilePin { .. }
                                | Command::ClearAllFastCache
                        )
                    });
                    let info = workspace_info(&config);
                    let (libraries, notice, reconnected) = reconnect_workspace_with(
                        &mut ws,
                        Workspace::close,
                        || {
                            let created = create_workspace(&config)?;
                            prepare_workspace(&created.language);
                            Ok(created)
                        },
                        |w| query_libraries(Some(w)),
                        &info,
                    );
                    // 断线后的恢复必须实际读通工作区，不能只凭 COM 创建成功就放行。
                    disconnected = !reconnected || (disconnected && libraries.is_err());
                    if disconnected && let Some(w) = ws.take() { w.close(); }
                    let _ = ev_tx.send_blocking(EngineEvent::LibrariesReset {
                        libraries,
                        notice,
                        reconnected: !disconnected,
                    });
                }
                Command::LoadLibrary { lib } => {
                    let result = match ws.as_ref() {
                        Some(w) => query_library_datasets(&w.language, &lib),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::LibraryMembers { lib, result });
                }
                Command::LoadCompletionCatalog { libs } => {
                    let result = match ws.as_ref() {
                        Some(w) => query_completion_catalog(&w.language, libs.as_deref()),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::CompletionCatalogLoaded(result));
                }
                Command::LoadDatasetColumns { lib, name } => {
                    let result = match ws.as_ref() {
                        Some(w) => query_dataset_columns(&w.language, &lib, &name),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::DatasetColumnsLoaded {
                        lib,
                        name,
                        result,
                    });
                }
                Command::QuerySasautos => {
                    let result = match ws.as_ref() {
                        Some(w) => query_sasautos(&w.language),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::SasautosLoaded(result));
                }
                Command::FetchRemoteMacroSource {
                    seq,
                    macro_name,
                    remote_path,
                } => {
                    let result = match ws.as_ref() {
                        Some(w) => fetch_remote_macro_source(&w.workspace, &remote_path),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::RemoteMacroFetched {
                        seq,
                        macro_name,
                        remote_path,
                        result,
                    });
                }
                Command::ApplyIoTuning { enabled } => {
                    let result = match ws.as_ref() {
                        Some(w) => apply_io_tuning(&w.language, enabled),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::IoTuningApplied { enabled, result });
                }
                Command::CacheLibrary { lib, tables, refresh } => {
                    match ws.as_mut() {
                        Some(w) => {
                            let notice = cache_library(w, &lib, tables.as_deref(), refresh);
                            emit_fast_cache_status(w, notice, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                cached_libs: Vec::new(),
                                sasfile_pins: Vec::new(),
                                notice: Err("SAS 工作区尚未连接".into()),
                            });
                        }
                    }
                }
                Command::RestoreLibrary { lib } => {
                    match ws.as_mut() {
                        Some(w) => {
                            let notice = restore_library(w, &lib);
                            emit_fast_cache_status(w, notice, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                cached_libs: Vec::new(),
                                sasfile_pins: Vec::new(),
                                notice: Err("SAS 工作区尚未连接".into()),
                            });
                        }
                    }
                }
                Command::SasfilePin { lib, name, load } => {
                    match ws.as_mut() {
                        Some(w) => {
                            let notice = sasfile_pin(w, &lib, &name, load);
                            emit_fast_cache_status(w, notice, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                cached_libs: Vec::new(),
                                sasfile_pins: Vec::new(),
                                notice: Err("SAS 工作区尚未连接".into()),
                            });
                        }
                    }
                }
                Command::ClearAllFastCache => {
                    match ws.as_mut() {
                        Some(w) => {
                            let notice = clear_all_fast_cache(w);
                            emit_fast_cache_status(w, notice, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                cached_libs: Vec::new(),
                                sasfile_pins: Vec::new(),
                                notice: Err("SAS 工作区尚未连接".into()),
                            });
                        }
                    }
                }
                // 正在执行的异步提交在 run_submit 内处理中断；这里已没有运行中的提交。
                Command::Cancel => {}
                Command::Shutdown => {
                    if let Some(w) = ws.take() {
                        w.close();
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
    prepare_workspace(&created.language);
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
    let _ = com::put_property(&language, "SuspendOnError", Var::boolean(false));
    let event_sub = com::LanguageEventSubscription::attach(&language).ok();
    let ods_sub = com::get_property(&workspace, "ODS")
        .and_then(|v| v.as_dispatch())
        .and_then(com::OdsFileSubscription::attach)
        .ok();
    let data_mem_sub = com::get_property(&workspace, "DataService")
        .and_then(|v| v.as_dispatch())
        .and_then(com::DataMemberSubscription::attach)
        .ok();
    Ok(Workspace {
        workspace,
        language,
        event_sub,
        ods_sub,
        data_mem_sub,
        cached_libs: HashMap::new(),
        sasfile_pins: HashSet::new(),
        user_set_listing_gpath: false,
    })
}

fn convert_rtf_to_pdf(
    workspace: Option<&IDispatch>,
    path: &str,
    seq: u64,
) -> Result<PathBuf, String> {
    let local = std::path::Path::new(path);
    let bytes = if local.is_file() {
        std::fs::read(local).map_err(|e| format!("读取 RTF 文件失败: {e}"))?
    } else {
        let ws = workspace.ok_or_else(|| "SAS 工作区尚未连接".to_string())?;
        com::read_remote_file(ws, path, MAX_REMOTE_OUTPUT_BYTES)?
    };
    let pdf = crate::rtf::convert_to_pdf(&bytes)?;
    let raw_name = path
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("output.rtf");
    let stem = raw_name
        .rsplit_once('.')
        .map_or(raw_name, |(name, _)| name);
    let pdf_name = format!("{stem}.pdf");
    let safe_name: String = pdf_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let dir = std::env::temp_dir()
        .join("saside-rtf-pdf")
        .join(format!("{}_{}", std::process::id(), seq));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let local_path = dir.join(safe_name);
    std::fs::write(&local_path, pdf).map_err(|e| format!("写入 PDF 文件失败: {e}"))?;
    Ok(local_path)
}

fn fetch_remote_output_file(
    workspace: &IDispatch,
    remote_path: &str,
    seq: u64,
) -> Result<PathBuf, String> {
    let bytes = com::read_remote_file(workspace, remote_path, MAX_REMOTE_OUTPUT_BYTES)?;
    let raw_name = remote_path
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("output");
    let safe_name: String = raw_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let dir = std::env::temp_dir()
        .join("saside-outputs")
        .join(format!("{}_{}", std::process::id(), seq));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let local_path = dir.join(safe_name);
    std::fs::write(&local_path, bytes).map_err(|e| format!("写入临时文件失败: {e}"))?;
    Ok(local_path)
}

fn normalize_output_key(path: &str) -> String {
    let trimmed = path.trim();
    let is_windows = trimmed.starts_with(r"\\")
        || (trimmed.len() >= 3
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && matches!(trimmed.as_bytes()[2], b'\\' | b'/'));
    if is_windows {
        trimmed.replace('/', "\\").to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn output_extension(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?;
    let (_, ext) = name.rsplit_once('.')?;
    if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(ext.to_ascii_uppercase())
    } else {
        None
    }
}

fn is_known_output_ext(ext: &str) -> bool {
    matches!(
        ext,
        "RTF" | "PDF" | "XLSX" | "XLS" | "XLSM" | "HTML" | "HTM" | "DOCX" | "DOC"
            | "PPTX" | "PPT" | "PNG" | "SVG" | "JPG" | "JPEG" | "BMP" | "TIF" | "TIFF"
            | "CSV" | "TXT" | "XML" | "JSON" | "XPT"
    )
}

fn output_kind(path: &str, dest: &str, sub_type: &str) -> String {
    let sub = sub_type.trim();
    if !sub.is_empty() {
        return sub.to_ascii_uppercase();
    }
    if let Some(ext) = output_extension(path) {
        return ext;
    }
    let d = dest.trim().to_ascii_uppercase();
    if !d.is_empty() && d != "PRINTER" {
        d
    } else {
        "FILE".to_string()
    }
}

fn is_valid_output_path(path: &str) -> bool {
    let p = path.trim();
    if p.is_empty() || p.contains("@SI:") {
        return false;
    }
    if p.contains('\n') || p.contains('\r') {
        return false;
    }
    let Some(name) = p.rsplit(['\\', '/']).next() else {
        return false;
    };
    !name.is_empty()
}

fn is_note_continuation_boundary(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits < trimmed.len() && trimmed.as_bytes()[digits].is_ascii_whitespace() {
        return true;
    }
    let upper = trimmed.to_ascii_uppercase();
    upper.starts_with("WARNING:")
        || upper.starts_with("ERROR")
        || upper.starts_with("MPRINT(")
        || upper.starts_with("MLOGIC(")
        || upper.starts_with("SYMBOLGEN:")
        || upper.starts_with("MACROGEN(")
        || upper.starts_with("MFILE:")
        || trimmed.starts_with("警告:")
        || trimmed.starts_with("警告：")
        || trimmed.starts_with("错误:")
        || trimmed.starts_with("错误：")
}

fn clean_output_path(raw_path: &str) -> &str {
    raw_path
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '“' | '”' | '。' | '.'))
        .trim_end_matches(|c| matches!(c, '。' | '.'))
        .trim()
}

/// 汇总 `CIODSFileEvents` 与日志中的输出文件路径（如 PROC EXPORT、SGPLOT PNG 或兜底 ODS 日志）。
fn extract_output_files(ods_events: &[com::OdsFileEvent], run_log: &str) -> Vec<OutputFileInfo> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<OutputFileInfo> = Vec::new();
    let mut push = |raw_path: &str, dest: &str, sub_type: &str, require_known_ext: bool| {
        let path = clean_output_path(raw_path);
        if !is_valid_output_path(path) {
            return;
        }
        let Some(ext) = output_extension(path) else {
            return;
        };
        if require_known_ext && !is_known_output_ext(&ext) {
            return;
        }
        let key = normalize_output_key(path);
        if seen.insert(key) {
            out.push(OutputFileInfo {
                path: path.to_string(),
                kind: output_kind(path, dest, sub_type),
            });
        }
    };

    for ev in ods_events {
        push(&ev.path, &ev.dest, &ev.sub_type, false);
    }

    // 把 NOTE: 及其续行拼成单行（SAS 日志会按行宽强行折断长路径）。
    let mut notes: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for raw in run_log.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("NOTE:") || trimmed.starts_with("注意:") || trimmed.starts_with("注意：") {
            if let Some(prev) = current.take() {
                notes.push(prev);
            }
            current = Some(trimmed.to_string());
        } else if let Some(buf) = current.as_mut() {
            if line.starts_with(char::is_whitespace)
                && !trimmed.is_empty()
                && !is_note_continuation_boundary(trimmed)
            {
                let needs_space = !trimmed.starts_with(['\\', '/'])
                    && buf.ends_with([':', '：', ',', '，'])
                    || trimmed.starts_with("location")
                    || trimmed.starts_with("to ");
                if needs_space && !buf.ends_with(' ') {
                    buf.push(' ');
                }
                buf.push_str(trimmed);
            } else {
                notes.push(current.take().unwrap());
            }
        }
    }
    if let Some(last) = current.take() {
        notes.push(last);
    }

    static RE_EXPORT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?i)(?:"([^"]+)"|'([^']+)')\s+file\s+was\s+successfully\s+created"#).unwrap()
    });
    static RE_SGPLOT_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"列出写入\s+(.+?)\s+的图像输出").unwrap()
    });
    static RE_SGPLOT_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)(?:Listing|Writing)\s+image\s+output\s+(?:written\s+)?to\s+(.+)$").unwrap()
    });
    static RE_ODS_WRITING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)(?:Writing\s+([A-Z]+).*?file:|正在写入\s+([A-Z]+).*?文件[:：])\s*(.+)$").unwrap()
    });
    static RE_ODS_PDF_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"ODS\s+PDF.*?位置[:：]\s*(.+)$").unwrap()
    });
    static RE_ODS_PDF_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)ODS\s+PDF\s+printed.*?to\s+(.+)$").unwrap()
    });
    static RE_DATA_FILE_NAME: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)^(?:NOTE:|注意[:：])\s*(?:The\s+file|FILE)\b.*?(?:File\s*name|文件名)\s*=\s*([^,，\r\n]+)").unwrap()
    });
    static RE_DATA_FILE_QUOTED: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?i)^(?:NOTE:|注意[:：])\s*(?:The\s+file|FILE)\s+(?:'([^']+)'|"([^"]+)")"#).unwrap()
    });

    for note in &notes {
        if let Some(caps) = RE_EXPORT.captures(note) {
            if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
                push(m.as_str(), "", "", true);
            }
        }
        if let Some(caps) = RE_SGPLOT_ZH.captures(note) {
            push(&caps[1], "IMAGE", "", true);
        }
        if let Some(caps) = RE_SGPLOT_EN.captures(note) {
            push(&caps[1], "IMAGE", "", true);
        }
        if let Some(caps) = RE_ODS_WRITING.captures(note) {
            let dest = caps.get(1).or_else(|| caps.get(2)).map_or("", |m| m.as_str());
            push(&caps[3], dest, "", true);
        }
        if let Some(caps) = RE_ODS_PDF_ZH.captures(note) {
            push(&caps[1], "PRINTER", "PDF", true);
        }
        if let Some(caps) = RE_ODS_PDF_EN.captures(note) {
            push(&caps[1], "PRINTER", "PDF", true);
        }
        let mut data_file_matched = false;
        if let Some(caps) = RE_DATA_FILE_NAME.captures(note) {
            let candidate = clean_output_path(&caps[1]);
            if output_extension(candidate).as_deref() == Some("RTF") {
                push(candidate, "RTF", "", true);
                data_file_matched = true;
            }
        }
        if !data_file_matched && let Some(caps) = RE_DATA_FILE_QUOTED.captures(note) {
            if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
                let candidate = clean_output_path(m.as_str());
                if output_extension(candidate).as_deref() == Some("RTF") {
                    push(candidate, "RTF", "", true);
                }
            }
        }
    }

    out
}

fn parse_data_member(lib: &str, member: &str) -> Option<(String, String)> {
    let lib = lib.trim().to_ascii_uppercase();
    if !valid_sas_name(&lib) {
        return None;
    }
    let member = member.trim();
    let name = match member.rsplit_once('.') {
        Some((stem, memtype)) => {
            if !memtype.trim().eq_ignore_ascii_case("DATA") {
                return None;
            }
            stem.trim()
        }
        None => member,
    };
    if name.is_empty() || name.contains(['\r', '\n']) {
        return None;
    }
    Some((lib, name.to_ascii_uppercase()))
}

/// 汇总单次运行中真正输出/更新的数据集（不包含只读取的数据集或库中已有表）。
fn extract_output_dataset_targets(
    mem_events: &[com::DataMemberEvent],
    has_mem_sub: bool,
    run_log: &str,
) -> Vec<(String, String)> {
    let mut targets: Vec<(String, String)> = Vec::new();
    let mut deleted_after: HashSet<(String, String)> = HashSet::new();

    let upsert = |targets: &mut Vec<(String, String)>,
                  deleted_after: &mut HashSet<(String, String)>,
                  lib: String,
                  name: String| {
        let key = (lib, name);
        deleted_after.remove(&key);
        if !targets.iter().any(|t| t == &key) {
            targets.push(key);
        }
    };

    for ev in mem_events {
        let Some((lib, name)) = parse_data_member(&ev.lib, &ev.member) else {
            continue;
        };
        match ev.kind {
            com::DataMemberEventKind::Create
            | com::DataMemberEventKind::Replace
            | com::DataMemberEventKind::Rename => {
                upsert(&mut targets, &mut deleted_after, lib, name);
            }
            com::DataMemberEventKind::Delete => {
                let key = (lib, name);
                targets.retain(|t| t != &key);
                deleted_after.insert(key);
            }
        }
    }

    // 拼接 NOTE/注意 续行，避免 SAS 日志换行截断表名或关键字。
    let mut notes: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for raw in run_log.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("NOTE:") || trimmed.starts_with("注意:") || trimmed.starts_with("注意：") {
            if let Some(prev) = current.take() {
                notes.push(prev);
            }
            current = Some(trimmed.to_string());
        } else if let Some(buf) = current.as_mut() {
            if line.starts_with(char::is_whitespace) && !trimmed.is_empty() {
                if !buf.ends_with(' ') {
                    buf.push(' ');
                }
                buf.push_str(trimmed);
            } else {
                notes.push(current.take().unwrap());
            }
        }
    }
    if let Some(last) = current.take() {
        notes.push(last);
    }

    let push_note_target = |targets: &mut Vec<(String, String)>,
                            deleted_after: &HashSet<(String, String)>,
                            lib: &str,
                            name: &str| {
        let Some(key) = parse_data_member(lib, name) else {
            return;
        };
        if deleted_after.contains(&key) {
            return;
        }
        if !targets.iter().any(|t| t == &key) {
            targets.push(key);
        }
    };

    // 始终补充原位修改/追加/重命名（部分 IOM 场景不会触发 MemberCreate/MemberReplace）。
    static RE_SQL_MOD_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)rows?\s+(?:were|was)\s+(?:inserted\s+into|updated\s+in|deleted\s+from)\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_APPEND_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Appending\s+[^\s]+\s+to\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\b").unwrap()
    });
    static RE_SQL_MOD_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"行已(?:插入至|在|从)\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_APPEND_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"正在向\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s*追加").unwrap()
    });
    static RE_RENAME_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Changing\s+the\s+name\s+[A-Za-z0-9_.]+\s+to\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_RENAME_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"已将\s*[A-Za-z0-9_.]+\s*的名称更改为\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });

    // 仅在 CIDataServiceMemEvents 不可用时，使用日志兜底提取新建数据集。
    static RE_DS_CREATED_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)The\s+data\s+set\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s+has\s+\d+\s+observations").unwrap()
    });
    static RE_SQL_CREATED_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Table\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s+created").unwrap()
    });
    static RE_DS_CREATED_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"数据集\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s*有\s*\d+\s*个观测").unwrap()
    });
    static RE_SQL_CREATED_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"表\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s*创建完成").unwrap()
    });

    for note in &notes {
        for re in [
            &*RE_SQL_MOD_EN,
            &*RE_APPEND_EN,
            &*RE_SQL_MOD_ZH,
            &*RE_APPEND_ZH,
            &*RE_RENAME_EN,
            &*RE_RENAME_ZH,
        ] {
            if let Some(caps) = re.captures(note) {
                push_note_target(&mut targets, &deleted_after, &caps[1], &caps[2]);
            }
        }
        if !has_mem_sub {
            for re in [
                &*RE_DS_CREATED_EN,
                &*RE_SQL_CREATED_EN,
                &*RE_DS_CREATED_ZH,
                &*RE_SQL_CREATED_ZH,
            ] {
                if let Some(caps) = re.captures(note) {
                    push_note_target(&mut targets, &deleted_after, &caps[1], &caps[2]);
                }
            }
        }
    }

    targets
}

/// 确保离开作用域时把 LanguageService::Async 恢复为 false（元数据查询依赖同步模式）。
struct AsyncGuard<'a>(&'a IDispatch);

impl Drop for AsyncGuard<'_> {
    fn drop(&mut self) {
        let _ = com::put_property(self.0, "Async", Var::boolean(false));
    }
}

/// 离开作用域时关闭异步完成信号门控，避免后续同步元数据提交干扰状态。
struct SubmitGuard<'a>(&'a com::SubmitSignal);

impl Drop for SubmitGuard<'_> {
    fn drop(&mut self) {
        self.0.end_submit();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ObsSetting {
    Max,
    Count(u64),
}

impl ObsSetting {
    fn parse(raw: &str) -> Option<Self> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("MAX") {
            Some(Self::Max)
        } else {
            t.parse::<u64>().ok().map(Self::Count)
        }
    }

    fn as_sas_option(&self) -> String {
        match self {
            Self::Max => "max".to_string(),
            Self::Count(n) => n.to_string(),
        }
    }

    fn is_zero(&self) -> bool {
        matches!(self, Self::Count(0))
    }

    fn matches(&self, actual: &Self) -> bool {
        match self {
            Self::Max => matches!(
                actual,
                Self::Max | Self::Count(9_223_372_036_854_775_807) | Self::Count(2_147_483_647)
            ),
            Self::Count(n) => matches!(actual, Self::Count(m) if m == n),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReplaceSetting {
    Replace,
    NoReplace,
}

impl ReplaceSetting {
    fn parse(raw: &str) -> Option<Self> {
        let t = raw.trim();
        if t.eq_ignore_ascii_case("REPLACE") {
            Some(Self::Replace)
        } else if t.eq_ignore_ascii_case("NOREPLACE") {
            Some(Self::NoReplace)
        } else {
            None
        }
    }

    fn as_sas_option(self) -> &'static str {
        match self {
            Self::Replace => "replace",
            Self::NoReplace => "noreplace",
        }
    }
}

fn is_internal_howset(raw: &str) -> bool {
    let t = raw.trim();
    t.eq_ignore_ascii_case("Internal") || t == "内部"
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SessionState {
    obs: ObsSetting,
    syscc: i32,
    replace: ReplaceSetting,
    internal_stop: bool,
    internal_noreplace: bool,
}

impl SessionState {
    fn is_poisoned(&self) -> bool {
        self.internal_stop || self.internal_noreplace
    }

    fn read_code(prefix: &str) -> String {
        // 拆成两条短 %PUT 行，避免在 LS=64 下折行，且 OBS=0 时 %PUT 仍可执行。
        format!(
            "{prefix}%put @SI:OBS|%sysfunc(getoption(obs))|%sysfunc(getoption(obs,howset));\n\
             %put @SI:SYS|&syscc|%sysfunc(getoption(replace))|%sysfunc(getoption(replace,howset));"
        )
    }

    fn parse(log: &str) -> Result<Self, String> {
        let mut obs_entry: Option<(ObsSetting, bool)> = None;
        let mut sys_entry: Option<(i32, ReplaceSetting, bool)> = None;
        for line in log.lines().rev() {
            let trimmed = line.trim();
            if obs_entry.is_none()
                && let Some(rest) = trimmed.strip_prefix("@SI:OBS|")
            {
                let mut fields = rest.splitn(2, '|');
                if let (Some(obs_s), Some(howset)) = (fields.next(), fields.next())
                    && let Some(obs) = ObsSetting::parse(obs_s)
                {
                    let internal_stop = obs.is_zero() && is_internal_howset(howset);
                    obs_entry = Some((obs, internal_stop));
                }
            } else if sys_entry.is_none()
                && let Some(rest) = trimmed.strip_prefix("@SI:SYS|")
            {
                let mut fields = rest.splitn(3, '|');
                if let (Some(syscc_s), Some(rep_s), Some(howset)) =
                    (fields.next(), fields.next(), fields.next())
                    && let (Ok(syscc), Some(replace)) =
                        (syscc_s.trim().parse::<i32>(), ReplaceSetting::parse(rep_s))
                {
                    let internal_noreplace =
                        replace == ReplaceSetting::NoReplace && is_internal_howset(howset);
                    sys_entry = Some((syscc, replace, internal_noreplace));
                }
            }
            if obs_entry.is_some() && sys_entry.is_some() {
                break;
            }
        }
        let (Some((obs, internal_stop)), Some((syscc, replace, internal_noreplace))) =
            (obs_entry, sys_entry)
        else {
            return Err("无法读取 SAS 的 OBS 和 SYSCC".to_string());
        };
        Ok(Self {
            obs,
            syscc,
            replace,
            internal_stop,
            internal_noreplace,
        })
    }

    fn build_recovery_prefix(
        obs: &ObsSetting,
        replace: ReplaceSetting,
        restore_syscc: Option<i32>,
    ) -> String {
        let mut prefix = format!("options obs={} {};\n", obs.as_sas_option(), replace.as_sas_option());
        if let Some(syscc) = restore_syscc {
            prefix.push_str(&format!("%let syscc={syscc};\n"));
        }
        prefix
    }

    fn read(language: &IDispatch, prefix: &str) -> Result<Self, String> {
        let code = Self::read_code(prefix);
        let log = internal_log(language, &code)?;
        Self::parse(&log)
    }

    fn recover_to_default(language: &IDispatch) -> Result<Self, String> {
        com::call_method(language, "Reset", &[])?;
        let prefix = Self::build_recovery_prefix(&ObsSetting::Max, ReplaceSetting::Replace, None);
        Self::read(language, &prefix)
    }

    fn prepare_before_run(language: &IDispatch) -> Result<Self, String> {
        let state = Self::read(language, "")?;
        if state.is_poisoned() {
            Self::recover_to_default(language)
        } else {
            Ok(state)
        }
    }

    fn restore_after_run(
        &self,
        language: &IDispatch,
        log: &str,
        debug: bool,
        cancelled: bool,
    ) -> Result<(), String> {
        let after = if cancelled {
            match Self::read(language, "") {
                Ok(st) => st,
                Err(_) => {
                    let _ = com::call_method(language, "Reset", &[]);
                    Self::read(language, "")?
                }
            }
        } else {
            Self::read(language, "")?
        };
        if after.is_poisoned() {
            // 只改 OBS 会在下一步再次变成 0。Reset 清除语言服务的错误状态，不重建工作区。
            com::call_method(language, "Reset", &[])?;
            let target_obs = if !self.internal_stop {
                self.obs.clone()
            } else {
                ObsSetting::Max
            };
            let target_replace = if !self.internal_noreplace {
                self.replace
            } else {
                ReplaceSetting::Replace
            };
            let restore_syscc = debug.then_some(self.syscc);
            let prefix = Self::build_recovery_prefix(&target_obs, target_replace, restore_syscc);
            let restored = Self::read(language, &prefix)?;
            if restored.is_poisoned()
                || !target_obs.matches(&restored.obs)
                || restored.replace != target_replace
                || (debug && restored.syscc != self.syscc)
            {
                return Err("SAS 未恢复原有的 OBS、REPLACE 和 SYSCC".into());
            }
            return Ok(());
        }
        if debug
            && !self.internal_stop
            && after.syscc > self.syscc
            && log
                .lines()
                .any(|line| super::log::classify_line(line) == super::log::LogKind::Error)
        {
            // DATA _NULL_ 等步骤报错可能只提高 SYSCC，不进入语法检查。保留原始错误日志。
            let prefix = format!("%let syscc={};\n", self.syscc);
            let restored = Self::read(language, &prefix)?;
            if restored.is_poisoned()
                || !after.obs.matches(&restored.obs)
                || restored.syscc != self.syscc
            {
                return Err("SAS 未恢复原有的 OBS、REPLACE 和 SYSCC".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListingGpathEffect {
    Unchanged,
    UserCustom,
    ResetToDefault,
}

fn scan_sas_code_tokens<'a>(code: &'a str, mut on_stmt: impl FnMut(&[&'a str])) {
    use std::sync::LazyLock;
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)/\*.*?(?:\*/|\z)|%\*[^;]*;|'(?:''|[^'])*'|"(?:""|[^"])*"|\s+|\w+|."#)
            .unwrap()
    });
    let mut stmt: Vec<&'a str> = Vec::new();
    let mut pos = 0usize;
    let mut start = true;
    let mut data_end: Option<&str> = None;
    while let Some(token) = TOKEN.find_at(code, pos) {
        let t = token.as_str();
        pos = token.end();
        if t.starts_with(char::is_whitespace)
            || t == "\u{feff}"
            || t.starts_with("/*")
            || t.starts_with("%*")
        {
            continue;
        }
        if start && t == "*" {
            let Some(end) = code[pos..].find(';') else {
                break;
            };
            pos += end + 1;
            continue;
        }
        if t == ";" {
            if !stmt.is_empty() {
                on_stmt(&stmt);
                stmt.clear();
            }
            if let Some(end) = data_end.take() {
                for line in code[pos..].split_inclusive('\n') {
                    pos += line.len();
                    if line.trim_start().starts_with(end) {
                        break;
                    }
                }
            }
            start = true;
            continue;
        }
        data_end = if start {
            match t.to_ascii_lowercase().as_str() {
                "datalines" | "cards" | "lines" | "parmcards" => Some(";"),
                "datalines4" | "cards4" | "lines4" | "parmcards4" => Some(";;;;"),
                _ => None,
            }
        } else {
            None
        };
        if !t.starts_with('\'') && !t.starts_with('"') {
            stmt.push(t);
        }
        start = t.eq_ignore_ascii_case("then") || t.eq_ignore_ascii_case("else");
    }
    if !stmt.is_empty() {
        on_stmt(&stmt);
    }
}

fn analyze_listing_gpath_effect(code: &str) -> ListingGpathEffect {
    let mut effect = ListingGpathEffect::Unchanged;
    scan_sas_code_tokens(code, |stmt| {
        if stmt.len() >= 2
            && stmt[0].eq_ignore_ascii_case("ods")
            && stmt[1].eq_ignore_ascii_case("listing")
        {
            let has_gpath = stmt[2..].windows(2).any(|w| {
                w[0].eq_ignore_ascii_case("gpath") && w[1] == "="
            });
            effect = if has_gpath {
                ListingGpathEffect::UserCustom
            } else {
                ListingGpathEffect::ResetToDefault
            };
        }
    });
    effect
}

fn code_may_reopen_listing(code: &str, ods_events: &[com::OdsFileEvent]) -> bool {
    if !ods_events.is_empty() {
        return true;
    }
    let mut found = false;
    scan_sas_code_tokens(code, |stmt| {
        if !found && stmt.iter().any(|t| t.eq_ignore_ascii_case("ods")) {
            found = true;
        }
    });
    found
}

fn build_init_workspace_session_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes nosyntaxcheck;\n",
        "data _null_;\n",
        "    set sashelp.vdest(obs=max keep=destination);\n",
        "    if upcase(strip(destination))='LISTING' then do;\n",
        "        call execute('ods listing gpath=' || quote(strip(pathname('work')), \"'\") || ';');\n",
        "        stop;\n",
        "    end;\n",
        "run;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

fn build_ensure_listing_gpath_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes;\n",
        "data _null_;\n",
        "    set sashelp.vdest(obs=max keep=destination);\n",
        "    if upcase(strip(destination))='LISTING' then do;\n",
        "        call execute('ods listing gpath=' || quote(strip(pathname('work')), \"'\") || ';');\n",
        "        stop;\n",
        "    end;\n",
        "run;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

fn finish_session_after_run(
    w: &mut Workspace,
    before: Result<SessionState, String>,
    code: &str,
    log: &str,
    ods_events: &[com::OdsFileEvent],
    debug: bool,
    cancelled: bool,
    ev_tx: &AsyncSender<EngineEvent>,
) -> Result<(), String> {
    let restore_res = match before {
        Ok(state) => state.restore_after_run(&w.language, log, debug, cancelled),
        Err(e) => {
            if !debug {
                if let Ok(st) = SessionState::read(&w.language, "")
                    && st.is_poisoned()
                {
                    let _ = SessionState::recover_to_default(&w.language);
                }
            }
            Err(e)
        }
    };
    if cancelled {
        restore_res.map_err(|e| format!("停止后无法确认 SAS 会话状态已恢复：{e}"))?;
    } else if debug && let Err(e) = restore_res {
        let _ = ev_tx.send_blocking(EngineEvent::IdeWarning(format!(
            "WARNING: [SASIDE] 无法确认运行后 SAS 会话状态已恢复：{e}"
        )));
    }
    let effect = analyze_listing_gpath_effect(code);
    match effect {
        ListingGpathEffect::UserCustom => w.user_set_listing_gpath = true,
        ListingGpathEffect::ResetToDefault => w.user_set_listing_gpath = false,
        ListingGpathEffect::Unchanged => {}
    }
    if !w.user_set_listing_gpath
        && (matches!(effect, ListingGpathEffect::ResetToDefault)
            || code_may_reopen_listing(code, ods_events))
    {
        let _ = internal_log(&w.language, build_ensure_listing_gpath_code());
    }
    Ok(())
}

enum SubmitExit {
    Done,
    Shutdown,
    Lost(String),
}

fn submit_error(w: &Workspace, error: String, events: &AsyncSender<EngineEvent>) -> SubmitExit {
    // 仅探测原有 COM 服务，不再 Submit，避免将普通程序错误当作断线或重跑程序。
    if let Err(e) = com::get_property(&w.workspace, "LanguageService").and_then(|v| v.as_dispatch()) {
        return SubmitExit::Lost(format!("提交失败：{error}；SAS 语言服务不可用：{e}"));
    }
    let _ = events.send_blocking(EngineEvent::RunFailed(error));
    SubmitExit::Done
}

/// 优先以 Async=true + 复用的 CILanguageEvents 订阅流式执行并实时推送 LogChunk；
/// 若未挂接连接点或 Async 设置失败，则自动回退到同步 Submit。
/// Done 已发出终止回执；Shutdown 和 Lost 交给工作线程关闭会话并通知 UI。
fn run_submit(
    w: &mut Workspace,
    code: &str,
    debug: bool,
    cmd_rx: &mpsc::Receiver<Command>,
    deferred: &mut VecDeque<Command>,
    ev_tx: &AsyncSender<EngineEvent>,
    epoch: u64,
    current: &AtomicU64,
) -> SubmitExit {
    let start = Instant::now();
    let before = SessionState::prepare_before_run(&w.language);
    com::pump_messages();
    if skip_cancelled_submit(epoch, current, ev_tx) { return SubmitExit::Done; }
    let _ = ev_tx.send_blocking(EngineEvent::RunStarted { debug });
    let ods_collector = w.ods_sub.as_ref().map(|sub| sub.collector().clone());
    if let Some(collector) = &ods_collector {
        collector.begin_run();
    }
    let data_mem_collector = w.data_mem_sub.as_ref().map(|sub| sub.collector().clone());
    if let Some(collector) = &data_mem_collector {
        collector.begin_run();
    }
    let can_async = w.event_sub.is_some()
        && com::put_property(&w.language, "Async", Var::boolean(true)).is_ok();

    if can_async {
        let sub = w.event_sub.as_ref().expect("checked above");
        let _ = com::put_property(&w.language, "SuspendOnError", Var::boolean(false));
        let async_guard = AsyncGuard(&w.language);
        let submit_guard = SubmitGuard(sub.signal());

        com::pump_messages();
        sub.signal().begin_submit();
        if let Err(e) = com::call_method(&w.language, "Submit", &[user_code_arg(code)]) {
            drop(submit_guard);
            drop(async_guard);
            if let Some(collector) = &ods_collector {
                let _ = collector.end_run();
            }
            if let Some(collector) = &data_mem_collector {
                let _ = collector.end_run();
            }
            return submit_error(w, e, ev_tx);
        }

        let mut run_log = String::new();
        let mut listing = String::new();
        let mut cancel_at: Option<Instant> = None;
        let mut shutdown_requested = false;
        let mut flush_errors = 0u32;
        let mut last_flush_err = String::new();
        let mut last_list_poll = Instant::now();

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
                        run_log.push_str(&chunk);
                        let _ = ev_tx.send_blocking(EngineEvent::LogChunk(chunk));
                    }
                    Err(e) => {
                        // SAS 正在写入日志瞬间偶发转换异常；若连续失败约 1 秒则视为连接中断。
                        flush_errors += 1;
                        last_flush_err = e;
                        break;
                    }
                }
            }
            if flush_errors >= 25 {
                drop(submit_guard);
                drop(async_guard);
                if let Some(collector) = &ods_collector {
                    let _ = collector.end_run();
                }
                if let Some(collector) = &data_mem_collector {
                    let _ = collector.end_run();
                }
                return SubmitExit::Lost(format!("读取 SAS 日志连接中断: {last_flush_err}"));
            }

            if last_list_poll.elapsed() >= Duration::from_millis(500) {
                last_list_poll = Instant::now();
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
            }

            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    Command::Cancel => {
                        if cancel_at.is_none() && !sub.signal().is_done() {
                            match com::call_method(&w.language, "Cancel", &[]) {
                                Ok(_) => cancel_at = Some(Instant::now()),
                                Err(e) => {
                                    let _ = ev_tx.send_blocking(EngineEvent::IdeWarning(format!(
                                        "[SASIDE] SAS 未接受停止请求，继续等待实际执行结果：{e}"
                                    )));
                                }
                            }
                        }
                    }
                    Command::Shutdown => {
                        deferred.retain(|c| !matches!(c, Command::Submit { .. }));
                        if cancel_at.is_none() {
                            let _ = com::call_method(&w.language, "Cancel", &[]);
                            cancel_at = Some(Instant::now());
                        }
                        shutdown_requested = true;
                    }
                    other => deferred.push_back(other),
                }
            }

            if cancel_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(1500)) {
                break;
            }
            if !got_log && !sub.signal().is_done() {
                com::wait_for_messages(40);
            }
        }

        let elapsed = start.elapsed();
        let cancelled = cancel_at.is_some();
        let submit_done = sub.signal().is_done();
        drop(submit_guard);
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
                    run_log.push_str(&chunk);
                    let _ = ev_tx.send_blocking(EngineEvent::LogChunk(chunk));
                }
                Err(e) => {
                    let _ = ev_tx.send_blocking(EngineEvent::IdeWarning(format!(
                        "[SASIDE] 读取 SAS 日志失败: {e}"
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

        // 元数据查询前恢复同步模式；保留 w.event_sub、w.ods_sub 与 w.data_mem_sub 供下次运行复用。
        drop(async_guard);
        com::pump_messages();
        let ods_events = ods_collector.map(|c| c.end_run()).unwrap_or_default();
        let has_mem_sub = data_mem_collector.is_some();
        let mem_events = data_mem_collector.map(|c| c.end_run()).unwrap_or_default();

        if shutdown_requested {
            return SubmitExit::Shutdown;
        }
        let reset = cancelled && !submit_done;
        if reset && let Err(e) = com::call_method(&w.language, "Reset", &[]) {
            return SubmitExit::Lost(format!("停止超时且语言服务重置失败，无法确认执行结果：{e}"));
        }
        if let Err(e) = finish_session_after_run(w, before, code, &run_log, &ods_events, debug, cancelled, ev_tx) {
            return SubmitExit::Lost(e);
        }
        if cancelled {
            let libraries = match query_libraries(Some(w)) {
                Ok(libraries) => libraries,
                Err(e) => return SubmitExit::Lost(format!("停止后无法确认 SAS 会话可用：{e}")),
            };
            // 中断后的数据集和文件可能不完整，不触发自动比较和输出检查。
            let _ = ev_tx.send_blocking(EngineEvent::RunCancelled { listing, elapsed, reset, libraries });
            return SubmitExit::Done;
        }
        let fast_mappings = super::fast_io::parse_fast_flush_mappings(&run_log);
        let (output_files, fast_path_map) =
            remap_staged_outputs(extract_output_files(&ods_events, &run_log), &fast_mappings);
        if !output_files.is_empty() {
            let checks = check_rtf_output_pages(&w.workspace, &output_files, &fast_path_map);
            let _ = ev_tx.send_blocking(EngineEvent::OutputFiles(output_files));
            if !checks.is_empty() {
                let _ = ev_tx.send_blocking(EngineEvent::RtfPageChecks(checks));
            }
        }
        let compare_reqs = extract_proc_compare_requests(code, &run_log, &listing);
        if !compare_reqs.is_empty() {
            let _ = ev_tx.send_blocking(EngineEvent::ProcCompareDetected(compare_reqs));
        }
        let libraries = query_libraries(Some(w));
        let output_targets = extract_output_dataset_targets(&mem_events, has_mem_sub, &run_log);
        let datasets = query_specific_datasets(&w.language, &output_targets);
        let _ = ev_tx.send_blocking(EngineEvent::RunFinished {
            log: String::new(),
            listing,
            elapsed,
            datasets,
            libraries,
        });
        SubmitExit::Done
    } else {
        let _ = com::put_property(&w.language, "Async", Var::boolean(false));
        match com::call_method(&w.language, "Submit", &[user_code_arg(code)]) {
            Ok(_) => {
                let elapsed = start.elapsed();
                let (log, listing) = collect_output(&w.language, ev_tx);
                com::pump_messages();
                let ods_events = ods_collector.map(|c| c.end_run()).unwrap_or_default();
                let has_mem_sub = data_mem_collector.is_some();
                let mem_events = data_mem_collector.map(|c| c.end_run()).unwrap_or_default();
                if let Err(e) = finish_session_after_run(w, before, code, &log, &ods_events, debug, false, ev_tx) {
                    return SubmitExit::Lost(e);
                }
                let fast_mappings = super::fast_io::parse_fast_flush_mappings(&log);
                let (output_files, fast_path_map) =
                    remap_staged_outputs(extract_output_files(&ods_events, &log), &fast_mappings);
                if !output_files.is_empty() {
                    let checks = check_rtf_output_pages(&w.workspace, &output_files, &fast_path_map);
                    let _ = ev_tx.send_blocking(EngineEvent::OutputFiles(output_files));
                    if !checks.is_empty() {
                        let _ = ev_tx.send_blocking(EngineEvent::RtfPageChecks(checks));
                    }
                }
                let compare_reqs = extract_proc_compare_requests(code, &log, &listing);
                if !compare_reqs.is_empty() {
                    let _ = ev_tx.send_blocking(EngineEvent::ProcCompareDetected(compare_reqs));
                }
                let libraries = query_libraries(Some(w));
                let output_targets = extract_output_dataset_targets(&mem_events, has_mem_sub, &log);
                let datasets = query_specific_datasets(&w.language, &output_targets);
                let _ = ev_tx.send_blocking(EngineEvent::RunFinished {
                    log,
                    listing,
                    elapsed,
                    datasets,
                    libraries,
                });
            }
            Err(e) => {
                if let Some(collector) = &ods_collector {
                    let _ = collector.end_run();
                }
                if let Some(collector) = &data_mem_collector {
                    let _ = collector.end_run();
                }
                return submit_error(w, e, ev_tx);
            }
        }
        SubmitExit::Done
    }
}

fn split_sas_dataset_ref(raw: &str) -> Option<(String, String)> {
    let s = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '.'));
    if s.is_empty() || s.contains('&') || s.contains('%') {
        return None;
    }
    let (lib, name) = match s.split_once('.') {
        Some((l, n)) => (l.trim(), n.trim()),
        None => ("WORK", s),
    };
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return None;
    }
    Some((lib.to_ascii_uppercase(), name.to_ascii_uppercase()))
}

fn strip_sas_block_comments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let bytes = code.as_bytes();
    let mut i = 0;
    let mut in_comment = false;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if in_comment {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_comment = false;
                i += 2;
                out.push(' ');
            } else {
                i += 1;
            }
            continue;
        }
        if let Some(q) = quote {
            out.push(b as char);
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_comment = true;
            i += 2;
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
        }
        out.push(b as char);
        i += 1;
    }
    out
}

#[derive(Clone, Debug, Default)]
struct ParsedCompareBlock {
    base: Option<(String, String)>,
    comp: Option<(String, String)>,
    keys: Vec<String>,
    tolerance: f64,
}

fn parse_proc_compare_blocks(code: &str) -> Vec<ParsedCompareBlock> {
    static RE_BLOCK: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?is)\bproc\s+compare\b(.*?);(.*?)(?:\brun\s*;|\bquit\s*;|$)").unwrap()
    });
    static RE_BASE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:base|data)\s*=\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)").unwrap()
    });
    static RE_COMP: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:compare|comp|c)\s*=\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)").unwrap()
    });
    static RE_CRIT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:criterion|crit)\s*=\s*([0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)").unwrap()
    });
    static RE_ID: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?is)(?:^|;)\s*id\s+([^;]+);").unwrap()
    });

    let cleaned = strip_sas_block_comments(code);
    let mut blocks = Vec::new();
    for caps in RE_BLOCK.captures_iter(&cleaned) {
        let header = &caps[1];
        let body = &caps[2];
        let base = RE_BASE.captures(header).and_then(|c| split_sas_dataset_ref(&c[1]));
        let comp = RE_COMP.captures(header).and_then(|c| split_sas_dataset_ref(&c[1]));
        let tolerance = RE_CRIT
            .captures(header)
            .and_then(|c| c[1].parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let mut keys = Vec::new();
        for id_caps in RE_ID.captures_iter(body) {
            for tok in id_caps[1].split_whitespace() {
                if valid_sas_name(tok) {
                    keys.push(tok.to_ascii_uppercase());
                }
            }
        }
        blocks.push(ParsedCompareBlock {
            base,
            comp,
            keys,
            tolerance,
        });
    }
    blocks
}

/// 从 listing、提交代码和日志中提取本次运行执行过的 `PROC COMPARE` 对比对。
fn extract_proc_compare_requests(
    code: &str,
    run_log: &str,
    listing: &str,
) -> Vec<crate::diff::CompareRequest> {
    static RE_LIST_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"比较\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)\s+与\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_LIST_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Comparison\s+of\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)\s+with\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_READ_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"从数据集\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)\.?\s+读取了").unwrap()
    });
    static RE_READ_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)observations?\s+read\s+from\s+the\s+data\s+set\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });

    let blocks = parse_proc_compare_blocks(code);
    let mut out: Vec<crate::diff::CompareRequest> = Vec::new();
    let push_pair = |out: &mut Vec<crate::diff::CompareRequest>,
                     base: (String, String),
                     comp: (String, String),
                     hint: Option<&ParsedCompareBlock>| {
        let matched = blocks
            .iter()
            .find(|b| b.base.as_ref() == Some(&base) && b.comp.as_ref() == Some(&comp))
            .or(hint);
        let req = crate::diff::CompareRequest {
            base_lib: base.0,
            base_name: base.1,
            comp_lib: comp.0,
            comp_name: comp.1,
            keys: matched.map(|b| b.keys.clone()).unwrap_or_default(),
            tolerance: matched.map_or(0.0, |b| b.tolerance),
        };
        if !out.iter().any(|existing| existing.same_pair(&req)) {
            out.push(req);
        }
    };

    // 1. 优先从 listing 解析（可准确覆盖宏内调用的 PROC COMPARE）。
    for re in [&*RE_LIST_ZH, &*RE_LIST_EN] {
        for caps in re.captures_iter(listing) {
            if let (Some(base), Some(comp)) = (
                split_sas_dataset_ref(&caps[1]),
                split_sas_dataset_ref(&caps[2]),
            ) {
                let single_hint = (blocks.len() == 1).then(|| &blocks[0]);
                push_pair(&mut out, base, comp, single_hint);
            }
        }
    }
    if !out.is_empty() {
        return out;
    }

    // 2. listing 为空（如 noprint / ods listing close）时，结合日志中 PROCEDURE COMPARE 前的两条读取记录。
    if run_log.to_ascii_uppercase().contains("PROCEDURE COMPARE") {
        let mut recent_reads: Vec<(String, String)> = Vec::new();
        for line in run_log.lines() {
            if let Some(caps) = RE_READ_ZH.captures(line).or_else(|| RE_READ_EN.captures(line)) {
                if let Some(ds) = split_sas_dataset_ref(&caps[1]) {
                    recent_reads.push(ds);
                    if recent_reads.len() > 2 {
                        recent_reads.remove(0);
                    }
                }
            } else if line.to_ascii_uppercase().contains("PROCEDURE COMPARE") {
                if recent_reads.len() == 2 {
                    let single_hint = (blocks.len() == 1).then(|| &blocks[0]);
                    push_pair(&mut out, recent_reads[0].clone(), recent_reads[1].clone(), single_hint);
                }
                recent_reads.clear();
            }
        }
    }
    if !out.is_empty() {
        return out;
    }

    // 3. 兜底：若代码包含字面量 proc compare 且日志确有 COMPARE 执行记录。
    if run_log.to_ascii_uppercase().contains("COMPARE") {
        for block in &blocks {
            if let (Some(base), Some(comp)) = (&block.base, &block.comp) {
                push_pair(&mut out, base.clone(), comp.clone(), Some(block));
            }
        }
    }

    out
}

fn remap_staged_outputs(
    mut output_files: Vec<OutputFileInfo>,
    fast_mappings: &[(String, String)],
) -> (Vec<OutputFileInfo>, HashMap<String, String>) {
    let mut fast_path_map: HashMap<String, String> = HashMap::new();
    if fast_mappings.is_empty() {
        return (output_files, fast_path_map);
    }
    for (fast, orig) in fast_mappings {
        fast_path_map.insert(normalize_output_key(orig), fast.clone());
    }
    let mut seen = HashSet::new();
    for file in &mut output_files {
        let file_key = normalize_output_key(&file.path);
        if let Some((_, orig)) = fast_mappings
            .iter()
            .find(|(fast, _)| normalize_output_key(fast) == file_key)
        {
            file.path = orig.clone();
        }
    }
    output_files.retain(|f| seen.insert(normalize_output_key(&f.path)));
    for (_, orig) in fast_mappings {
        if seen.insert(normalize_output_key(orig)) {
            output_files.push(OutputFileInfo {
                path: orig.clone(),
                kind: output_kind(orig, "", ""),
            });
        }
    }
    (output_files, fast_path_map)
}

fn check_rtf_output_pages(
    workspace: &IDispatch,
    output_files: &[OutputFileInfo],
    fast_path_map: &HashMap<String, String>,
) -> Vec<RtfPageCheck> {
    let mut checks = Vec::new();
    for file in output_files {
        let is_rtf = file.kind.eq_ignore_ascii_case("RTF")
            || file.path.to_ascii_lowercase().ends_with(".rtf");
        if !is_rtf {
            continue;
        }
        let read_path = fast_path_map
            .get(&normalize_output_key(&file.path))
            .map_or(file.path.as_str(), String::as_str);
        let local = std::path::Path::new(read_path);
        let bytes = if local.is_file() {
            std::fs::read(local).map_err(|e| format!("读取 RTF 文件失败: {e}"))
        } else {
            com::read_remote_file(workspace, read_path, MAX_REMOTE_OUTPUT_BYTES)
        };
        let result = bytes.and_then(|data| crate::rtf::analyze_rtf_pages(&data));
        checks.push(RtfPageCheck {
            path: file.path.clone(),
            file_name: file.file_name().to_string(),
            result,
        });
    }
    checks
}

/// 启动时 SAS 会自动写入版权与初始化日志，先清空并按类似 SAS EG 的安全默认值初始化会话。
fn prepare_workspace(language: &IDispatch) {
    clear_startup_output(language);
    let _ = internal_log(language, build_init_workspace_session_code());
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
fn collect_output(language: &IDispatch, ev_tx: &AsyncSender<EngineEvent>) -> (String, String) {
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
                    let _ = ev_tx.send_blocking(EngineEvent::IdeWarning(format!(
                        "[SASIDE] 读取 SAS 日志失败: {e}"
                    )));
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

fn metadata_log_needs_syntaxcheck_recovery(log: &str) -> bool {
    let mut has_end = false;
    for line in log.split(['\r', '\n']) {
        let line = line.trim_start().trim_end_matches(' ');
        if line == "@SI:END" {
            has_end = true;
        } else if super::log::classify_line(line) == super::log::LogKind::Error {
            return false;
        }
    }
    !has_end
}

/// IOM 工作区可能在另一台机器上。只通过同一会话的 LanguageService 回传元数据，
/// 不把客户端临时路径交给 SAS，也不将内部查询输出并入用户日志。
fn metadata_log(language: &IDispatch, body: &str) -> Result<String, String> {
    // SET 读到空表会立即结束当前 DATA 步，结束标记必须独立输出。
    let code = format!(
        "data _null_;\nif _n_=1 then putlog '@SI:BEGIN';\n{body}\nrun;\n\
         data _null_; putlog '@SI:END'; run;"
    );
    let log = internal_log(language, &code)?;
    if metadata_log_needs_syntaxcheck_recovery(&log)
        && let Ok(state) = SessionState::read(language, "")
        && state.is_poisoned()
        && SessionState::recover_to_default(language).is_ok()
    {
        return internal_log(language, &code);
    }
    Ok(log)
}

fn internal_log(language: &IDispatch, code: &str) -> Result<String, String> {
    let submitted = com::call_method(language, "Submit", &[Var::bstr(code)]);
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
        "set sashelp.vlibnam(obs=max keep=libname);\nputlog '@SI:L|' libname;",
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

/// 按需展开逻辑库和输出数据集查询共用一套元数据查询。按字符拆分长标签，避免日志折行截断中文。
fn query_datasets_where(language: &IDispatch, filter: &str) -> Result<Vec<DatasetMeta>, String> {
    let body = format!(r#"
        length _si_part $48;
        set sashelp.vtable(obs=max keep=libname memname memtype nobs nvar modate memlabel);
        where memtype='DATA' and ({filter});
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
    if !valid_sas_name(lib) {
        return Err(format!("无效的逻辑库名: {lib}"));
    }
    let filter = format!("libname='{}'", lib.to_ascii_uppercase());
    let mut out: Vec<_> = query_datasets_where(language, &filter)?.into_iter()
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

fn query_completion_catalog(
    language: &IDispatch,
    libs: Option<&[String]>,
) -> Result<Vec<(String, Vec<String>)>, String> {
    let where_clause = match libs {
        Some(list) if !list.is_empty() => {
            let mut quoted = Vec::new();
            for lib in list {
                let up = lib.trim().to_ascii_uppercase();
                if valid_sas_name(&up) {
                    quoted.push(format!("'{up}'"));
                }
            }
            if quoted.is_empty() {
                return Ok(Vec::new());
            }
            format!("memtype in ('DATA', 'VIEW') and upcase(libname) in ({})", quoted.join(", "))
        }
        Some(_) => return Ok(Vec::new()),
        None => {
            "memtype in ('DATA', 'VIEW') and upcase(libname) not in ('MAPS', 'MAPSSAS', 'MAPSGFK')"
                .to_string()
        }
    };
    let body = format!(
        r#"
        set sashelp.vmember(obs=max keep=libname memname memtype);
        where {where_clause};
        if _n_ > 5000 then stop;
        putlog '@SI:M|' libname '|' memname;"#
    );
    parse_completion_catalog(&metadata_log(language, &body)?)
}

fn sas_quote_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn parse_sasautos_log(log: &str) -> Result<Vec<String>, String> {
    let mut rows = metadata_rows(log)?.into_iter().peekable();
    let mut opt_raw = String::new();
    let mut filerefs: HashMap<String, Vec<String>> = HashMap::new();
    let mut cur_ref: Option<String> = None;

    while let Some(row) = rows.next() {
        if let Some(part) = row.strip_prefix("O|") {
            opt_raw.push_str(part);
            if rows.peek().is_some_and(|r| r.starts_with("O|")) {
                opt_raw.extend(std::iter::repeat_n(
                    ' ',
                    12usize.saturating_sub(part.chars().count()),
                ));
            }
        } else if let Some(ref_name) = row.strip_prefix("F|") {
            let name = ref_name.trim().to_ascii_uppercase();
            if !name.is_empty() {
                cur_ref = Some(name);
            }
        } else if row.starts_with("P|") {
            let mut xpath = String::new();
            let mut part = row.strip_prefix("P|").unwrap_or("");
            loop {
                xpath.push_str(part);
                if let Some(next_part) = rows.peek().and_then(|r| r.strip_prefix("P|")) {
                    xpath.extend(std::iter::repeat_n(
                        ' ',
                        12usize.saturating_sub(part.chars().count()),
                    ));
                    rows.next();
                    part = next_part;
                } else {
                    break;
                }
            }
            let xpath = xpath.trim();
            if let (Some(rf), false) = (&cur_ref, xpath.is_empty()) {
                let entry = filerefs.entry(rf.clone()).or_default();
                if !entry.iter().any(|existing| existing == xpath) {
                    entry.push(xpath.to_string());
                }
            }
        }
    }

    let mut dirs = Vec::new();
    let mut push_unique = |path: String| {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = normalize_sasautos_dir_key(trimmed);
        if !dirs.iter().any(|d: &String| normalize_sasautos_dir_key(d) == key) {
            dirs.push(trimmed.to_string());
        }
    };

    for (val, quoted) in parse_sasautos_option_tokens(&opt_raw) {
        if quoted {
            push_unique(val);
        } else if let Some(paths) = filerefs.get(&val.to_ascii_uppercase()) {
            for p in paths {
                push_unique(p.clone());
            }
        }
    }

    Ok(dirs)
}

fn normalize_sasautos_dir_key(dir: &str) -> String {
    let t = dir.trim().trim_end_matches(['\\', '/']);
    if t.contains('\\') || t.as_bytes().get(1) == Some(&b':') {
        t.replace('/', "\\").to_ascii_lowercase()
    } else {
        t.to_string()
    }
}

fn parse_sasautos_option_tokens(raw: &str) -> Vec<(String, bool)> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed);
    let bytes = inner.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let q = bytes[i];
            i += 1;
            let mut val = String::new();
            while i < len {
                if bytes[i] == q {
                    if i + 1 < len && bytes[i + 1] == q {
                        val.push(q as char);
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    let ch = inner[i..].chars().next().unwrap();
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !val.is_empty() {
                out.push((val, true));
            }
        } else {
            let start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b','
                && bytes[i] != b')'
            {
                i += 1;
            }
            let tok = inner[start..i].trim();
            if !tok.is_empty() {
                out.push((tok.to_string(), false));
            }
        }
    }
    out
}

fn query_sasautos(language: &IDispatch) -> Result<SasautosInfo, String> {
    let body = r#"
        length _si_opt $2048 _si_cur $32 _si_part $48 _si_xp $1024;
        retain _si_cur '';
        if _n_=1 then do;
            _si_opt=strip(getoption('sasautos'));
            _si_olen=klength(_si_opt);
            do _si_i=1 to _si_olen by 12;
                _si_part=ksubstr(_si_opt,_si_i,min(12,_si_olen-_si_i+1));
                putlog '@SI:O|' _si_part $char48.;
            end;
        end;
        set sashelp.vextfl(obs=max keep=fileref xpath);
        if not missing(fileref) then _si_cur=upcase(strip(fileref));
        if not missing(_si_cur) and not missing(xpath) then do;
            _si_xp=strip(translate(xpath,'  ','0D0A'x));
            putlog '@SI:F|' _si_cur;
            _si_len=klength(_si_xp);
            do _si_i=1 to _si_len by 12;
                _si_part=ksubstr(_si_xp,_si_i,min(12,_si_len-_si_i+1));
                putlog '@SI:P|' _si_part $char48.;
            end;
        end;"#;
    let dirs = parse_sasautos_log(&metadata_log(language, body)?)?;
    let remote_dirs: Vec<String> = dirs
        .iter()
        .filter(|d| !std::path::Path::new(d.as_str()).is_dir())
        .cloned()
        .collect();
    let remote_files = if remote_dirs.is_empty() {
        HashMap::new()
    } else {
        query_remote_sasautos_files(language, &remote_dirs).unwrap_or_default()
    };
    Ok(SasautosInfo { dirs, remote_files })
}

fn query_remote_sasautos_files(
    language: &IDispatch,
    remote_dirs: &[String],
) -> Result<HashMap<String, Vec<String>>, String> {
    let mut blocks = String::new();
    for (idx, dir) in remote_dirs.iter().take(24).enumerate() {
        let dir_q = sas_quote_str(dir);
        blocks.push_str(&format!(
            "_si_rc=filename('_si_sd',{dir_q});\n\
             if _si_rc=0 then do;\n\
               _si_did=dopen('_si_sd');\n\
               if _si_did>0 then do;\n\
                 _si_n=min(dnum(_si_did),2000);\n\
                 putlog '@SI:D|{idx}';\n\
                 do _si_k=1 to _si_n;\n\
                   _si_fn=strip(dread(_si_did,_si_k));\n\
                   if index(_si_fn,'.')>0 and lowcase(scan(_si_fn,-1,'.'))='sas' then do;\n\
                     _si_len=klength(_si_fn);\n\
                     do _si_i=1 to _si_len by 12;\n\
                       _si_part=ksubstr(_si_fn,_si_i,min(12,_si_len-_si_i+1));\n\
                       putlog '@SI:M|' _si_part $char48.;\n\
                     end;\n\
                     putlog '@SI:E|';\n\
                   end;\n\
                 end;\n\
                 _si_rc=dclose(_si_did);\n\
               end;\n\
               _si_rc=filename('_si_sd');\n\
             end;\n"
        ));
    }
    let body = format!("length _si_fn $256 _si_part $48;\n{blocks}");
    parse_remote_sasautos_files(&metadata_log(language, &body)?, remote_dirs)
}

fn parse_remote_sasautos_files(
    log: &str,
    remote_dirs: &[String],
) -> Result<HashMap<String, Vec<String>>, String> {
    let mut rows = metadata_rows(log)?.into_iter().peekable();
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut cur_dir: Option<&str> = None;
    let mut cur_name = String::new();

    while let Some(row) = rows.next() {
        if let Some(idx_s) = row.strip_prefix("D|") {
            cur_name.clear();
            cur_dir = idx_s
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|i| remote_dirs.get(i))
                .map(String::as_str);
        } else if let Some(part) = row.strip_prefix("M|") {
            cur_name.push_str(part);
            if rows.peek().is_some_and(|r| r.starts_with("M|")) {
                cur_name.extend(std::iter::repeat_n(
                    ' ',
                    12usize.saturating_sub(part.chars().count()),
                ));
            }
        } else if row.starts_with("E|") {
            let name = cur_name.trim();
            if let (Some(dir), false) = (cur_dir, name.is_empty()) {
                if let Some((stem, ext)) = name.rsplit_once('.') {
                    if ext.eq_ignore_ascii_case("sas") && !stem.is_empty() {
                        let sep = if dir.contains('/') && !dir.contains('\\') {
                            '/'
                        } else {
                            '\\'
                        };
                        let full = format!("{}{sep}{name}", dir.trim_end_matches(['\\', '/']));
                        let list = out.entry(stem.to_ascii_lowercase()).or_default();
                        if !list.iter().any(|existing| existing == &full) {
                            list.push(full);
                        }
                    }
                }
            }
            cur_name.clear();
        }
    }

    Ok(out)
}

fn fetch_remote_macro_source(workspace: &IDispatch, remote_path: &str) -> Result<String, String> {
    const MAX_MACRO_BYTES: usize = 4 * 1024 * 1024;
    let bytes = com::read_remote_file(workspace, remote_path, MAX_MACRO_BYTES)?;
    if bytes.contains(&0) {
        return Err("远程宏文件包含二进制内容，无法作为源码打开".to_string());
    }
    Ok(crate::macro_nav::decode_sas_bytes(&bytes))
}

fn apply_io_tuning(language: &IDispatch, enabled: bool) -> Result<(), String> {
    let opts = if enabled {
        "options bufsize=64k bufno=20 ibufsize=max ibufno=16;"
    } else {
        "options bufsize=0 bufno=1 ibufsize=0 ibufno=0;"
    };
    let code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         {opts}\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    let log = internal_log(language, &code)?;
    if let Some(err) = log
        .lines()
        .find(|l| super::log::classify_line(l) == super::log::LogKind::Error)
    {
        return Err(err.trim().to_string());
    }
    Ok(())
}

fn emit_fast_cache_status(
    w: &Workspace,
    notice: Result<String, String>,
    ev_tx: &AsyncSender<EngineEvent>,
) {
    let mut cached_libs: Vec<CachedLibState> = w
        .cached_libs
        .iter()
        .map(|(lib, rec)| CachedLibState {
            lib: lib.clone(),
            cached_tables: rec.cached_tables.len(),
            full_cached: rec.full_cached,
        })
        .collect();
    cached_libs.sort_by(|a, b| a.lib.cmp(&b.lib));
    let mut sasfile_pins: Vec<(String, String)> = w.sasfile_pins.iter().cloned().collect();
    sasfile_pins.sort();
    let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
        cached_libs,
        sasfile_pins,
        notice,
    });
}

fn cache_library(
    w: &mut Workspace,
    lib: &str,
    tables: Option<&[String]>,
    refresh: bool,
) -> Result<String, String> {
    let started = Instant::now();
    let lib_up = lib.trim().to_ascii_uppercase();
    if !valid_sas_name(&lib_up) {
        return Err(format!("无效的逻辑库名: {lib}"));
    }
    if matches!(lib_up.as_str(), "WORK" | "SASHELP" | "SASUSER") || lib_up.starts_with("MAPS") {
        return Err(format!("系统库 {lib_up} 无需缓存到高速盘"));
    }

    if !w.cached_libs.contains_key(&lib_up) {
        let meta_body = format!(
            r#"
            set sashelp.vlibnam(obs=max keep=libname engine level path);
            where upcase(libname)='{lib_up}';
            putlog '@SI:P|' engine '|' level :best32. '|' path;"#
        );
        let log = metadata_log(&w.language, &meta_body)?;
        let rows = metadata_rows(&log)?;
        let Some((eng, orig_paths)) = super::fast_io::parse_lib_meta_rows(&rows) else {
            return Err(format!("无法获取逻辑库 {lib_up} 的物理路径（可能未分配）"));
        };
        if !matches!(eng.as_str(), "V9" | "BASE" | "V8" | "V7" | "V6") {
            return Err(format!("逻辑库 {lib_up} 的引擎 ({eng}) 不支持高速盘缓存"));
        }
        let dir_body = format!(
            r#"
            length _w _d $512;
            _w = pathname('work');
            _d = dcreate('_saside_cache_{lib_up}', _w);
            if missing(_d) then _d = cats(_w, ifc(index(_w, '\') > 0, '\', '/'), '_saside_cache_{lib_up}');
            putlog '@SI:DIR|' _d;"#
        );
        let dir_log = metadata_log(&w.language, &dir_body)?;
        let dir_rows = metadata_rows(&dir_log)?;
        let cache_dir = dir_rows
            .iter()
            .find_map(|r| r.strip_prefix("DIR|").map(|s| s.trim().to_string()))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("无法在服务器 WORK 下创建缓存目录（{lib_up}）"))?;
        w.cached_libs.insert(
            lib_up.clone(),
            CachedLibRecord {
                orig_paths,
                cache_dir,
                cached_tables: HashSet::new(),
                full_cached: false,
            },
        );
    }

    let (orig_paths, cache_dir, to_copy, skip_copy) = {
        let rec = w.cached_libs.get(&lib_up).expect("inserted above");
        let to_copy = match tables {
            Some(list) => {
                let mut valid = Vec::new();
                for t in list {
                    let tu = t.trim().to_ascii_uppercase();
                    if valid_sas_name(&tu)
                        && (refresh || !rec.cached_tables.contains(&tu))
                        && !valid.contains(&tu)
                    {
                        valid.push(tu);
                    }
                }
                Some(valid)
            }
            None => None,
        };
        let skip = match (&to_copy, refresh) {
            (Some(v), false) => v.is_empty(),
            (None, false) => rec.full_cached,
            _ => false,
        };
        (rec.orig_paths.clone(), rec.cache_dir.clone(), to_copy, skip)
    };

    if skip_copy {
        let count = w.cached_libs.get(&lib_up).map_or(0, |r| r.cached_tables.len());
        return Ok(format!("{lib_up} 所需数据已在服务器高速盘缓存中（共 {count} 张表）"));
    }

    let orig_list = orig_paths
        .iter()
        .map(|p| sas_quote_str(p))
        .collect::<Vec<_>>()
        .join(" ");
    let cache_q = sas_quote_str(&cache_dir);
    let select_stmt = match &to_copy {
        Some(list) if !list.is_empty() => format!("select {};", list.join(" ")),
        _ => String::new(),
    };
    let copy_code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         libname _si_orig ({orig_list}) access=readonly;\n\
         libname _si_fast {cache_q};\n\
         proc copy in=_si_orig out=_si_fast memtype=data;\n\
           {select_stmt}\n\
         run;\n\
         %put @SI:BEGIN;\n\
         data _null_;\n\
           set sashelp.vtable(obs=max keep=libname memname memtype);\n\
           where libname='_SI_FAST' and memtype='DATA';\n\
           putlog '@SI:T|' memname;\n\
         run;\n\
         %put @SI:END;\n\
         libname _si_orig clear;\n\
         libname _si_fast clear;\n\
         libname {lib_up} ({cache_q} {orig_list}) access=readonly;\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    let log = internal_log(&w.language, &copy_code)?;
    let copied_tables: HashSet<String> = metadata_rows(&log)
        .map_err(|e| format!("缓存 {lib_up} 失败: {e}"))?
        .into_iter()
        .filter_map(|r| r.strip_prefix("T|").map(|s| s.trim().to_ascii_uppercase()))
        .filter(|s| !s.is_empty())
        .collect();
    if copied_tables.is_empty()
        && let Some(err) = log
            .lines()
            .find(|l| super::log::classify_line(l) == super::log::LogKind::Error)
    {
        return Err(format!("缓存 {lib_up} 失败: {}", err.trim()));
    }
    let count = {
        let rec = w.cached_libs.get_mut(&lib_up).expect("present");
        rec.cached_tables = copied_tables;
        if tables.is_none() {
            rec.full_cached = true;
        }
        rec.cached_tables.len()
    };
    Ok(format!(
        "已缓存 {lib_up} 到服务器高速盘（共 {count} 张表，用时 {} ms）",
        started.elapsed().as_millis()
    ))
}

fn restore_library(w: &mut Workspace, lib: &str) -> Result<String, String> {
    let lib_up = lib.trim().to_ascii_uppercase();
    let Some(rec) = w.cached_libs.remove(&lib_up) else {
        return Ok(format!("{lib_up} 当前未使用高速盘缓存"));
    };
    let pins: Vec<String> = w
        .sasfile_pins
        .iter()
        .filter(|(l, _)| l == &lib_up)
        .map(|(_, n)| n.clone())
        .collect();
    let mut close_stmts = String::new();
    for name in &pins {
        close_stmts.push_str(&format!("sasfile {lib_up}.{name} close;\n"));
        w.sasfile_pins.remove(&(lib_up.clone(), name.clone()));
    }
    let orig_list = rec
        .orig_paths
        .iter()
        .map(|p| sas_quote_str(p))
        .collect::<Vec<_>>()
        .join(" ");
    let code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         {close_stmts}\
         libname {lib_up} ({orig_list});\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    let log = internal_log(&w.language, &code)?;
    if let Some(err) = log
        .lines()
        .find(|l| super::log::classify_line(l) == super::log::LogKind::Error)
    {
        return Err(format!("恢复逻辑库 {lib_up} 失败: {}", err.trim()));
    }
    Ok(format!("已恢复逻辑库 {lib_up} 为原始路径"))
}

fn sasfile_pin(w: &mut Workspace, lib: &str, name: &str, load: bool) -> Result<String, String> {
    let lib_up = lib.trim().to_ascii_uppercase();
    let name_up = name.trim().to_ascii_uppercase();
    if !valid_sas_name(&lib_up) || !valid_sas_name(&name_up) {
        return Err(format!("无效的数据集名: {lib}.{name}"));
    }
    let action = if load { "load" } else { "close" };
    let code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         sasfile {lib_up}.{name_up} {action};\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    let log = internal_log(&w.language, &code)?;
    if let Some(err) = log
        .lines()
        .find(|l| super::log::classify_line(l) == super::log::LogKind::Error)
    {
        return Err(format!(
            "SASFILE {} {lib_up}.{name_up} 失败: {}",
            action.to_ascii_uppercase(),
            err.trim()
        ));
    }
    if load {
        w.sasfile_pins.insert((lib_up.clone(), name_up.clone()));
        Ok(format!("已将 {lib_up}.{name_up} 常驻服务器内存 (SASFILE LOAD)"))
    } else {
        w.sasfile_pins.remove(&(lib_up.clone(), name_up.clone()));
        Ok(format!("已释放 {lib_up}.{name_up} 服务器内存 (SASFILE CLOSE)"))
    }
}

fn clear_all_fast_cache(w: &mut Workspace) -> Result<String, String> {
    let pins: Vec<(String, String)> = w.sasfile_pins.iter().cloned().collect();
    for (lib, name) in pins {
        let _ = sasfile_pin(w, &lib, &name, false);
    }
    let libs: Vec<String> = w.cached_libs.keys().cloned().collect();
    let count = libs.len();
    for lib in libs {
        restore_library(w, &lib)?;
    }
    Ok(if count > 0 {
        format!("已清除 {count} 个逻辑库的服务器高速缓存并释放内存钉住")
    } else {
        "已释放全部服务器内存钉住".to_string()
    })
}

fn reconnect_workspace_with<W, Close, Create, Query>(
    ws: &mut Option<W>,
    close_old: Close,
    create_new: Create,
    query_libs: Query,
    info: &str,
) -> (Result<Vec<LibraryInfo>, String>, Result<String, String>, bool)
where
    Close: FnOnce(W),
    Create: FnOnce() -> Result<W, String>,
    Query: FnOnce(&W) -> Result<Vec<LibraryInfo>, String>,
{
    // 先销毁旧会话，确保被占用的逻辑库、数据集句柄、WORK 与会话锁在重连前释放。
    if let Some(old) = ws.take() {
        close_old(old);
    }
    match create_new() {
        Ok(created) => {
            let libraries = query_libs(&created);
            *ws = Some(created);
            let notice = match &libraries {
                Ok(_) => Ok(format!("已重连 SAS 服务器并重置逻辑库（{info}）")),
                Err(e) => Err(format!("已重连 SAS 服务器，但查询逻辑库失败：{e}")),
            };
            (libraries, notice, true)
        }
        Err(error) => (
            Err(error.clone()),
            Err(format!("重连 SAS 服务器失败：{error}")),
            false,
        ),
    }
}

fn parse_completion_catalog(log: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut grouped: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for row in metadata_rows(log)? {
        let Some((lib, mem)) = row.strip_prefix("M|").and_then(|r| r.split_once('|')) else {
            continue;
        };
        let lib = lib.trim().to_ascii_uppercase();
        let mem = mem.trim();
        if !valid_sas_name(&lib) || mem.is_empty() {
            continue;
        }
        grouped.entry(lib).or_default().push(mem.to_string());
    }
    let out = grouped
        .into_iter()
        .map(|(lib, mut list)| {
            list.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
            list.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            (lib, list)
        })
        .collect();
    Ok(out)
}

fn query_dataset_columns(
    language: &IDispatch,
    lib: &str,
    name: &str,
) -> Result<Vec<crate::annotations::ColumnMeta>, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名: {lib}.{name}"));
    }
    let lib_up = lib.to_ascii_uppercase();
    let name_up = name.to_ascii_uppercase();
    let body = format!(
        r#"
        set sashelp.vcolumn(obs=max keep=libname memname name type length format);
        where upcase(libname)='{lib_up}' and upcase(memname)='{name_up}';
        putlog '@SI:C|' name '|' type '|' length :best32. '|' format;"#
    );
    parse_dataset_columns(&metadata_log(language, &body)?)
}

fn parse_dataset_columns(log: &str) -> Result<Vec<crate::annotations::ColumnMeta>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for row in metadata_rows(log)? {
        let Some(rest) = row.strip_prefix("C|") else {
            continue;
        };
        let mut fields = rest.splitn(4, '|');
        let name = fields.next().unwrap_or("").trim();
        if name.is_empty() || !seen.insert(name.to_ascii_uppercase()) {
            continue;
        }
        let col_type = fields.next().unwrap_or("").trim();
        let is_char = col_type.eq_ignore_ascii_case("char");
        let length = fields
            .next()
            .and_then(|s| parse_uint(s.trim()).ok())
            .unwrap_or(0) as usize;
        let format = fields.next().unwrap_or("").trim().to_string();
        out.push(crate::annotations::ColumnMeta {
            name: name.to_string(),
            is_char,
            length,
            format,
        });
    }
    Ok(out)
}

/// 仅查询本次运行实际输出/更新的目标数据集元数据；若无输出数据集则跳过 SAS 查询。
fn query_specific_datasets(
    language: &IDispatch,
    targets: &[(String, String)],
) -> Result<Vec<DatasetInfo>, String> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let mut fetched: Vec<DatasetMeta> = Vec::new();
    for chunk in targets.chunks(25) {
        let clauses: Vec<String> = chunk
            .iter()
            .map(|(lib, name)| {
                let lib_esc = lib.replace('\'', "''");
                let name_esc = name.replace('\'', "''");
                format!("(upcase(libname)='{lib_esc}' and upcase(memname)='{name_esc}')")
            })
            .collect();
        let filter = clauses.join(" or ");
        fetched.extend(query_datasets_where(language, &filter)?);
    }

    let mut out = Vec::with_capacity(targets.len());
    for (lib, name) in targets {
        if let Some(m) = fetched.iter().find(|m| {
            m.lib.eq_ignore_ascii_case(lib) && m.name.eq_ignore_ascii_case(name)
        }) {
            out.push(DatasetInfo {
                lib: m.lib.clone(),
                name: m.name.clone(),
                label: m.label.clone(),
                nobs: m.nobs,
                nvar: m.nvar,
                updated: true,
            });
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DatasetFilterMode {
    Auto,
    Where,
    If,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedDatasetFilter {
    mode: DatasetFilterMode,
    expr: String,
}

fn has_unquoted_semicolon(expr: &str) -> bool {
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                if i + 1 < bytes.len() && bytes[i + 1] == q {
                    i += 2;
                    continue;
                }
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b';' {
            return true;
        }
        i += 1;
    }
    false
}

fn strip_trailing_semicolons(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        if let Some(rest) = trimmed.strip_suffix(';') {
            s = rest;
        } else {
            return trimmed;
        }
    }
}

fn parse_dataset_filter(raw: &str) -> Result<Option<ParsedDatasetFilter>, String> {
    let trimmed = strip_trailing_semicolons(raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    let bytes = trimmed.as_bytes();
    let (mode, body) = if bytes.len() >= 5 && trimmed[..5].eq_ignore_ascii_case("where") {
        let rest = &trimmed[5..];
        let rest_trim = rest.trim_start();
        if rest_trim.starts_with('=') {
            (DatasetFilterMode::Where, rest_trim[1..].trim())
        } else if rest.is_empty()
            || rest.starts_with(|c: char| c.is_whitespace() || c == '(')
        {
            (DatasetFilterMode::Where, rest_trim)
        } else {
            (DatasetFilterMode::Auto, trimmed)
        }
    } else if bytes.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("if") {
        let rest = &trimmed[2..];
        if rest.is_empty()
            || rest.starts_with(|c: char| c.is_whitespace() || c == '(')
        {
            (DatasetFilterMode::If, rest.trim_start())
        } else {
            (DatasetFilterMode::Auto, trimmed)
        }
    } else {
        (DatasetFilterMode::Auto, trimmed)
    };
    let expr = strip_trailing_semicolons(body);
    if expr.is_empty() {
        return Err("请输入有效的 SAS 筛选条件".into());
    }
    if has_unquoted_semicolon(expr) {
        return Err("筛选条件只能包含一条 SAS 表达式（请移除多余的分号 ';'）".into());
    }
    Ok(Some(ParsedDatasetFilter {
        mode,
        expr: expr.to_string(),
    }))
}

fn build_filtered_dataset_code(
    lib: &str,
    name: &str,
    use_if: bool,
    expr: &str,
    max_rows: u64,
) -> String {
    let clause = if use_if { "if" } else { "where" };
    let cap = max_rows.saturating_add(1);
    format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         data work._si_flt_tmp(drop=__saside_filter_n__);\n\
             set {lib}.{name}(obs=max);\n\
             {clause} ({expr});\n\
             __saside_filter_n__ + 1;\n\
             if __saside_filter_n__ > {cap} then stop;\n\
         run;\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    )
}

fn build_cleanup_filtered_dataset_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes;\n",
        "proc datasets lib=work nolist;\n",
        "    delete _si_flt_tmp (memtype=data);\n",
        "quit;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

fn build_dataset_page_code(
    lib: &str,
    name: &str,
    filter: Option<(bool, &str)>,
    offset: u64,
    limit: u64,
) -> String {
    match filter {
        None => {
            let firstobs = offset.saturating_add(1);
            let obs = offset.saturating_add(limit).saturating_add(1);
            format!(
                "%let _si_n=%sysfunc(getoption(notes));\n\
                 options nonotes;\n\
                 data work._si_pg_tmp;\n\
                     set {lib}.{name}(firstobs={firstobs} obs={obs});\n\
                 run;\n\
                 options &_si_n;\n\
                 %symdel _si_n / nowarn;"
            )
        }
        Some((use_if, expr)) => {
            let clause = if use_if { "if" } else { "where" };
            let cap = offset.saturating_add(limit).saturating_add(1);
            format!(
                "%let _si_n=%sysfunc(getoption(notes));\n\
                 options nonotes;\n\
                 data work._si_pg_tmp(drop=__saside_pg_n__);\n\
                     set {lib}.{name}(obs=max);\n\
                     {clause} ({expr});\n\
                     __saside_pg_n__ + 1;\n\
                     if __saside_pg_n__ > {offset} then output;\n\
                     if __saside_pg_n__ > {cap} then stop;\n\
                 run;\n\
                 options &_si_n;\n\
                 %symdel _si_n / nowarn;"
            )
        }
    }
}

fn build_cleanup_page_dataset_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes;\n",
        "proc datasets lib=work nolist;\n",
        "    delete _si_pg_tmp (memtype=data);\n",
        "quit;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

fn extract_sas_error_message(log: &str) -> Option<String> {
    let errors: Vec<&str> = log
        .lines()
        .filter(|l| super::log::classify_line(l) == super::log::LogKind::Error)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(3)
        .collect();
    (!errors.is_empty()).then(|| errors.join("\n"))
}

fn is_where_unsupported_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("not supported in where")
        || (lower.contains("where clause")
            && (lower.contains("not supported") || lower.contains("not valid")))
        || (err.contains("WHERE 子句")
            && (err.contains("不支持") || err.contains("不受支持")))
        || (lower.contains("where 子句")
            && (err.contains("不支持") || err.contains("不受支持")))
}

/// 绑定现有 IOM 工作区，复用用户的库分配、WORK 和格式目录，不要求共享文件系统。
fn read_dataset(
    workspace: &IDispatch,
    language: &IDispatch,
    lib: &str,
    name: &str,
    max_rows: u64,
    filter: Option<&str>,
) -> Result<DatasetPayload, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    let parsed_filter = parse_dataset_filter(filter.unwrap_or(""))?;
    let id = com::get_property(workspace, "UniqueIdentifier")?.as_bstr()
        .filter(|s| !s.is_empty()).ok_or("无法获取 SAS 工作区标识")?;
    let keeper = com::create_dispatch("SASObjectManager.ObjectKeeper")?;
    com::call_method(&keeper, "AddObject", &[Var::i4(1), Var::bstr(&id), Var::dispatch(workspace)])?;
    let table = format!("{lib}.{name}");
    let result = match parsed_filter {
        None => read_iom_table(&id, &table, max_rows)
            .map_err(|e| format!("读取数据集 {table} 失败: {e}")),
        Some(parsed) => {
            let before = SessionState::prepare_before_run(language);
            let run_step = |use_if: bool| -> Result<(), String> {
                let code = build_filtered_dataset_code(lib, name, use_if, &parsed.expr, max_rows);
                let log = internal_log(language, &code)?;
                if let Some(err) = extract_sas_error_message(&log) {
                    return Err(err);
                }
                Ok(())
            };
            let restore = |before: &Result<SessionState, String>, err_log: &str| {
                if let Ok(state) = before {
                    let _ = state.restore_after_run(language, err_log, true, false);
                } else if let Ok(st) = SessionState::read(language, "")
                    && st.is_poisoned()
                {
                    let _ = SessionState::recover_to_default(language);
                }
            };
            let mut step_res = match parsed.mode {
                DatasetFilterMode::Auto | DatasetFilterMode::Where => run_step(false),
                DatasetFilterMode::If => run_step(true),
            };
            if parsed.mode == DatasetFilterMode::Auto
                && let Err(ref err) = step_res
                && is_where_unsupported_error(err)
            {
                restore(&before, err);
                step_res = run_step(true);
            }
            let err_log = step_res.as_ref().err().map_or("", String::as_str);
            restore(&before, err_log);
            match step_res {
                Err(err) => {
                    let _ = internal_log(language, build_cleanup_filtered_dataset_code());
                    Err(format!("筛选条件执行失败：{err}"))
                }
                Ok(()) => {
                    let read_res = read_iom_table(&id, "WORK._SI_FLT_TMP", max_rows)
                        .map_err(|e| format!("读取筛选结果 {table} 失败: {e}"));
                    let _ = internal_log(language, build_cleanup_filtered_dataset_code());
                    read_res
                }
            }
        }
    };
    let _ = com::call_method(&keeper, "RemoveObject", &[Var::dispatch(workspace)]);
    result
}

fn read_dataset_page(
    workspace: &IDispatch,
    language: &IDispatch,
    lib: &str,
    name: &str,
    filter: Option<&str>,
    offset: u64,
    limit: u64,
) -> Result<DatasetPagePayload, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    if limit == 0 {
        return Ok(DatasetPagePayload::default());
    }
    let parsed_filter = parse_dataset_filter(filter.unwrap_or(""))?;
    let id = com::get_property(workspace, "UniqueIdentifier")?
        .as_bstr()
        .filter(|s| !s.is_empty())
        .ok_or("无法获取 SAS 工作区标识")?;
    let keeper = com::create_dispatch("SASObjectManager.ObjectKeeper")?;
    com::call_method(
        &keeper,
        "AddObject",
        &[Var::i4(1), Var::bstr(&id), Var::dispatch(workspace)],
    )?;

    let before = SessionState::prepare_before_run(language);
    let run_step = |filt: Option<(bool, &str)>| -> Result<(), String> {
        let code = build_dataset_page_code(lib, name, filt, offset, limit);
        let log = internal_log(language, &code)?;
        if let Some(err) = extract_sas_error_message(&log) {
            return Err(err);
        }
        Ok(())
    };
    let restore = |before: &Result<SessionState, String>, err_log: &str| {
        if let Ok(state) = before {
            let _ = state.restore_after_run(language, err_log, true, false);
        } else if let Ok(st) = SessionState::read(language, "")
            && st.is_poisoned()
        {
            let _ = SessionState::recover_to_default(language);
        }
    };

    let mut step_res = match &parsed_filter {
        None => run_step(None),
        Some(parsed) => match parsed.mode {
            DatasetFilterMode::Auto | DatasetFilterMode::Where => {
                run_step(Some((false, &parsed.expr)))
            }
            DatasetFilterMode::If => run_step(Some((true, &parsed.expr))),
        },
    };
    if let Some(ref parsed) = parsed_filter
        && parsed.mode == DatasetFilterMode::Auto
        && let Err(ref err) = step_res
        && is_where_unsupported_error(err)
    {
        restore(&before, err);
        step_res = run_step(Some((true, &parsed.expr)));
    }
    let err_log = step_res.as_ref().err().map_or("", String::as_str);
    restore(&before, err_log);

    let result = match step_res {
        Err(err) => {
            let _ = internal_log(language, build_cleanup_page_dataset_code());
            Err(format!("读取分页 {lib}.{name} (offset={offset}) 失败: {err}"))
        }
        Ok(()) => {
            let read_res = read_iom_table(&id, "WORK._SI_PG_TMP", limit)
                .map(|payload| DatasetPagePayload {
                    rows: payload.rows,
                    has_more: payload.truncated,
                    total_rows: None,
                })
                .map_err(|e| format!("读取分页 {lib}.{name} (offset={offset}) 失败: {e}"));
            let _ = internal_log(language, build_cleanup_page_dataset_code());
            read_res
        }
    };
    let _ = com::call_method(&keeper, "RemoveObject", &[Var::dispatch(workspace)]);
    result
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
    let truncated = rows.len() >= limit && !com::get_property(rs, "EOF")?.as_bool().unwrap_or(true);
    Ok(DatasetPayload { columns, rows, truncated })
}

fn read_diff_metadata(
    language: &IDispatch,
    lib: &str,
    name: &str,
) -> Result<(crate::diff::DatasetMetadata, Vec<crate::diff::ColumnMeta>), String> {
    let lib_u = lib.to_ascii_uppercase();
    let name_u = name.to_ascii_uppercase();
    let tbl_body = format!(
        r#"
        set sashelp.vtable(obs=max keep=libname memname memtype memlabel nobs nvar obslen compress crdate modate);
        where memtype='DATA' and upcase(libname)='{lib_u}' and upcase(memname)='{name_u}';
        putlog '@SI:M|' nobs :best32. '|' nvar :best32. '|' obslen :best32. '|' compress;
        putlog '@SI:T|' crdate datetime20. '|' modate datetime20.;
        if not missing(memlabel) then putlog '@SI:L|' memlabel;"#
    );
    let mut meta = crate::diff::DatasetMetadata {
        name: format!("{lib_u}.{name_u}"),
        ..crate::diff::DatasetMetadata::default()
    };
    if let Ok(log) = metadata_log(language, &tbl_body) {
        if let Ok(rows) = metadata_rows(&log) {
            for row in rows {
                if let Some(rest) = row.strip_prefix("M|") {
                    let mut it = rest.split('|');
                    meta.row_count = it.next().and_then(|s| parse_uint(s).ok()).unwrap_or(0);
                    meta.column_count = it.next().and_then(|s| parse_uint(s).ok()).unwrap_or(0) as usize;
                    meta.row_length = it.next().and_then(|s| parse_uint(s).ok()).unwrap_or(0);
                    meta.compression = it.next().unwrap_or("").trim().to_string();
                } else if let Some(rest) = row.strip_prefix("T|") {
                    let mut it = rest.split('|');
                    meta.created = it.next().unwrap_or("").trim().to_string();
                    meta.modified = it.next().unwrap_or("").trim().to_string();
                } else if let Some(rest) = row.strip_prefix("L|") {
                    meta.label = rest.trim().to_string();
                }
            }
        }
    }

    let col_body = format!(
        r#"
        set sashelp.vcolumn(obs=max keep=libname memname memtype varnum name type length format label);
        where memtype='DATA' and upcase(libname)='{lib_u}' and upcase(memname)='{name_u}';
        putlog '@SI:C|' varnum :best32. '|' name '|' type '|' length :best32. '|' format '|' label;"#
    );
    let mut cols = Vec::new();
    let log = metadata_log(language, &col_body)?;
    for row in metadata_rows(&log)? {
        if let Some(rest) = row.strip_prefix("C|") {
            let parts: Vec<&str> = rest.splitn(6, '|').collect();
            if parts.len() < 5 {
                continue;
            }
            let varnum = parse_uint(parts[0]).unwrap_or(0) as usize;
            let col_name = parts[1].trim().to_string();
            let is_numeric = parts[2].trim().eq_ignore_ascii_case("num");
            let length = parse_uint(parts[3]).unwrap_or(0) as u32;
            let format = parts[4].trim().to_string();
            let label = parts.get(5).copied().unwrap_or("").trim().to_string();
            cols.push(crate::diff::ColumnMeta {
                name: col_name,
                is_numeric,
                length,
                label,
                format,
                varnum,
            });
        }
    }
    cols.sort_by_key(|c| c.varnum);
    if meta.column_count == 0 {
        meta.column_count = cols.len();
    }
    Ok((meta, cols))
}

fn column_needs_sas_format(meta: &crate::diff::ColumnMeta) -> bool {
    !crate::diff::SasFormat::is_handled_builtin(meta.is_numeric, &meta.format)
}

fn extract_formatted_diff_columns(
    variables: &[crate::diff::ColumnMeta],
    raw_row_count: usize,
    payload: Option<&DatasetPayload>,
) -> Vec<Option<Vec<Box<str>>>> {
    let mut out = vec![None; variables.len()];
    let Some(payload) = payload else {
        return out;
    };
    if payload.rows.len() != raw_row_count {
        return out;
    }
    for (c, meta) in variables.iter().enumerate() {
        if !column_needs_sas_format(meta) {
            continue;
        }
        let fc = if payload
            .columns
            .get(c)
            .is_some_and(|name| name.eq_ignore_ascii_case(&meta.name))
        {
            Some(c)
        } else {
            payload
                .columns
                .iter()
                .position(|name| name.eq_ignore_ascii_case(&meta.name))
        };
        let Some(fc) = fc else {
            continue;
        };
        let vals: Vec<Box<str>> = payload
            .rows
            .iter()
            .map(|row| row.get(fc).map(String::as_str).unwrap_or("").into())
            .collect();
        out[c] = Some(vals);
    }
    out
}

// 两种 QC 读取共用工作区注册和只读 ADO 游标。所有对象只在引擎 STA 线程上使用。
fn with_diff_source<T>(workspace: &IDispatch, read: impl FnOnce(&str) -> Result<T, String>) -> Result<T, String> {
    let id = com::get_property(workspace, "UniqueIdentifier")?
        .as_bstr()
        .filter(|s| !s.is_empty())
        .ok_or("无法获取 SAS 工作区标识")?;
    let keeper = com::create_dispatch("SASObjectManager.ObjectKeeper")?;
    com::call_method(&keeper, "AddObject", &[Var::i4(1), Var::bstr(&id), Var::dispatch(workspace)])?;
    let result = read(&format!("Provider=SAS.IOMProvider.1;SAS Workspace ID={id}"));
    let _ = com::call_method(&keeper, "RemoveObject", &[Var::dispatch(workspace)]);
    result
}

struct DiffAdo(IDispatch);

impl Drop for DiffAdo {
    fn drop(&mut self) {
        let _ = com::call_method(&self.0, "Close", &[]);
    }
}

fn diff_connection(source: &str) -> Result<DiffAdo, String> {
    let connection = com::create_dispatch("ADODB.Connection")?;
    com::call_method(&connection, "Open", &[Var::bstr(source)])
        .map_err(|e| format!("无法连接当前工作区，请检查 64 位 SAS IOM OLE DB 提供程序: {e}"))?;
    Ok(DiffAdo(connection))
}

fn diff_cell(cell: com::RawCell, is_numeric: bool) -> crate::diff::Cell {
    use crate::diff::Cell;
    match cell {
        com::RawCell::Number(v) => Cell::number(v),
        com::RawCell::Text(s) => Cell::Text(s.into_boxed_str()),
        com::RawCell::Missing if is_numeric => Cell::Missing(None),
        com::RawCell::Missing => Cell::Text("".into()),
    }
}

fn read_diff_dataset(
    workspace: &IDispatch,
    language: &IDispatch,
    lib: &str,
    name: &str,
    max_rows: u64,
) -> Result<crate::diff::Dataset, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    let lib_u = lib.to_ascii_uppercase();
    let name_u = name.to_ascii_uppercase();
    let (metadata, var_meta) = read_diff_metadata(language, &lib_u, &name_u)?;
    let wants_sas_format = var_meta.iter().any(column_needs_sas_format);

    let table = format!("{lib_u}.{name_u}");
    let read_res = with_diff_source(workspace, |source| {
        let connection = diff_connection(source)?;
        let (col_names, rows, truncated) = read_raw_table(&connection.0, &table, max_rows)?;
        let formatted = if wants_sas_format && !rows.is_empty() {
            read_formatted_table(&connection.0, &table, max_rows).ok()
        } else {
            None
        };
        Ok((col_names, rows, truncated, formatted))
    });
    let (col_names, rows, truncated, formatted_payload) =
        read_res.map_err(|e| format!("读取数据集 {table} 失败: {e}"))?;

    let mut variables = Vec::with_capacity(col_names.len());
    let mut formats = Vec::with_capacity(col_names.len());
    for (idx, col_name) in col_names.iter().enumerate() {
        let meta = var_meta
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(col_name))
            .cloned()
            .unwrap_or_else(|| crate::diff::ColumnMeta {
                name: col_name.clone(),
                is_numeric: false,
                length: 0,
                label: String::new(),
                format: String::new(),
                varnum: idx + 1,
            });
        let fmt = if meta.is_numeric {
            crate::diff::SasFormat::parse_spec(&meta.format)
        } else {
            None
        };
        variables.push(meta);
        formats.push(fmt);
    }

    let mut columns: Vec<Vec<crate::diff::Cell>> = (0..col_names.len())
        .map(|_| Vec::with_capacity(rows.len()))
        .collect();
    let row_count = rows.len();
    for row in rows {
        for (c, cell) in row.into_iter().enumerate() {
            columns[c].push(diff_cell(cell, variables[c].is_numeric));
        }
    }

    let formatted_columns =
        extract_formatted_diff_columns(&variables, row_count, formatted_payload.as_ref());

    Ok(crate::diff::Dataset {
        lib: lib_u,
        name: name_u,
        metadata: Some(metadata),
        variables,
        names: col_names,
        formats,
        formatted_columns,
        columns,
        rows: row_count,
        truncated: truncated || formatted_payload.is_some_and(|p| p.truncated),
    })
}

// 达到上限后仍检查 EOF；恰好读完与还有下一行是不同的 QC 结论。
fn read_diff_pages<T>(
    limit: usize,
    batch: usize,
    mut eof: impl FnMut() -> Result<bool, String>,
    mut read: impl FnMut(usize) -> Result<Vec<T>, String>,
) -> Result<(Vec<T>, bool), String> {
    let mut rows = Vec::new();
    while !eof()? {
        if rows.len() == limit {
            return Ok((rows, true));
        }
        let n = batch.min(limit - rows.len());
        let page = read(n)?;
        if page.is_empty() || page.len() > n {
            return Err("QC 读取返回了异常的行数".into());
        }
        rows.extend(page);
    }
    Ok((rows, false))
}

#[test]
fn diff_read_limit_requires_an_actual_extra_row() {
    for total in [0, 49_999, 50_000, 50_001] {
        let pos = std::cell::Cell::new(0usize);
        let (rows, truncated) = read_diff_pages(50_000, 512, || Ok(pos.get() == total), |n| {
            let start = pos.get();
            pos.set((start + n).min(total));
            Ok((start..pos.get()).collect())
        }).unwrap();
        assert_eq!(rows.len(), total.min(50_000));
        assert_eq!(truncated, total > 50_000);
    }
    assert!(read_diff_pages::<usize>(1, 1, || Ok(false), |_| Ok(vec![])).is_err());
}

fn open_raw_recordset(
    connection: &IDispatch,
    table: &str,
    mut inspect: impl FnMut(&IDispatch) -> Result<(), String>,
) -> Result<(DiffAdo, Vec<String>), String> {
    const AD_OPEN_FORWARD_ONLY: i32 = 0;
    const AD_LOCK_READ_ONLY: i32 = 1;
    const AD_CMD_TABLE_DIRECT: i32 = 512;
    let rs = com::create_dispatch("ADODB.Recordset")?;
    com::put_property(&rs, "ActiveConnection", Var::dispatch(connection))?;
    // 不设置 SAS Formats="_ALL_"，以获取数值列的精确 f64 原始值。
    com::call_method(
        &rs,
        "Open",
        &[
            Var::bstr(table),
            Var::missing(),
            Var::i4(AD_OPEN_FORWARD_ONLY),
            Var::i4(AD_LOCK_READ_ONLY),
            Var::i4(AD_CMD_TABLE_DIRECT),
        ],
    )?;
    let rs = DiffAdo(rs);
    let fields = com::get_property(&rs.0, "Fields")?.as_dispatch()?;
    let count = com::get_property(&fields, "Count")?.as_i32()?;
    if count <= 0 {
        return Err("数据集没有可读取的变量".into());
    }
    let mut columns = Vec::with_capacity(count as usize);
    for i in 0..count {
        let field = com::call_method(&fields, "Item", &[Var::i4(i)])?.as_dispatch()?;
        columns.push(com::get_property(&field, "Name")?.as_bstr().ok_or("无法读取变量名")?);
        inspect(&field)?;
    }
    Ok((rs, columns))
}

fn raw_page(rs: &IDispatch, columns: usize, n: usize) -> Result<Vec<Vec<com::RawCell>>, String> {
    com::call_method(rs, "GetRows", &[Var::i4(n as i32)])?.raw_rows(columns, n)
}

fn read_raw_table(
    connection: &IDispatch,
    table: &str,
    max_rows: u64,
) -> Result<(Vec<String>, Vec<Vec<com::RawCell>>, bool), String> {
    let (rs, columns) = open_raw_recordset(connection, table, |_| Ok(()))?;
    let batch = (32_768 / columns.len()).clamp(1, 512);
    let limit = usize::try_from(max_rows).unwrap_or(usize::MAX);
    let (rows, truncated) = read_diff_pages(
        limit, batch,
        || com::get_property(&rs.0, "EOF")?.as_bool(),
        |n| raw_page(&rs.0, columns.len(), n),
    )?;
    Ok((columns, rows, truncated))
}

// 每侧只保留当前页。只有明确的 EOF 才能结束，异常的空页不能当成读完。
fn stream_diff_rows<'a>(
    numeric: &'a [bool],
    batch: usize,
    active: &'a std::sync::Weak<()>,
    mut eof: impl FnMut() -> Result<bool, String> + 'a,
    mut read: impl FnMut(usize) -> Result<Vec<Vec<com::RawCell>>, String> + 'a,
) -> impl Iterator<Item = Result<Vec<crate::diff::Cell>, String>> + 'a {
    let mut page = Vec::<Vec<com::RawCell>>::new().into_iter();
    let mut done = false;
    std::iter::from_fn(move || {
        if done { return None; }
        done = true;
        if active.strong_count() == 0 { return Some(Err("比较已取消".into())); }
        if page.len() == 0 {
            match eof() {
                Ok(true) => return None,
                Err(e) => return Some(Err(e)),
                Ok(false) => {}
            }
            if active.strong_count() == 0 { return Some(Err("比较已取消".into())); }
            page = match read(batch) {
                Ok(rows) if !rows.is_empty() && rows.len() <= batch => rows.into_iter(),
                Ok(_) => return Some(Err("QC 读取返回了异常的行数".into())),
                Err(e) => return Some(Err(e)),
            };
        }
        let row = page.next()?;
        if row.len() != numeric.len() { return Some(Err("QC 读取返回了异常的列数".into())); }
        done = false;
        Some(Ok(row.into_iter().zip(numeric).map(|(cell, &num)| diff_cell(cell, num)).collect()))
    })
}

struct FullCursor {
    // 字段按声明顺序释放，先关游标，再关它自己的连接。
    rs: DiffAdo,
    _connection: DiffAdo,
    names: Vec<String>,
    numeric: Vec<bool>,
    batch: usize,
}

impl FullCursor {
    fn open(source: &str, table: &str, active: &std::sync::Weak<()>) -> Result<Self, String> {
        if active.strong_count() == 0 { return Err("比较已取消".into()); }
        let connection = diff_connection(source)?;
        let mut numeric = Vec::new();
        let mut width = 0usize;
        let (rs, names) = open_raw_recordset(&connection.0, table, |field| {
            if active.strong_count() == 0 { return Err("比较已取消".into()); }
            // 用实际游标的 ADO DataTypeEnum 区分字符空值与数值缺失，不另跑 SAS 元数据程序。
            let is_num = match com::get_property(field, "Type")?.as_i32()? {
                8 | 129 | 130 | 200..=203 => false, // BSTR、Char、WChar 及长/变长文本
                2..=7 | 14 | 16..=21 | 131 | 133..=135 | 139 => true,
                t => return Err(format!("全量 QC 不支持该 ADO 列类型: {t}")),
            };
            numeric.push(is_num);
            width += if is_num { 8 } else {
                com::get_property(field, "DefinedSize")?.as_i32()?.max(1) as usize
            };
            Ok(())
        })?;
        let batch = (32_768 / names.len()).min(4 * 1024 * 1024 / width).clamp(1, 512);
        Ok(Self { rs, _connection: connection, names, numeric, batch })
    }

    fn rows<'a>(&'a self, active: &'a std::sync::Weak<()>) -> impl Iterator<Item = Result<Vec<crate::diff::Cell>, String>> + 'a {
        stream_diff_rows(&self.numeric, self.batch, active,
            || {
                com::pump_messages();
                com::get_property(&self.rs.0, "EOF")?.as_bool()
            },
            |n| raw_page(&self.rs.0, self.names.len(), n),
        )
    }
}

fn read_full_diff(
    workspace: &IDispatch,
    req: &crate::diff::CompareRequest,
    options: &FullOptions,
    seq: u64,
    events: &AsyncSender<EngineEvent>,
) -> Result<FullReport, String> {
    let active = &options.active;
    if active.strong_count() == 0 { return Err("比较已取消".into()); }
    for (lib, name) in [(&req.base_lib, &req.base_name), (&req.comp_lib, &req.comp_name)] {
        if !valid_sas_name(lib) || !valid_sas_name(name) {
            return Err(format!("无效的数据集名称: {lib}.{name}"));
        }
    }
    with_diff_source(workspace, |source| {
        let open = |table: String| FullCursor::open(source, &table.to_ascii_uppercase(), active)
            .map_err(|e| format!("读取数据集 {table} 失败: {e}"));
        let left = open(req.base_label())?;
        let right = open(req.comp_label())?;
        let mut last = Instant::now();
        compare_full(
            &left.names, &right.names, left.rows(active), right.rows(active),
            &req.keys, &options.hidden, req.tolerance,
            |left, right| {
                if active.strong_count() == 0 { return false; }
                if (left == 0 && right == 0) || last.elapsed() >= Duration::from_millis(150) {
                    last = Instant::now();
                    return events.send_blocking(EngineEvent::FullDiffProgress { seq, left, right }).is_ok();
                }
                true
            },
        ).map(|report| report.for_request(req))
    })
}

#[test]
fn full_diff_stream_is_lazy_and_compares_past_quick_limit() {
    use std::cell::Cell;
    let job = Arc::new(());
    let active = Arc::downgrade(&job);
    let position = Cell::new(0usize);
    let total = 50_001;
    let mut rows = stream_diff_rows(&[true, false], 128, &active, || Ok(position.get() == total), |n| {
        let start = position.get();
        position.set((start + n.min(77)).min(total));
        Ok((start..position.get()).map(|i| vec![com::RawCell::Number(i as f64), com::RawCell::Missing]).collect())
    });
    assert_eq!(position.get(), 0);
    let first = rows.next().unwrap().unwrap();
    assert_eq!(position.get(), 77);
    assert_eq!(first[1], crate::diff::Cell::Text("".into()));
    let right = (0..total).map(|i| Ok(vec![
        crate::diff::Cell::number(if i == total - 1 { -1.0 } else { i as f64 }),
        crate::diff::Cell::Text("".into()),
    ]));
    let names = ["X".into(), "Y".into()];
    let report = compare_full(&names, &names, std::iter::once(Ok(first)).chain(rows), right,
        &[], &HashSet::new(), 0., |_, _| true).unwrap();
    assert_eq!(report.page(0).unwrap().len(), 1);
    assert!(report.page(0).unwrap()[0].contains("左行 50001"));
    assert_eq!(position.get(), total);
}

#[test]
fn full_diff_stream_fails_closed_on_bad_pages_and_cancellation() {
    let job = Arc::new(());
    let active = Arc::downgrade(&job);
    for bad in [Ok(vec![]), Ok(vec![vec![], vec![]]), Ok(vec![vec![]]), Err("GetRows".into())] {
        let mut bad = Some(bad);
        let mut rows = stream_diff_rows(&[true], 1, &active, || Ok(false), |_| bad.take().unwrap());
        assert!(rows.next().unwrap().is_err());
        assert!(rows.next().is_none());
    }
    let mut rows = stream_diff_rows(&[true], 1, &active, || Err("EOF".into()), |_| panic!());
    assert_eq!(rows.next().unwrap().unwrap_err(), "EOF");
    let mut rows = stream_diff_rows(&[true], 2, &active, || Ok(false), |_| {
        Ok(vec![vec![com::RawCell::Missing], vec![com::RawCell::Number(5.)]])
    });
    assert_eq!(rows.next().unwrap().unwrap(), vec![crate::diff::Cell::Missing(None)]);
    drop(job);
    assert!(rows.next().unwrap().unwrap_err().contains("取消"));
    assert!(stream_diff_rows(&[true], 1, &active, || panic!(), |_| panic!()).next().unwrap().is_err());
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
            Ok(EngineEvent::AutoConnectingIom { host, port, .. }) => {
                println!("[engine] 本地 SAS 不可用，正在自动连接 IOM {host}:{port}...");
            }
            Ok(EngineEvent::ConnectFailed { error, .. }) => {
                eprintln!("[engine] 连接失败: {error}");
                return 1;
            }
            Ok(EngineEvent::RunStarted { .. }) => {
                printed_log_header = false;
                println!("[engine] 提交 SAS 程序...");
            }
            Ok(EngineEvent::IdeWarning(message)) => eprintln!("{message}"),
            Ok(EngineEvent::LogChunk(chunk)) => {
                if !printed_log_header {
                    println!("===== SAS LOG =====");
                    printed_log_header = true;
                }
                print!("{chunk}");
                let _ = std::io::stdout().flush();
            }
            Ok(EngineEvent::RtfPageChecks(checks)) => {
                for check in checks {
                    match check.result {
                        Ok(c) if c.actual == c.planned => println!(
                            "NOTE: [RTF页码] {} — 真实页码: {}，计划页码: {}（一致）",
                            check.file_name, c.actual, c.planned
                        ),
                        Ok(c) => eprintln!(
                            "ERROR: [RTF页码] {} — 真实页码: {}，计划页码: {}（页码不一致）",
                            check.file_name, c.actual, c.planned
                        ),
                        Err(err) => eprintln!(
                            "WARNING: [RTF页码] {} — 计算失败: {err}",
                            check.file_name
                        ),
                    }
                }
            }
            Ok(EngineEvent::RtfPdfConverted { .. }) => {}
            Ok(EngineEvent::ProcCompareDetected(reqs)) => {
                for r in reqs {
                    println!("[engine] 检测到 PROC COMPARE: {} vs {}", r.base_label(), r.comp_label());
                }
            }
            Ok(EngineEvent::DiffLoaded { .. } | EngineEvent::FullDiffLoaded { .. }
                | EngineEvent::FullDiffProgress { .. } | EngineEvent::RunSkipped) => {}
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
            Ok(EngineEvent::OutputFiles(files)) => {
                if !files.is_empty() {
                    println!("===== OUTPUT FILES =====");
                    for f in &files {
                        println!("[{}] {}", f.kind, f.path);
                    }
                }
            }
            Ok(EngineEvent::OutputFileFetched { .. }) => {}
            Ok(EngineEvent::DatasetLoaded { .. } | EngineEvent::DatasetPageLoaded { .. }) => {}
            Ok(
                EngineEvent::LibrariesRefreshed(_)
                | EngineEvent::LibrariesReset { .. }
                | EngineEvent::LibraryMembers { .. }
                | EngineEvent::CompletionCatalogLoaded(_)
                | EngineEvent::DatasetColumnsLoaded { .. }
                | EngineEvent::SasautosLoaded(_)
                | EngineEvent::RemoteMacroFetched { .. }
                | EngineEvent::IoTuningApplied { .. }
                | EngineEvent::FastCacheStatus { .. }
            ) => {}
            Ok(EngineEvent::RunCancelled { .. }) => return 1,
            Ok(EngineEvent::RunConnectionLost(e) | EngineEvent::RunFailed(e)) => {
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
    use super::{
        parse_completion_catalog, parse_dataset_columns, parse_datasets, parse_libraries,
        query_libraries, read_metadata_log, user_code_arg,
    };

    #[test]
    fn disconnected_barrier_skips_queued_work_and_retires_old_senders() {
        use super::{Command, EngineEvent, EngineHandle, reject_disconnected};
        let (mut engine, commands, events) = EngineHandle::channels();
        let old = engine.command_sender();
        engine.submit("old;".into());
        let deferred = commands.recv().unwrap();
        engine.load_dataset("WORK", "A", 5);
        engine.submit("late;".into());
        engine.pause_session();
        engine.reset_libraries().unwrap();
        assert!(!engine.submit("too early;".into()));
        assert!(reject_disconnected(&deferred, &events));
        assert!(reject_disconnected(&commands.recv().unwrap(), &events));
        assert!(reject_disconnected(&commands.recv().unwrap(), &events));
        assert!(!reject_disconnected(&commands.recv().unwrap(), &events));
        assert!(matches!(engine.events.try_recv(), Ok(EngineEvent::RunSkipped)));
        assert!(matches!(engine.events.try_recv(), Ok(EngineEvent::RunSkipped)));
        assert!(engine.events.try_recv().is_err());
        engine.resume_session(true);
        old.load_library("OLD");
        engine.command_sender().load_library("NEW");
        assert!(matches!(commands.try_recv(), Ok(Command::LoadLibrary { lib }) if lib == "NEW"));
        assert!(commands.try_recv().is_err());
    }

    #[test]
    fn cancel_skips_deferred_and_buffered_runs_but_not_new_submissions() {
        use super::{Command, EngineEvent, EngineHandle, skip_cancelled_submit};
        let (engine, commands, events) = EngineHandle::channels();
        let replies = engine.events();
        assert!(engine.submit("a;".into()));
        let deferred = commands.try_recv().unwrap();
        assert!(engine.submit_debug("b;"));
        engine.cancel();
        assert!(engine.submit("c;".into()));
        for old in [deferred, commands.try_recv().unwrap()] {
            let Command::Submit { epoch, .. } = old else { panic!() };
            assert!(skip_cancelled_submit(epoch, &engine.run_epoch, &events));
            assert!(matches!(replies.try_recv(), Ok(EngineEvent::RunSkipped)));
        }
        assert!(matches!(commands.try_recv(), Ok(Command::Cancel)));
        let Command::Submit { epoch, .. } = commands.try_recv().unwrap() else { panic!() };
        assert!(!skip_cancelled_submit(epoch, &engine.run_epoch, &events));
        assert!(replies.try_recv().is_err());
        drop(commands);
        assert!(!engine.submit("d;".into()));
    }

    #[test]
    fn iom_submit_strips_only_the_leading_bom() {
        let code = "\r\n  data _null_; putlog '中文\u{feff}内容'; run;\r\n";
        let with_bom = format!("\u{feff}{code}");
        assert_eq!(user_code_arg(&with_bom).as_bstr().unwrap(), code);
        assert_eq!(user_code_arg(code).as_bstr().unwrap(), code);
        assert_eq!(user_code_arg("\u{feff}").as_bstr().unwrap(), "");
    }

    #[test]
    fn convert_rtf_to_pdf_writes_local_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let rtf_path = dir.path().join("report.rtf");
        std::fs::write(
            &rtf_path,
            br"{\rtf1\ansi\deff0{\fonttbl{\f0 Times New Roman;}}\pard\fs24 Hello\par}",
        )
        .unwrap();
        let pdf_path = super::convert_rtf_to_pdf(None, rtf_path.to_str().unwrap(), 7).unwrap();
        assert_eq!(pdf_path.file_name().unwrap(), "report.pdf");
        let bytes = std::fs::read(&pdf_path).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.7"));
        let _ = std::fs::remove_dir_all(pdf_path.parent().unwrap());
    }

    #[test]
    fn debug_printto_only_replaces_log_targets() {
        let unchanged = concat!(
            "\u{feff}/* proc printto log=a; */ * don't redirect proc printto log=b;\n",
            "%* proc printto log=c; %put proc printto log=d;\n",
            "data a; x='a'';proc printto log=e;'; y=\"proc printto log=f;\"; run;\n",
            "data raw; input x $; cards4;\nproc printto log=raw;\n;;;;\nrun;\n",
            "proc printto print=lst new;run; proc printto;run;\n",
            "data x; lines=1;run;\n",
        );
        let input = format!("{unchanged}PrOc /*x*/ PrintTo\n print='a;b.lst' LOG = \"&dir.中文 test.log\" new;run;\nproc printto log=ref;run;\n%if &ok %then proc printto log=%sysfunc(pathname(abc)) print=out; run;");
        let expected = input.replace("\"&dir.中文 test.log\"", "log").replace("log=ref", "log=log")
            .replace("%sysfunc(pathname(abc))", "log");
        assert_eq!(super::debug_code(&input), expected);
        assert_eq!(super::debug_code(&expected), expected);
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_debug_printto_keeps_log_in_workspace() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let events = engine.events();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        assert!(matches!(events.recv_blocking().unwrap(), EngineEvent::WorkspaceReady { .. }));
        let code = concat!(
            "filename dbg temp;\nproc printto log=dbg new; run;\n%put SASIDE_DEBUG_MARK;\nproc printto;run;\n",
            "%put NOTE: CHK_SAMPLE division by zero;\n%put NOTE: CHK_SAMPLE no observations;",
        );
        for visible in [false, true] {
            if visible { engine.submit_debug(code); } else { engine.submit(code.to_string()); }
            let mut log = String::new();
            loop {
                match events.recv_blocking().unwrap() {
                    EngineEvent::RunStarted { debug } => assert_eq!(debug, visible),
                    EngineEvent::LogChunk(chunk) => log.push_str(&chunk),
                    EngineEvent::RunFinished { log: tail, .. } => { log.push_str(&tail); break; }
                    event => panic!("{event:?}"),
                }
            }
            assert_eq!(log.lines().any(|l| l.trim() == "SASIDE_DEBUG_MARK"), visible, "{log}");
            let mut parser = crate::sas::log::LogStreamParser::for_run(visible);
            let mut lines = parser.push_chunk(&log);
            lines.extend(parser.finish());
            assert_eq!(parser.summary().errors, 0, "{log}");
            let hits: Vec<_> = lines.iter().filter(|l| l.text.trim_start().starts_with("NOTE: CHK_SAMPLE"))
                .map(|l| l.chklog).collect();
            assert_eq!(hits, [visible, false], "{log}");
        }
        engine.shutdown();
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_debug_printto_then_normal_writes_and_checks_log() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        use crate::sas::log::parse_log;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.log");
        let engine = EngineHandle::spawn();
        let events = engine.events();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        assert!(matches!(events.recv_blocking().unwrap(), EngineEvent::WorkspaceReady { .. }));
        let run = |code: &str, debug: bool| {
            if debug { engine.submit_debug(code); } else { engine.submit(code.to_string()); }
            let mut log = String::new();
            loop {
                match events.recv_blocking().unwrap() {
                    EngineEvent::RunStarted { debug: actual } => assert_eq!(actual, debug),
                    EngineEvent::LogChunk(chunk) => log.push_str(&chunk),
                    EngineEvent::RunFinished { log: tail, .. } => { log.push_str(&tail); break; }
                    event => panic!("{event:?}"),
                }
            }
            assert!(!log.contains("@SI:STATE"), "{log}");
            log
        };
        let setup = run(&format!(r#"
            options obs=120 syntaxcheck;
            %let logpath={};
            %macro m_chklog;
                data work.log;
                    infile "&logpath" truncover;
                    input line $char160.;
                run;
            %mend;
        "#, path.display()), false);
        assert_eq!(parse_log(&setup).1.errors, 0, "{setup}");
        let program = r#"
            proc printto log="&logpath" new; run;
            data _null_; putlog 'RUN_MARK'; run;
            proc printto; run;
            %m_chklog;
        "#;
        let has_line = |log: &str, text: &str| log.lines().any(|line| line.trim() == text);
        for (cc, marker) in [(0, "NORMAL_FIRST"), (4, "NORMAL_SECOND")] {
            let old = std::fs::read(&path).ok();
            let mut debug = program.replace("RUN_MARK", "DEBUG_ONLY");
            if cc == 4 {
                run("%let syscc=4;", false);
                debug.push_str("data _null_; set work.missing_table; run;");
            }
            // 首次检查宏读不到文件；第二次保留旧文件，另造一个真实 DATA 步错误。
            let log = run(&debug, true);
            assert!(has_line(&log, "DEBUG_ONLY") && parse_log(&log).1.errors > 0, "{log}");
            assert_eq!(std::fs::read(&path).ok(), old);
            let normal = format!(r#"
                %put START=&syscc|%sysfunc(getoption(obs))|%sysfunc(getoption(syntaxcheck));
                {}
                data _null_; set work.log; if strip(line)="{marker}" then putlog 'CHECKED={marker}'; run;
            "#, program.replace("RUN_MARK", marker));
            let log = run(&normal, false);
            let summary = parse_log(&log).1;
            assert_eq!((summary.errors, summary.warnings), (0, 0), "{log}");
            assert!(has_line(&log, &format!("START={cc}|120|SYNTAXCHECK")), "{log}");
            assert!(!has_line(&log, marker) && has_line(&log, &format!("CHECKED={marker}")), "{log}");
            let bytes = std::fs::read(&path).unwrap();
            let disk = String::from_utf8_lossy(&bytes);
            assert!(has_line(&disk, marker) && !disk.contains("DEBUG_ONLY"), "{disk}");
            if cc == 4 { assert!(!disk.contains("NORMAL_FIRST"), "{disk}"); }
        }
        // 用户显式设置的 OBS=0 不是 SAS 自动进入的语法检查状态。
        run("options obs=0; %let syscc=7;", true);
        let log = run("%put USER=&syscc|%sysfunc(getoption(obs));", false);
        assert!(has_line(&log, "USER=7|0"), "{log}");
        engine.shutdown();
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
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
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
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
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
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut cancelled = false;
        loop {
            match next() {
                EngineEvent::LogChunk(_) => {
                    if !cancelled {
                        engine.cancel();
                        cancelled = true;
                    }
                }
                EngineEvent::RunCancelled { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        assert!(cancelled);
        assert!(
            cancel_start.elapsed() < std::time::Duration::from_secs(3),
            "取消耗时过长: {:?}",
            cancel_start.elapsed()
        );

        // 连续 10 次复用同一连接点订阅提交（含全局语句、错误步与流式步），不应卡住或丢失完成信号。
        let cases = [
            "%let stress_x = 1;",
            "data _null_; putlog 'STRESS_1'; run;",
            "data bad_ds; set work.no_such_table_xyz; run;",
            "data _null_; do i=1 to 2; putlog 'STRESS_SLEEP ' i; rc=sleep(0.15,1); end; run;",
            "/* comment only */",
            "data _null_; putlog 'STRESS_2'; run;",
            "data bad_syntax; set ;;; run;",
            "%put STRESS_MACRO=&stress_x;",
            "data _null_; putlog 'STRESS_3'; run;",
            "proc means data=sashelp.class n; var age; run;",
        ];
        for (idx, code) in cases.iter().enumerate() {
            engine.submit((*code).to_string());
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }), "case {idx}");
            let mut finished = false;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                match events.recv_blocking() {
                    Ok(EngineEvent::LogChunk(_)) => {}
                    Ok(EngineEvent::RunFinished { .. }) => {
                        finished = true;
                        break;
                    }
                    Ok(event) => panic!("case {idx}: unexpected {event:?}"),
                    Err(e) => panic!("case {idx}: channel error {e}"),
                }
            }
            assert!(finished, "case {idx} ({code}) 未收到 RunFinished");
        }

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn extract_output_files_deduplicates_ods_events_and_parses_log_fallbacks() {
        use super::{com::OdsFileEvent, extract_output_files};

        let ods = vec![
            OdsFileEvent {
                dest: "RTF".into(),
                sub_type: String::new(),
                path: r"C:\Reports\Table1.rtf".into(),
            },
            OdsFileEvent {
                dest: "RTF".into(),
                sub_type: String::new(),
                path: r"c:\reports\table1.rtf".into(),
            },
            OdsFileEvent {
                dest: "PRINTER".into(),
                sub_type: "PDF".into(),
                path: r"C:\Reports\Summary 1.pdf".into(),
            },
        ];
        let log = concat!(
            "NOTE: 正在写入 RTF Body（主体）文件: \r\n",
            "      C:\\Reports\\Table1.rtf\r\n",
            "NOTE: ODS PDF 打印了 1 页，\r\n",
            "      位置: \r\n",
            "      C:\\Reports\\very_long_folder_name_\r\n",
            "      continued\\report.pdf。\r\n",
            "NOTE: \"C:\\Exports\\out.csv\" file was successfully created.\r\n",
            "NOTE: 列出写入 C:\\Plots\\fig1.png 的图像输出。\r\n",
        );
        let files = extract_output_files(&ods, log);
        assert_eq!(files.len(), 5);
        assert_eq!((files[0].kind.as_str(), files[0].file_name()), ("RTF", "Table1.rtf"));
        assert_eq!((files[1].kind.as_str(), files[1].file_name()), ("PDF", "Summary 1.pdf"));
        assert_eq!(
            (files[2].kind.as_str(), files[2].path.as_str()),
            ("PDF", r"C:\Reports\very_long_folder_name_continued\report.pdf")
        );
        assert_eq!((files[3].kind.as_str(), files[3].file_name()), ("CSV", "out.csv"));
        assert_eq!((files[4].kind.as_str(), files[4].file_name()), ("PNG", "fig1.png"));
    }

    #[test]
    fn extract_output_files_stops_at_stmt_lines_and_captures_data_step_rtf_only() {
        use super::{OutputFileInfo, extract_output_files, remap_staged_outputs};

        let log = concat!(
            "NOTE: Writing RTF Body file: C:\\out\\t1.rtf\r\n",
            "   9  proc report data=final;\r\n",
            "  MPRINT(TFL): run;\r\n",
            "NOTE: FILE 'C:\\out\\a.rtf' 是:\r\n",
            "      文件名=C:\\out\\a.rtf,\r\n",
            "      RECFM=V,LRECL=32767\r\n",
            "NOTE: The file RF is:\r\n",
            "      Filename=C:\\out\\b.rtf,\r\n",
            "      RECFM=V\r\n",
            "NOTE: FILE 'C:\\out\\debug.txt' 是:\r\n",
            "      文件名=C:\\out\\debug.txt,\r\n",
            "NOTE: The infile 'C:\\out\\in.rtf' is:\r\n",
            "      Filename=C:\\out\\in.rtf,\r\n",
            "NOTE: Infile 'C:\\out\\in2.rtf' 是:\r\n",
            "      文件名=C:\\out\\in2.rtf,\r\n",
        );
        let files = extract_output_files(&[], log);
        assert_eq!(
            files
                .iter()
                .map(|f| (f.kind.as_str(), f.path.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("RTF", r"C:\out\t1.rtf"),
                ("RTF", r"C:\out\a.rtf"),
                ("RTF", r"C:\out\b.rtf"),
            ]
        );

        let initial = vec![
            OutputFileInfo {
                path: r"C:/work/_saside_out_1.rtf".into(),
                kind: "RTF".into(),
            },
            OutputFileInfo {
                path: r"C:\share\final\t1.rtf".into(),
                kind: "RTF".into(),
            },
        ];
        let mappings = vec![(
            r"C:\work\_saside_out_1.rtf".to_string(),
            r"C:/share/final/t1.rtf".to_string(),
        )];
        let (remapped, fast_map) = remap_staged_outputs(initial, &mappings);
        assert_eq!(remapped.len(), 1, "{remapped:?}");
        assert_eq!(remapped[0].path, r"C:/share/final/t1.rtf");
        assert_eq!(
            fast_map.get(r"c:\share\final\t1.rtf").map(String::as_str),
            Some(r"C:\work\_saside_out_1.rtf")
        );
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_detects_ods_rtf_under_nonotes_printto_and_fileref() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let rtf_nonotes = dir.path().join("nonotes.rtf");
        let rtf_printto = dir.path().join("printto.rtf");
        let log_printto = dir.path().join("printto.log");
        let rtf_fileref = dir.path().join("fileref.rtf");
        let rtf_tagsets = dir.path().join("tagsets.rtf");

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

        let run_case = |code: String| {
            engine.submit(code);
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
            let mut found = Vec::new();
            let mut rtf_checks = Vec::new();
            loop {
                match next() {
                    EngineEvent::LogChunk(_) | EngineEvent::ProcCompareDetected(_) => {}
                    EngineEvent::OutputFiles(files) => found = files,
                    EngineEvent::RtfPageChecks(checks) => rtf_checks = checks,
                    EngineEvent::RunFinished { .. } => break,
                    event => panic!("{event:?}"),
                }
            }
            (found, rtf_checks)
        };

        let (found, checks) = run_case(format!(
            "options nonotes; ods results off; ods rtf file='{}'; \
             proc print data=sashelp.class(obs=2); run; \
             ods rtf close; ods results on; options notes;",
            rtf_nonotes.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("nonotes.rtf")),
            "nonotes: {found:?}"
        );
        assert_eq!(checks.len(), 1, "nonotes checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "nonotes check result: {checks:?}");

        let (found, checks) = run_case(format!(
            "proc printto log='{}' new; run; \
             ods rtf file='{}'; proc print data=sashelp.class(obs=2); run; ods rtf close; \
             proc printto; run;",
            log_printto.display(),
            rtf_printto.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("printto.rtf")),
            "printto: {found:?}"
        );
        assert_eq!(checks.len(), 1, "printto checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "printto check result: {checks:?}");

        let (found, checks) = run_case(format!(
            "filename rf '{}'; ods rtf file=rf; \
             proc print data=sashelp.class(obs=2); run; \
             ods rtf close; filename rf clear;",
            rtf_fileref.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF"
                && f.file_name().eq_ignore_ascii_case("fileref.rtf")
                && !f.path.eq_ignore_ascii_case("RF")),
            "fileref: {found:?}"
        );
        assert_eq!(checks.len(), 1, "fileref checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "fileref check result: {checks:?}");

        let (found, checks) = run_case(format!(
            "ods tagsets.rtf file='{}'; \
             proc print data=sashelp.class(obs=2); run; \
             ods tagsets.rtf close;",
            rtf_tagsets.display()
        ));
        assert!(
            found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("tagsets.rtf")),
            "tagsets: {found:?}"
        );
        assert_eq!(checks.len(), 1, "tagsets checks: {checks:?}");
        assert!(checks[0].result.is_ok(), "tagsets check result: {checks:?}");

        let (found, checks) = run_case("proc print data=sashelp.class(obs=2); run;".to_string());
        assert!(found.is_empty(), "plain proc print should not emit output files: {found:?}");
        assert!(checks.is_empty(), "plain proc print should not emit rtf checks: {checks:?}");

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_detects_ods_rtf_and_pdf_outputs_and_fetches_binary() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let rtf = dir.path().join("t1.rtf");
        let pdf = dir.path().join("r1.pdf");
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

        let code = format!(
            "ods rtf file='{}'; ods pdf file='{}'; \
             proc print data=sashelp.class(obs=2); run; \
             ods _all_ close;",
            rtf.display(),
            pdf.display()
        );
        engine.submit(code);
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut found = Vec::new();
        let mut rtf_checks = Vec::new();
        loop {
            match next() {
                EngineEvent::LogChunk(_) => {}
                EngineEvent::OutputFiles(files) => found = files,
                EngineEvent::RtfPageChecks(checks) => rtf_checks = checks,
                EngineEvent::RunFinished { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        assert!(found.iter().any(|f| f.kind == "RTF" && f.file_name().eq_ignore_ascii_case("t1.rtf")), "{found:?}");
        assert!(found.iter().any(|f| f.kind == "PDF" && f.file_name().eq_ignore_ascii_case("r1.pdf")), "{found:?}");
        assert_eq!(rtf_checks.len(), 1, "{rtf_checks:?}");
        assert_eq!(rtf_checks[0].result, Ok(crate::rtf::RtfPageCount { actual: 1, planned: 1 }));

        // 通过 IFileService 远程读取刚生成的 RTF 文件并校验 RTF 文件头。
        let rtf_path = found.iter().find(|f| f.kind == "RTF").unwrap().path.clone();
        engine.fetch_output_file(&rtf_path).unwrap();
        match next() {
            EngineEvent::OutputFileFetched { path, result } => {
                assert_eq!(path, rtf_path);
                let local = result.unwrap();
                let bytes = std::fs::read(&local).unwrap();
                assert!(bytes.starts_with(br"{\rtf"), "unexpected header: {:?}", &bytes[..bytes.len().min(16)]);
                let _ = std::fs::remove_dir_all(local.parent().unwrap());
            }
            event => panic!("{event:?}"),
        }

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn extract_output_dataset_targets_handles_mem_events_and_log_notes() {
        use super::{
            com::{DataMemberEvent, DataMemberEventKind},
            extract_output_dataset_targets,
        };

        let ev = |kind, lib: &str, member: &str| DataMemberEvent {
            kind,
            lib: lib.to_string(),
            member: member.to_string(),
        };

        // Create / Replace / Delete / re-Create / Rename + 忽略非 DATA 成员 + 去重保序
        let events = vec![
            ev(DataMemberEventKind::Create, "WORK    ", "out1.DATA    "),
            ev(DataMemberEventKind::Create, "WORK", "formats.CATALOG"),
            ev(DataMemberEventKind::Create, "WORK", "v1.VIEW"),
            ev(DataMemberEventKind::Create, "WORK", "s1.ITEMSTOR"),
            ev(DataMemberEventKind::Create, "WORK", "temp_del.DATA"),
            ev(DataMemberEventKind::Replace, "work", "OUT1.data"),
            ev(DataMemberEventKind::Create, "MYOUT", "out2.DATA"),
            ev(DataMemberEventKind::Delete, "WORK", "temp_del.DATA"),
            ev(DataMemberEventKind::Create, "WORK", "reborn.DATA"),
            ev(DataMemberEventKind::Delete, "WORK", "reborn.DATA"),
            ev(DataMemberEventKind::Create, "WORK", "reborn.DATA"),
            ev(DataMemberEventKind::Rename, "MYOUT", "renamed_ds.DATA"),
        ];
        // has_mem_sub = true 时：只补充原位修改/追加/重命名，不从创建 NOTE 误加或加回被删除表。
        let log = concat!(
            "NOTE: There were 19 observations read from the data set SASHELP.CLASS.\r\n",
            "注意: 已从数据集 MYOUT.EXISTING 读取了 5 个观测。\r\n",
            "NOTE: The data set WORK.ONLY_FROM_NOTE has 3 observations and 2 variables.\r\n",
            "NOTE: 2 rows were inserted into MYOUT.APPENDED.\r\n",
            "NOTE: 1 行已插入至 WORK.TEMP_DEL 中。\r\n",
            "NOTE: 正在向 MYOUT.ZH_APP 追加 WORK.OUT1。\r\n",
            "NOTE: Appending WORK.OUT1 to MYOUT.EN_APP.\r\n",
        );
        let targets = extract_output_dataset_targets(&events, true, log);
        assert_eq!(
            targets,
            vec![
                ("WORK".into(), "OUT1".into()),
                ("MYOUT".into(), "OUT2".into()),
                ("WORK".into(), "REBORN".into()),
                ("MYOUT".into(), "RENAMED_DS".into()),
                ("MYOUT".into(), "APPENDED".into()),
                ("MYOUT".into(), "ZH_APP".into()),
                ("MYOUT".into(), "EN_APP".into()),
            ]
        );

        // has_mem_sub = false 时：使用中英文 NOTE 兜底，且绝不匹配只读 NOTE。
        let fallback_log = concat!(
            "NOTE: There were 19 observations read from the data set SASHELP.CLASS.\r\n",
            "注意：已从数据集 RAW.DM 读取了 10 个观测。\r\n",
            "NOTE: The data set WORK.EN_DS has\r\n",
            "      19 observations and 5 variables.\r\n",
            "NOTE: Table MYLIB.EN_SQL created, with 4 rows and 2 columns.\r\n",
            "注意: 数据集 WORK.ZH_DS 有 12 个观测和 3 个变量。\r\n",
            "注意：表 MYLIB.ZH_SQL 创建完成，包含 8 行，4 列。\r\n",
            "NOTE: Changing the name WORK.OLD_EN to WORK.NEW_EN.\r\n",
            "注意：已将 WORK.OLD_ZH 的名称更改为 WORK.NEW_ZH。\r\n",
        );
        let fallback = extract_output_dataset_targets(&[], false, fallback_log);
        assert_eq!(
            fallback,
            vec![
                ("WORK".into(), "EN_DS".into()),
                ("MYLIB".into(), "EN_SQL".into()),
                ("WORK".into(), "ZH_DS".into()),
                ("MYLIB".into(), "ZH_SQL".into()),
                ("WORK".into(), "NEW_EN".into()),
                ("WORK".into(), "NEW_ZH".into()),
            ]
        );
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_reports_only_output_datasets_not_reads_or_existing() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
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

        let run = |code: String| -> Vec<super::DatasetInfo> {
            engine.submit(code);
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
            loop {
                match next() {
                    EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_) => {}
                    EngineEvent::RunFinished { datasets, log, .. } => {
                        return datasets.unwrap_or_else(|e| panic!("{e}\n{log}"));
                    }
                    event => panic!("{event:?}"),
                }
            }
        };

        // 第 1 次运行：创建临时库和已有数据集 myout.existing。
        let setup_out = run(format!(
            "libname myout '{}'; data myout.existing; set sashelp.class(obs=3); run;",
            dir.path().display()
        ));
        let setup_names: Vec<_> = setup_out.iter().map(|d| format!("{}.{}", d.lib, d.name)).collect();
        assert_eq!(setup_names, vec!["MYOUT.EXISTING"]);

        // 第 2 次运行：在 nonotes 下读取 sashelp.class 与 myout.existing，新建 out1/out2，并删除临时表 temp_del。
        let run2_out = run(
            "options nonotes;\n\
             data work.out1; set sashelp.class(obs=5); run;\n\
             data myout.out2(label='Output table'); set myout.existing; x=1; run;\n\
             data work.temp_del; a=1; run;\n\
             proc datasets lib=work nolist; delete temp_del; quit;\n\
             options notes;"
                .to_string(),
        );
        let run2_names: Vec<_> = run2_out.iter().map(|d| format!("{}.{}", d.lib, d.name)).collect();
        assert_eq!(run2_names, vec!["WORK.OUT1", "MYOUT.OUT2"]);
        assert!(run2_out.iter().all(|d| d.updated));
        assert_eq!((run2_out[0].nobs, run2_out[0].nvar), (5, 5));
        assert_eq!((run2_out[1].nobs, run2_out[1].nvar), (3, 6));
        assert_eq!(run2_out[1].label, "Output table");

        // 第 3 次运行：只读操作不应返回任何输出数据集。
        let run3_out = run("proc print data=sashelp.class(obs=2); run;".to_string());
        assert!(run3_out.is_empty(), "只读运行不应列出数据集: {run3_out:?}");

        // 空表仍有列；观测数不受预览行数上限影响。
        let outputs = run(
            "data work.empty; length a b 8; stop; run;\n\
             data work.large; do i=1 to 50001; output; end; run;".into(),
        );
        let sizes: Vec<_> = outputs.iter().map(|d| (d.name.as_str(), d.nobs, d.nvar)).collect();
        assert_eq!(sizes, [("EMPTY", 0, 2), ("LARGE", 50001, 1)]);

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_checks_rtf_real_and_planned_pages() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let matched = dir.path().join("matched.rtf");
        let overflow = dir.path().join("overflow.rtf");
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

        let run_checks = |code: String| -> Vec<super::RtfPageCheck> {
            engine.submit(code);
            assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
            let mut checks = Vec::new();
            loop {
                match next() {
                    EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_) => {}
                    EngineEvent::RtfPageChecks(c) => checks = c,
                    EngineEvent::RunFinished { .. } => return checks,
                    event => panic!("{event:?}"),
                }
            }
        };

        // 2 个 proc 生成 2 个分节符，每页仅 3 行：计划 2 页，真实 2 页。
        let c1 = run_checks(format!(
            "ods rtf file='{}'; \
             proc print data=sashelp.class(obs=3); run; \
             proc print data=sashelp.class(obs=3); run; \
             ods rtf close;",
            matched.display()
        ));
        assert_eq!(c1.len(), 1, "{c1:?}");
        assert_eq!(c1[0].result, Ok(crate::rtf::RtfPageCount { actual: 2, planned: 2 }));

        // 单个分节内输出大量行导致自动跨页：计划 1 页，真实 > 1 页。
        let c2 = run_checks(format!(
            "data work.big_rtf; do i=1 to 120; x=i; y='overflow test line'; output; end; run; \
             ods rtf file='{}'; \
             proc print data=work.big_rtf; run; \
             ods rtf close;",
            overflow.display()
        ));
        assert_eq!(c2.len(), 1, "{c2:?}");
        let count = c2[0].result.as_ref().unwrap();
        assert_eq!(count.planned, 1, "{c2:?}");
        assert!(count.actual > 1, "expected overflow actual > 1, got {count:?}");

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn extract_proc_compare_requests_handles_listing_log_and_macros() {
        use super::extract_proc_compare_requests;

        let zh_list = "比较 WORK.T_BASE 与 MYLIB.T_COMP\n(METHOD=EXACT)";
        let code = "/* proc compare base=x comp=y; run; */\n\
                    proc compare base=work.t_base compare=mylib.t_comp criterion=0.001;\n\
                      id usubjid visit;\n\
                    run;";
        let reqs = extract_proc_compare_requests(code, "", zh_list);
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].base_label(), "WORK.T_BASE");
        assert_eq!(reqs[0].comp_label(), "MYLIB.T_COMP");
        assert_eq!(reqs[0].keys, vec!["USUBJID", "VISIT"]);
        assert!((reqs[0].tolerance - 0.001).abs() < 1e-12);

        // 宏调用场景：代码无字面量，仅 listing 输出英文 Comparison of ... with ...
        let en_list = "Comparison of PROD.ADSL with QC.ADSL\n";
        let reqs_en = extract_proc_compare_requests("%my_cmp(adsl);", "", en_list);
        assert_eq!(reqs_en.len(), 1);
        assert_eq!(reqs_en[0].base_label(), "PROD.ADSL");
        assert_eq!(reqs_en[0].comp_label(), "QC.ADSL");

        // noprint 场景：从日志读取记录兜底
        let log_np = "NOTE: 从数据集 WORK.A. 读取了 3 个观测\n\
                      NOTE: 从数据集 WORK.B. 读取了 3 个观测\n\
                      NOTE: “PROCEDURE COMPARE”所用时间: 0.01 秒";
        let reqs_np = extract_proc_compare_requests("proc compare base=a comp=b noprint; id id; run;", log_np, "");
        assert_eq!(reqs_np.len(), 1);
        assert_eq!(reqs_np[0].base_label(), "WORK.A");
        assert_eq!(reqs_np[0].comp_label(), "WORK.B");
        assert_eq!(reqs_np[0].keys, vec!["ID"]);
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区"]
    fn iom_detects_proc_compare_and_loads_diff_datasets() {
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

        engine.submit(
            "data work.cmp_b; length id $8 txt $10; format dt date9.; \
             id='001'; x=1.25; dt='01JAN2026'd; txt='Hello'; output; \
             id='002'; x=.; dt=.; txt='World'; output; run;\n\
             data work.cmp_c; length id $8 txt $10; format dt date9.; \
             id='001'; x=1.26; dt='01JAN2026'd; txt='Hello!'; output; \
             id='002'; x=.; dt=.; txt='World'; output; run;\n\
             proc compare base=work.cmp_b compare=work.cmp_c; id id; run;"
                .to_string(),
        );
        assert!(matches!(next(), EngineEvent::RunStarted { debug: false }));
        let mut detected = Vec::new();
        loop {
            match next() {
                EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_) | EngineEvent::RtfPageChecks(_) => {}
                EngineEvent::ProcCompareDetected(reqs) => detected = reqs,
                EngineEvent::RunFinished { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        assert_eq!(detected.len(), 1, "{detected:?}");
        assert_eq!(detected[0].base_label(), "WORK.CMP_B");
        assert_eq!(detected[0].comp_label(), "WORK.CMP_C");
        assert_eq!(detected[0].keys, vec!["ID"]);

        engine.load_diff(7, detected[0].clone(), 1000);
        match next() {
            EngineEvent::DiffLoaded { seq, result, .. } => {
                assert_eq!(seq, 7);
                let (left, right) = result.unwrap();
                let diff = crate::diff::engine::DiffData::build_configured(
                    left,
                    right,
                    detected[0].tolerance,
                    Default::default(),
                    detected[0].keys.clone(),
                );
                assert_eq!(diff.changed_rows, 1);
                assert_eq!(diff.changed_cells, 2);
                assert!(diff.columns.iter().any(|c| c.name.eq_ignore_ascii_case("dt")));
            }
            event => panic!("{event:?}"),
        }

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "需要本机 SAS 9.4 工作区和 64 位 SAS IOM Provider"]
    fn iom_full_diff_reads_two_cursors_past_quick_limit() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle, FullOptions};
        use std::sync::Arc;

        let engine = EngineHandle::spawn();
        let events = engine.events();
        let next = || events.recv_blocking().unwrap();
        engine.connect(ConnectionConfig {
            host: "localhost".into(), protocol: 0, port: 0, user: String::new(), password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));
        assert!(engine.submit(
            "data work.qcleft work.qcright; length txt $8; format dt date9.; \
             do id=1 to 50001; x=.; txt=' '; dt='01JAN2026'd; output work.qcleft; \
             if id=50001 then do; x=1.25; txt='last'; end; output work.qcright; end; run;".into(),
        ));
        loop {
            match next() {
                EngineEvent::RunStarted { .. } | EngineEvent::LogChunk(_) | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_) => {}
                EngineEvent::RunFinished { .. } => break,
                event => panic!("{event:?}"),
            }
        }
        let job = Arc::new(());
        let req = crate::diff::CompareRequest {
            base_lib: "WORK".into(), base_name: "QCLEFT".into(),
            comp_lib: "WORK".into(), comp_name: "QCRIGHT".into(),
            keys: vec!["ID".into()], tolerance: 0.,
        };
        assert!(engine.full_diff(8, req, FullOptions {
            hidden: Default::default(), active: Arc::downgrade(&job),
        }));
        let report = loop {
            match next() {
                EngineEvent::FullDiffProgress { seq: 8, .. } => {}
                EngineEvent::FullDiffLoaded { seq: 8, result } => break result.unwrap(),
                event => panic!("{event:?}"),
            }
        };
        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
        assert!(report.summary().contains("左表行数: 50001\n右表行数: 50001"));
        assert_eq!(report.page_count(), 1);
        let lines = report.page(0).unwrap();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines.iter().all(|s| s.contains("左行 50001 | 右行 50001")));
        assert!(lines.iter().any(|s| s.ends_with("左值 . | 右值 1.25")), "{lines:?}");
        assert!(lines.iter().any(|s| s.contains("右值 \"last")), "{lines:?}");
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

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_check_row_number_consistency_annotation() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "data work.ann_base;\n",
            "  set sashelp.class;\n",
            "run;\n",
            "** @CheckRowNumberConsistency(with=work.ann_base);\n",
            "data work.ann_same;\n",
            "  set sashelp.class;\n",
            "run;\n",
            "/* @CheckRowNumberConsistency(with=work.ann_base) */\n",
            "data work.ann_diff;\n",
            "  set sashelp.class(obs=10);\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 2);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Note
                    && l.text.contains("[SASIDE @CheckRowNumberConsistency]")
                    && l.text.contains("ann_same")
                    && l.text.contains("19")
            }),
            "expected matching NOTE in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("[SASIDE @CheckRowNumberConsistency]")
                    && l.text.contains("ann_diff")
                    && l.text.contains("10")
                    && l.text.contains("19")
            }),
            "expected mismatch WARNING in:\n{raw_log}"
        );
        assert_eq!(summary.warnings, 1, "raw_log:\n{raw_log}");
        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(
            lines.iter().all(|l| !l.text.contains("%macro _saside_chk_nobs")),
            "expected internal macro definition to be filtered"
        );

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_check_iso8601_date_annotation() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckIso8601Date(vars=ok_dtc);\n",
            "data work.iso_ok;\n",
            "  length ok_dtc $32;\n",
            "  ok_dtc = ''; output;\n",
            "  ok_dtc = '2020'; output;\n",
            "  ok_dtc = '2020-01'; output;\n",
            "  ok_dtc = '2020-01-01'; output;\n",
            "  ok_dtc = '2020-01-01T01'; output;\n",
            "  ok_dtc = '2020-01-01T01:01'; output;\n",
            "  ok_dtc = '2020---01'; output;\n",
            "  ok_dtc = '--01'; output;\n",
            "  ok_dtc = '2020-01--T01'; output;\n",
            "  ok_dtc = '2020-01-01T-:01'; output;\n",
            "  ok_dtc = '2020-02-29'; output;\n",
            "  ok_dtc = '--02-29'; output;\n",
            "run;\n",
            "/* @CheckIso8601Date(vars=bad_dtc num_dt no_such_col) */\n",
            "data work.iso_bad;\n",
            "  length bad_dtc $32;\n",
            "  num_dt = 20200101;\n",
            "  bad_dtc = '2020--'; output;\n",
            "  bad_dtc = '2020-01--'; output;\n",
            "  bad_dtc = '2020----'; output;\n",
            "  bad_dtc = '2020-1'; output;\n",
            "  bad_dtc = '2021-02-29'; output;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 2);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Note
                    && l.text.contains("[SASIDE @CheckIso8601Date]")
                    && l.text.contains("ok_dtc")
            }),
            "expected NOTE for ok_dtc in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("[SASIDE @CheckIso8601Date]")
                    && l.text.contains("bad_dtc")
                    && l.text.contains("5 条记录")
            }),
            "expected 5-record WARNING for bad_dtc in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("num_dt")
                    && l.text.contains("不是字符型")
            }),
            "expected non-char WARNING for num_dt in:\n{raw_log}"
        );
        assert!(
            lines.iter().any(|l| {
                l.kind == crate::sas::log::LogKind::Warning
                    && l.text.contains("no_such_col")
                    && l.text.contains("不存在变量")
            }),
            "expected missing-var WARNING for no_such_col in:\n{raw_log}"
        );
        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(
            lines.iter().all(|l| !l.text.contains("%macro _saside_chk_iso8601")),
            "expected internal macro definition to be filtered"
        );

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_regex_enum_and_not_enum_annotations() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckRegex(vars=ok_id bad_id num_id, pattern='^[A-Z]{2}-[0-9]{1,3}$');\n",
            "data work.rx_ds;\n",
            "  length ok_id bad_id $16;\n",
            "  num_id = 123;\n",
            "  ok_id = 'AB-12'; bad_id = 'ab-12'; output;\n",
            "  ok_id = 'XY-009'; bad_id = 'AB-1234'; output;\n",
            "  ok_id = ''; bad_id = 'CD-5'; output;\n",
            "run;\n",
            "** @CheckEnum(vars=sex_ok sex_bad, values='F, M');\n",
            "/* @CheckEnum(vars=sex_req, values='F, M', allow_missing=false) */\n",
            "/*\n",
            " * @CheckEnum(vars=sex_cn, values='男|女')\n",
            " * @CheckEnum(vars=sex_num, values='1, 2')\n",
            " */\n",
            "** @CheckNotEnum(vars=flag_ok flag_bad, values='U, UNKNOWN');\n",
            "data work.en_ds;\n",
            "  length sex_ok sex_bad sex_req sex_cn flag_ok flag_bad $16;\n",
            "  sex_ok='F'; sex_bad='F'; sex_req='F'; sex_cn='男'; sex_num=1; flag_ok='Y'; flag_bad='Y'; output;\n",
            "  sex_ok='M'; sex_bad='U'; sex_req='M'; sex_cn='女'; sex_num=2; flag_ok='N'; flag_bad='U'; output;\n",
            "  sex_ok='';  sex_bad='f'; sex_req='';  sex_cn='';  sex_num=.; flag_ok='';  flag_bad='UNKNOWN'; output;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 6);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckRegex") && l.text.contains("ok_id")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckRegex") && l.text.contains("bad_id") && l.text.contains("2 条记录")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckRegex") && l.text.contains("num_id") && l.text.contains("不是字符型")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckEnum") && l.text.contains("sex_ok")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckEnum") && l.text.contains("sex_bad") && l.text.contains("2 条记录")), "{raw_log}");
        let joined_warnings = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Warning)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined_warnings.contains("@CheckEnum") && joined_warnings.contains("sex_req") && joined_warnings.contains("<空值>"), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckEnum") && l.text.contains("sex_cn")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckEnum") && l.text.contains("sex_num")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckNotEnum") && l.text.contains("flag_ok")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Warning && l.text.contains("@CheckNotEnum") && l.text.contains("flag_bad") && l.text.contains("2 条记录")), "{raw_log}");
        assert!(lines.iter().all(|l| !l.text.contains("%macro _saside_chk_regex") && !l.text.contains("%macro _saside_chk_enum")));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_check_max_length_annotation() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckMaxLength(vars=ok_short ok_wide_short bad_over num_v missing_v);\n",
            "data work.ml_ds;\n",
            "  length ok_short $50 ok_wide_short bad_over $300;\n",
            "  num_v = 123;\n",
            "  ok_short = 'hello'; ok_wide_short = repeat('z', 199); bad_over = repeat('x', 200); output;\n",
            "  ok_short = 'world'; ok_wide_short = 'short';           bad_over = repeat('y', 249); output;\n",
            "  ok_short = '';      ok_wide_short = '';                bad_over = repeat('a', 199); output;\n",
            "run;\n",
            "** @CheckMaxLength(max=10);\n",
            "data work.ml_dirty;\n",
            "  length a $5 b $30;\n",
            "  a = 'ok'; b = repeat('b', 14); output;\n",
            "run;\n",
            "** @CheckMaxLength(max=10);\n",
            "data work.ml_clean;\n",
            "  length a $5 b $30;\n",
            "  a = 'ok'; b = repeat('c', 9); output;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 3);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckMaxLength") && l.text.contains("ok_short")), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckMaxLength") && l.text.contains("ok_wide_short")), "{raw_log}");
        let joined_warnings = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Warning)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("bad_over") && joined_warnings.contains("2 条记录") && joined_warnings.contains("250"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("num_v") && joined_warnings.contains("不是字符型"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("missing_v") && joined_warnings.contains("不存在变量"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckMaxLength") && joined_warnings.contains("work.ml_dirty.b") && joined_warnings.contains("15"), "{raw_log}");
        assert!(lines.iter().any(|l| l.kind == crate::sas::log::LogKind::Note && l.text.contains("@CheckMaxLength") && l.text.contains("work.ml_clean") && l.text.contains("所有字符型变量")), "{raw_log}");
        assert!(lines.iter().all(|l| !l.text.contains("%macro _saside_chk_maxlen")));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_unique_key_not_empty_and_no_missing_annotations() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        let src = concat!(
            "** @CheckUniqueKey(by=usubjid visitnum);\n",
            "** @CheckNotEmpty();\n",
            "** @CheckNoMissing(vars=usubjid visitnum);\n",
            "data work.uk_ok;\n",
            "  length usubjid $16;\n",
            "  usubjid='01'; visitnum=1; output;\n",
            "  usubjid='01'; visitnum=2; output;\n",
            "  usubjid='02'; visitnum=1; output;\n",
            "run;\n",
            "** @CheckUniqueKey(by=usubjid visitnum);\n",
            "** @CheckUniqueKey(by=usubjid no_such_key);\n",
            "/* @CheckNoMissing(vars=usubjid trt01p num_miss no_such_var) */\n",
            "data work.uk_dup;\n",
            "  length usubjid trt01p $16;\n",
            "  usubjid='01'; visitnum=2; trt01p='A'; num_miss=1;  output;\n",
            "  usubjid='01'; visitnum=2; trt01p='';  num_miss=.;  output;\n",
            "  usubjid='02'; visitnum=.; trt01p='B'; num_miss=.A; output;\n",
            "  usubjid='02'; visitnum=.; trt01p='B'; num_miss=2;  output;\n",
            "run;\n",
            "** @CheckNotEmpty();\n",
            "** @CheckUniqueKey(by=usubjid);\n",
            "** @CheckNoMissing(vars=usubjid);\n",
            "data work.empty_ds;\n",
            "  length usubjid $16;\n",
            "  usubjid='';\n",
            "  if 0;\n",
            "run;\n",
            "** @CheckNotEmpty(ds=work.empty_view);\n",
            "data work.empty_view / view=work.empty_view;\n",
            "  set work.empty_ds;\n",
            "run;\n",
        );
        let expanded = crate::annotations::expand_annotations(src);
        assert_eq!(expanded.annotation_count, 10);
        assert!(expanded.diagnostics.is_empty(), "{:?}", expanded.diagnostics);

        engine.submit(expanded.code);
        let mut raw_log = String::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let mut parser = crate::sas::log::LogStreamParser::new();
        let mut lines = parser.push_chunk(&raw_log);
        lines.extend(parser.finish());
        let summary = parser.summary();

        assert_eq!(summary.errors, 0, "raw_log:\n{raw_log}");

        let joined_notes = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Note)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let joined_warnings = lines
            .iter()
            .filter(|l| l.kind == crate::sas::log::LogKind::Warning)
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");

        // work.uk_ok
        assert!(joined_notes.contains("@CheckUniqueKey") && joined_notes.contains("work.uk_ok") && joined_notes.contains("唯一"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNotEmpty") && joined_notes.contains("work.uk_ok") && joined_notes.contains("非空"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.uk_ok.usubjid") && joined_notes.contains("无缺失值"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.uk_ok.visitnum") && joined_notes.contains("无缺失值"), "{raw_log}");

        // work.uk_dup
        assert!(joined_warnings.contains("@CheckUniqueKey") && joined_warnings.contains("work.uk_dup") && joined_warnings.contains("2 组重复") && joined_warnings.contains("4 条记录"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckUniqueKey") && joined_warnings.contains("不存在主键变量 no_such_key"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.uk_dup.usubjid") && joined_notes.contains("无缺失值"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNoMissing") && joined_warnings.contains("work.uk_dup.trt01p"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNoMissing") && joined_warnings.contains("work.uk_dup.num_miss") && joined_warnings.contains("2 条缺失"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNoMissing") && joined_warnings.contains("不存在变量 no_such_var"), "{raw_log}");

        // work.empty_ds & work.empty_view
        assert!(joined_warnings.contains("@CheckNotEmpty") && joined_warnings.contains("work.empty_ds") && joined_warnings.contains("为空（0 条观测）"), "{raw_log}");
        assert!(joined_notes.contains("@CheckUniqueKey") && joined_notes.contains("work.empty_ds") && joined_notes.contains("唯一"), "{raw_log}");
        assert!(joined_notes.contains("@CheckNoMissing") && joined_notes.contains("work.empty_ds.usubjid") && joined_notes.contains("无缺失值"), "{raw_log}");
        assert!(joined_warnings.contains("@CheckNotEmpty") && joined_warnings.contains("work.empty_view") && joined_warnings.contains("为空（0 条观测）"), "{raw_log}");

        // 内部宏代码应被日志过滤器隐藏
        assert!(lines.iter().all(|l| {
            !l.text.contains("%macro _saside_chk_unique")
                && !l.text.contains("%macro _saside_chk_notempty")
                && !l.text.contains("%macro _saside_chk_nomiss")
        }));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn parses_completion_catalog_and_dataset_columns() {
        let catalog_log = concat!(
            "@SI:BEGIN\n",
            "@SI:M|work|dm\n",
            "@SI:M|WORK|AE\n",
            "@SI:M|work|dm\n",
            "@SI:M|sashelp|class\n",
            "@SI:END\n",
        );
        let parsed = parse_completion_catalog(catalog_log).unwrap();
        assert_eq!(
            parsed,
            vec![
                ("SASHELP".to_string(), vec!["class".to_string()]),
                ("WORK".to_string(), vec!["AE".to_string(), "dm".to_string()]),
            ]
        );

        let cols_log = concat!(
            "@SI:BEGIN\n",
            "@SI:C|Name|char|8|$8.\n",
            "@SI:C|Age|num|8|BEST12.\n",
            "@SI:C|Height|num|8|\n",
            "@SI:END\n",
        );
        let cols = parse_dataset_columns(cols_log).unwrap();
        assert_eq!(cols.len(), 3);
        assert_eq!(cols[0].name, "Name");
        assert!(cols[0].is_char);
        assert_eq!(cols[0].length, 8);
        assert_eq!(cols[0].format, "$8.");
        assert!(!cols[1].is_char);
        assert_eq!(cols[2].format, "");
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_loads_completion_catalog_and_dataset_columns() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        engine.submit("data work.saside_comp_test; set sashelp.class; run;".into());
        loop {
            match next() {
                EngineEvent::RunFinished { .. } => break,
                EngineEvent::RunStarted { .. }
                | EngineEvent::LogChunk(_)
                | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                other => panic!("unexpected event: {other:?}"),
            }
        }

        engine.load_completion_catalog(None);
        let catalog = match next() {
            EngineEvent::CompletionCatalogLoaded(res) => res.expect("catalog ok"),
            other => panic!("expected CompletionCatalogLoaded, got {other:?}"),
        };
        let has_class = catalog.iter().any(|(lib, list)| {
            lib == "SASHELP" && list.iter().any(|m| m.eq_ignore_ascii_case("CLASS"))
        });
        let has_work_test = catalog.iter().any(|(lib, list)| {
            lib == "WORK" && list.iter().any(|m| m.eq_ignore_ascii_case("SASIDE_COMP_TEST"))
        });
        assert!(has_class, "SASHELP.CLASS missing from catalog");
        assert!(has_work_test, "WORK.SASIDE_COMP_TEST missing from catalog");

        engine.load_dataset_columns("SASHELP", "CLASS");
        let cols = match next() {
            EngineEvent::DatasetColumnsLoaded { result, .. } => result.expect("columns ok"),
            other => panic!("expected DatasetColumnsLoaded, got {other:?}"),
        };
        let find = |n: &str| cols.iter().find(|c| c.name.eq_ignore_ascii_case(n));
        assert!(find("Name").is_some_and(|c| c.is_char));
        assert!(find("Sex").is_some_and(|c| c.is_char));
        assert!(find("Age").is_some_and(|c| !c.is_char));
        assert!(find("Height").is_some_and(|c| !c.is_char));
        assert!(find("Weight").is_some_and(|c| !c.is_char));

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    #[ignore = "requires local SAS 9.4 COM/IOM"]
    fn iom_executes_layer1_and_layer2_fast_io_optimizations() {
        use super::{ConnectionConfig, EngineEvent, EngineHandle};
        let dir = tempfile::tempdir().unwrap();
        let lib_dir = dir.path().join("slow_raw");
        let out_rtf = dir.path().join("fast_report.rtf");
        std::fs::create_dir_all(&lib_dir).unwrap();

        let engine = EngineHandle::spawn();
        let rx = engine.events();
        let next = || rx.recv_blocking().expect("engine event");

        engine.connect(ConnectionConfig {
            host: "localhost".into(),
            protocol: 0,
            port: 0,
            user: String::new(),
            password: String::new(),
        });
        assert!(matches!(next(), EngineEvent::WorkspaceReady { .. }));

        // 1. Layer 1: 大缓冲 I/O 调优
        engine.apply_io_tuning(true);
        match next() {
            EngineEvent::IoTuningApplied { enabled: true, result } => result.expect("io tuning ok"),
            other => panic!("expected IoTuningApplied, got {other:?}"),
        }

        // 创建测试用外部慢盘库（含两张表）
        let setup = format!(
            "libname slowraw '{}';\n\
             data slowraw.dm; set sashelp.class; run;\n\
             data slowraw.ae; set sashelp.cars(obs=10); run;\n",
            lib_dir.display()
        );
        engine.submit(setup);
        loop {
            match next() {
                EngineEvent::RunFinished { .. } => break,
                EngineEvent::RunStarted { .. }
                | EngineEvent::LogChunk(_)
                | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                other => panic!("unexpected event: {other:?}"),
            }
        }

        // 2. Layer 1: 增量补全目录查询（仅查 WORK 与 SLOWRAW）
        engine.load_completion_catalog(Some(vec!["WORK".into(), "SLOWRAW".into()]));
        match next() {
            EngineEvent::CompletionCatalogLoaded(Ok(groups)) => {
                assert!(groups.iter().any(|(l, m)| l == "SLOWRAW" && m.iter().any(|x| x.eq_ignore_ascii_case("DM"))));
                assert!(!groups.iter().any(|(l, _)| l == "SASHELP"));
            }
            other => panic!("expected incremental catalog, got {other:?}"),
        }

        // 3. Layer 2: 按表选择性缓存 SLOWRAW.DM，串联库仍能读取未缓存的 SLOWRAW.AE
        engine.cache_library("SLOWRAW", Some(vec!["DM".into()]), false);
        match next() {
            EngineEvent::FastCacheStatus { cached_libs, notice, .. } => {
                let msg = notice.expect("cache ok");
                assert!(msg.contains("SLOWRAW"), "{msg}");
                assert_eq!(cached_libs.len(), 1);
                assert_eq!(cached_libs[0].cached_tables, 1);
                assert!(!cached_libs[0].full_cached);
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }

        engine.submit("data work.chk_both; set slowraw.dm(obs=3); run; data work.chk_ae; set slowraw.ae(obs=3); run;".into());
        loop {
            match next() {
                EngineEvent::RunFinished { datasets, .. } => {
                    let list = datasets.expect("datasets ok");
                    assert!(list.iter().any(|d| d.name.eq_ignore_ascii_case("CHK_BOTH") && d.nobs == 3));
                    assert!(list.iter().any(|d| d.name.eq_ignore_ascii_case("CHK_AE") && d.nobs == 3));
                    break;
                }
                EngineEvent::RunStarted { .. }
                | EngineEvent::LogChunk(_)
                | EngineEvent::OutputFiles(_)
                | EngineEvent::RtfPageChecks(_)
                | EngineEvent::ProcCompareDetected(_) => {}
                other => panic!("unexpected event: {other:?}"),
            }
        }

        // 4. Layer 2: SASFILE LOAD / CLOSE
        engine.sasfile_pin("SLOWRAW", "DM", true);
        match next() {
            EngineEvent::FastCacheStatus { sasfile_pins, notice, .. } => {
                assert!(notice.is_ok(), "{notice:?}");
                assert_eq!(sasfile_pins, vec![("SLOWRAW".to_string(), "DM".to_string())]);
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }
        engine.sasfile_pin("SLOWRAW", "DM", false);
        match next() {
            EngineEvent::FastCacheStatus { sasfile_pins, notice, .. } => {
                assert!(notice.is_ok(), "{notice:?}");
                assert!(sasfile_pins.is_empty());
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }

        // 5. Layer 2: 清除缓存并恢复可写原路径
        engine.clear_all_fast_cache();
        match next() {
            EngineEvent::FastCacheStatus { cached_libs, sasfile_pins, notice } => {
                assert!(notice.is_ok(), "{notice:?}");
                assert!(cached_libs.is_empty());
                assert!(sasfile_pins.is_empty());
            }
            other => panic!("expected FastCacheStatus, got {other:?}"),
        }

        // 6. Layer 2: ODS 高速暂存 -> WORK 落盘 -> fcopy 回传 -> RTF 页码校验
        let ods_src = format!(
            "ods rtf file='{}';\n\
             proc print data=sashelp.class(obs=5); run;\n\
             ods rtf close;\n",
            out_rtf.display()
        );
        let staged = crate::sas::fast_io::stage_ods_outputs(&ods_src);
        assert_eq!(staged.staged_count, 1);
        engine.submit(staged.code);
        let mut raw_log = String::new();
        let mut out_files = Vec::new();
        let mut rtf_checks = Vec::new();
        loop {
            match next() {
                EngineEvent::RunStarted { .. } => {}
                EngineEvent::LogChunk(c) => raw_log.push_str(&c),
                EngineEvent::OutputFiles(f) => out_files = f,
                EngineEvent::RtfPageChecks(c) => rtf_checks = c,
                EngineEvent::ProcCompareDetected(_) => {}
                EngineEvent::RunFinished { log, .. } => {
                    raw_log.push_str(&log);
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(out_rtf.is_file(), "staged RTF not flushed back!\n{raw_log}");
        assert!(out_files.iter().any(|f| f.file_name().eq_ignore_ascii_case("fast_report.rtf")), "{out_files:?}");
        assert_eq!(rtf_checks.len(), 1, "{rtf_checks:?}");
        assert!(rtf_checks[0].result.is_ok(), "{rtf_checks:?}");

        engine.shutdown();
        assert!(matches!(next(), EngineEvent::Stopped));
    }

    #[test]
    fn reset_libraries_closes_old_workspace_before_reconnecting() {
        use std::cell::RefCell;
        use super::LibraryInfo;
        let mut ws = Some("old");
        let steps = RefCell::new(Vec::new());
        let (libraries, notice, reconnected) = super::reconnect_workspace_with(
            &mut ws,
            |old| steps.borrow_mut().push(format!("close:{old}")),
            || {
                steps.borrow_mut().push("create".to_string());
                Ok("new")
            },
            |new_ws| {
                steps.borrow_mut().push(format!("query:{new_ws}"));
                Ok(vec![LibraryInfo { name: "SASHELP".into() }, LibraryInfo { name: "WORK".into() }])
            },
            "mock IOM",
        );
        assert_eq!(*steps.borrow(), vec!["close:old", "create", "query:new"]);
        assert_eq!(ws, Some("new"));
        assert!(reconnected);
        assert!(libraries.is_ok());
        assert!(notice.unwrap().contains("已重连 SAS 服务器"));
    }

    #[test]
    fn reset_libraries_destroys_old_workspace_and_reports_disconnect_on_reconnect_failure() {
        use std::cell::RefCell;
        let mut ws = Some("old");
        let steps = RefCell::new(Vec::new());
        let (libraries, notice, reconnected) = super::reconnect_workspace_with(
            &mut ws,
            |old| steps.borrow_mut().push(format!("close:{old}")),
            || {
                steps.borrow_mut().push("create".to_string());
                Err::<&str, String>("connect timeout".to_string())
            },
            |_| {
                steps.borrow_mut().push("query".to_string());
                Ok(vec![])
            },
            "mock IOM",
        );
        assert_eq!(*steps.borrow(), vec!["close:old", "create"]);
        assert_eq!(ws, None);
        assert!(!reconnected);
        assert!(libraries.is_err());
        assert!(notice.unwrap_err().contains("connect timeout"));
    }

    #[test]
    fn reset_libraries_keeps_new_session_on_query_error_and_connects_from_none() {
        use std::cell::RefCell;
        let mut ws: Option<&str> = None;
        let steps = RefCell::new(Vec::new());
        let (libraries, notice, reconnected) = super::reconnect_workspace_with(
            &mut ws,
            |old| steps.borrow_mut().push(format!("close:{old}")),
            || {
                steps.borrow_mut().push("create".to_string());
                Ok("fresh")
            },
            |new_ws| {
                steps.borrow_mut().push(format!("query:{new_ws}"));
                Err("VLIBNAM failed".to_string())
            },
            "mock IOM",
        );
        assert_eq!(*steps.borrow(), vec!["create", "query:fresh"]);
        assert_eq!(ws, Some("fresh"));
        assert!(reconnected);
        assert_eq!(libraries.unwrap_err(), "VLIBNAM failed");
        assert!(notice.unwrap_err().contains("VLIBNAM failed"));
    }

    #[test]
    fn session_state_parses_english_chinese_max_and_ignores_echoes() {
        use super::{ObsSetting, ReplaceSetting, SessionState};

        let code = SessionState::read_code("");
        assert!(code.lines().all(|l| l.len() <= 85), "{code}");
        let sample_obs = "@SI:OBS|9223372036854775807|Shipped Default";
        let sample_sys = "@SI:SYS|0|NOREPLACE|Internal";
        assert!(sample_obs.len() < 64 && sample_sys.len() < 64);

        let log_en = concat!(
            "1 %put @SI:OBS|%sysfunc(getoption(obs))|%sysfunc(getoption(obs,howset));\n",
            "2 %put @SI:SYS|&syscc|%sysfunc(getoption(replace))|%sysfunc(getoption(replace,howset));\n",
            "@SI:OBS|9223372036854775807|Shipped Default\n",
            "@SI:SYS|4|REPLACE|Shipped Default\n",
        );
        let st = SessionState::parse(log_en).unwrap();
        assert_eq!(st.obs, ObsSetting::Count(9_223_372_036_854_775_807));
        assert!(ObsSetting::Max.matches(&st.obs));
        assert_eq!(st.syscc, 4);
        assert_eq!(st.replace, ReplaceSetting::Replace);
        assert!(!st.is_poisoned());

        let log_max_poison_en = "@SI:OBS|MAX|Config\n@SI:SYS|0|REPLACE|Config\n";
        let st_max = SessionState::parse(log_max_poison_en).unwrap();
        assert_eq!(st_max.obs, ObsSetting::Max);
        assert!(!st_max.is_poisoned());

        let st_en_poison = SessionState::parse(
            "@SI:OBS|0|Internal\n@SI:SYS|1012|NOREPLACE|Internal\n",
        )
        .unwrap();
        assert!(st_en_poison.internal_stop && st_en_poison.internal_noreplace);
        assert!(st_en_poison.is_poisoned());

        let st_zh_poison = SessionState::parse(
            "@SI:OBS|0|内部\n@SI:SYS|1012|NOREPLACE|内部\n",
        )
        .unwrap();
        assert!(st_zh_poison.internal_stop && st_zh_poison.internal_noreplace);
        assert!(st_zh_poison.is_poisoned());

        let st_user = SessionState::parse(
            "@SI:OBS|0|Options Statement\n@SI:SYS|7|NOREPLACE|Options Statement\n",
        )
        .unwrap();
        assert!(!st_user.internal_stop && !st_user.internal_noreplace);
        assert!(!st_user.is_poisoned());
    }

    #[test]
    fn session_state_recovery_prefix_restores_obs_replace_and_optional_syscc() {
        use super::{ObsSetting, ReplaceSetting, SessionState};
        assert_eq!(
            SessionState::build_recovery_prefix(&ObsSetting::Max, ReplaceSetting::Replace, None),
            "options obs=max replace;\n"
        );
        assert_eq!(
            SessionState::build_recovery_prefix(
                &ObsSetting::Count(120),
                ReplaceSetting::NoReplace,
                Some(4)
            ),
            "options obs=120 noreplace;\n%let syscc=4;\n"
        );
    }

    #[test]
    fn listing_gpath_analysis_handles_comments_strings_custom_and_reopen() {
        use super::{ListingGpathEffect, analyze_listing_gpath_effect, code_may_reopen_listing};

        let only_comments_and_strings = concat!(
            "/* ods listing gpath='C:\\ignored'; */\n",
            "* ods listing gpath='C:\\ignored2';\n",
            "data _null_; x=\"ods listing gpath='C:\\ignored3';\"; run;\n",
        );
        assert_eq!(
            analyze_listing_gpath_effect(only_comments_and_strings),
            ListingGpathEffect::Unchanged
        );
        assert!(!code_may_reopen_listing(only_comments_and_strings, &[]));

        let custom = "ods listing gpath=\"D:\\plots\"; proc sgplot data=sashelp.class; vbar sex; run;";
        assert_eq!(analyze_listing_gpath_effect(custom), ListingGpathEffect::UserCustom);
        assert!(code_may_reopen_listing(custom, &[]));

        let reopen = "ods listing close; ods rtf file='a.rtf'; ods rtf close; ods listing;";
        assert_eq!(analyze_listing_gpath_effect(reopen), ListingGpathEffect::ResetToDefault);
        assert!(code_may_reopen_listing(reopen, &[]));

        let ev = super::com::OdsFileEvent {
            dest: "RTF".into(),
            sub_type: String::new(),
            path: "a.rtf".into(),
        };
        assert!(code_may_reopen_listing("data a; x=1; run;", &[ev]));
    }

    #[test]
    fn workspace_init_and_gpath_scripts_are_safe_and_preserve_notes() {
        let init = super::build_init_workspace_session_code();
        assert!(init.contains("options nonotes nosyntaxcheck;"), "{init}");
        assert!(init.contains("sashelp.vdest(obs=max keep=destination)"), "{init}");
        assert!(init.contains("quote(strip(pathname('work')), \"'\")"), "{init}");
        assert!(init.contains("options &_si_n;"), "{init}");

        let ensure = super::build_ensure_listing_gpath_code();
        assert!(!ensure.contains("nosyntaxcheck"), "{ensure}");
        assert!(ensure.contains("sashelp.vdest(obs=max keep=destination)"), "{ensure}");
        assert!(ensure.contains("quote(strip(pathname('work')), \"'\")"), "{ensure}");
        assert!(ensure.contains("options &_si_n;"), "{ensure}");
    }

    #[test]
    fn metadata_recovery_predicate_only_matches_incomplete_non_error_logs() {
        use super::metadata_log_needs_syntaxcheck_recovery;
        assert!(metadata_log_needs_syntaxcheck_recovery(""));
        assert!(metadata_log_needs_syntaxcheck_recovery(
            "NOTE: The SAS System stopped processing this step because of errors.\n"
        ));
        assert!(metadata_log_needs_syntaxcheck_recovery("1 putlog '@SI:END';\n"));
        assert!(!metadata_log_needs_syntaxcheck_recovery("@SI:BEGIN\n@SI:END\n"));
        assert!(!metadata_log_needs_syntaxcheck_recovery("ERROR: Access denied.\n"));
        assert!(!metadata_log_needs_syntaxcheck_recovery("错误：无法访问。\n"));
    }

    #[test]
    fn parse_dataset_filter_handles_where_if_bare_semicolon_and_rejects_multi_stmt() {
        use super::{DatasetFilterMode, ParsedDatasetFilter, parse_dataset_filter};

        assert_eq!(parse_dataset_filter("").unwrap(), None);
        assert_eq!(parse_dataset_filter("   \t ; ; ").unwrap(), None);

        assert_eq!(
            parse_dataset_filter("sex = 'F' and age > 12").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "sex = 'F' and age > 12".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("  where age > 12; ").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Where,
                expr: "age > 12".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("WHERE=(age > 12)").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Where,
                expr: "(age > 12)".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("where(sex='M')").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Where,
                expr: "(sex='M')".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("if find(name, 'a', 'i') > 0;").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::If,
                expr: "find(name, 'a', 'i') > 0".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("if(age >= 13)").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::If,
                expr: "(age >= 13)".into(),
            })
        );
        // Column names starting with where/if must NOT be stripped.
        assert_eq!(
            parse_dataset_filter("where_flag = 1").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "where_flag = 1".into(),
            })
        );
        assert_eq!(
            parse_dataset_filter("if_ind = 'Y'").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "if_ind = 'Y'".into(),
            })
        );
        // Quoted semicolons and block comments are allowed.
        assert_eq!(
            parse_dataset_filter("note = 'a;b' /* c;d */").unwrap(),
            Some(ParsedDatasetFilter {
                mode: DatasetFilterMode::Auto,
                expr: "note = 'a;b' /* c;d */".into(),
            })
        );
        // Empty keyword body and multiple statements are rejected.
        assert!(parse_dataset_filter("where ;").is_err());
        assert!(parse_dataset_filter("where=").is_err());
        assert!(parse_dataset_filter("if   ").is_err());
        assert!(parse_dataset_filter("age > 12; sex = 'F'").is_err());
    }

    #[test]
    fn build_filtered_dataset_code_and_error_helpers() {
        use super::{
            build_cleanup_filtered_dataset_code, build_filtered_dataset_code,
            extract_sas_error_message, is_where_unsupported_error,
        };

        let wcode = build_filtered_dataset_code("WORK", "CLASS", false, "age > 12", 50_000);
        assert!(wcode.contains("data work._si_flt_tmp(drop=__saside_filter_n__);"), "{wcode}");
        assert!(wcode.contains("set WORK.CLASS(obs=max);"), "{wcode}");
        assert!(wcode.contains("where (age > 12);"), "{wcode}");
        assert!(wcode.contains("if __saside_filter_n__ > 50001 then stop;"), "{wcode}");
        assert!(wcode.contains("options &_si_n;"), "{wcode}");

        let icode = build_filtered_dataset_code("RAW", "AE", true, "find(aeterm,'head','i')>0", 10);
        assert!(icode.contains("if (find(aeterm,'head','i')>0);"), "{icode}");
        assert!(icode.contains("if __saside_filter_n__ > 11 then stop;"), "{icode}");

        let cleanup = build_cleanup_filtered_dataset_code();
        assert!(cleanup.contains("delete _si_flt_tmp (memtype=data);"), "{cleanup}");

        assert!(is_where_unsupported_error("ERROR: Function FIND is not supported in WHERE clause."));
        assert!(is_where_unsupported_error("ERROR: WHERE clause operator not valid."));
        assert!(is_where_unsupported_error("错误：WHERE 子句中不支持函数 FIND。"));
        assert!(!is_where_unsupported_error("ERROR: Variable BAD_VAR is not on file."));
        assert!(!is_where_unsupported_error("ERROR 22-322: Syntax error."));

        let log = "NOTE: something\nERROR: Variable BAD is not on file.\n错误：第二行\nERROR: 第三行\nERROR: 第四行\n";
        assert_eq!(
            extract_sas_error_message(log).as_deref(),
            Some("ERROR: Variable BAD is not on file.\n错误：第二行\nERROR: 第三行")
        );
        assert_eq!(extract_sas_error_message("NOTE: ok\nWARNING: warn\n"), None);
    }

    #[test]
    fn parse_sasautos_log_handles_filerefs_chunks_and_quotes() {
        let log = "\
@SI:BEGIN
@SI:O|(SASAUTOS 'C
@SI:O|:\\共享 宏库\\macr
@SI:O|os')
@SI:F|SASAUTOS
@SI:P|D:\\corp\\auto
@SI:P|_one
@SI:F|
@SI:P|/opt/sas/mac
@SI:P|ros_two
@SI:F|OTHER
@SI:P|D:\\ignored
@SI:END
";
        let dirs = super::parse_sasautos_log(log).unwrap();
        assert_eq!(
            dirs,
            vec![
                r"D:\corp\auto_one".to_string(),
                "/opt/sas/macros_two".to_string(),
                r"C:\共享 宏库\macros".to_string(),
            ]
        );
    }

    #[test]
    fn parse_remote_sasautos_files_joins_unix_and_windows_paths() {
        let remote_dirs = vec![
            "/opt/sas/macros/".to_string(),
            r"D:\server\macros\".to_string(),
        ];
        let log = "\
@SI:BEGIN
@SI:D|0
@SI:M|m_very_long_
@SI:M|name.SAS
@SI:E|
@SI:M|readme.txt
@SI:E|
@SI:D|1
@SI:M|m_chklog.sas
@SI:E|
@SI:END
";
        let files = super::parse_remote_sasautos_files(log, &remote_dirs).unwrap();
        assert_eq!(
            files.get("m_very_long_name"),
            Some(&vec!["/opt/sas/macros/m_very_long_name.SAS".to_string()])
        );
        assert_eq!(
            files.get("m_chklog"),
            Some(&vec![r"D:\server\macros\m_chklog.sas".to_string()])
        );
        assert!(!files.contains_key("readme"));
    }

    #[test]
    fn build_dataset_page_code_supports_unfiltered_and_filtered_ranges() {
        use super::{build_cleanup_page_dataset_code, build_dataset_page_code};
        let raw = build_dataset_page_code("RAW", "ADAE", None, 2_000, 1_000);
        assert!(raw.contains("data work._si_pg_tmp;"), "{raw}");
        assert!(raw.contains("set RAW.ADAE(firstobs=2001 obs=3001);"), "{raw}");
        assert!(raw.contains("options nonotes;"), "{raw}");

        let w = build_dataset_page_code("WORK", "CLASS", Some((false, "age > 12")), 1_000, 500);
        assert!(w.contains("where (age > 12);"), "{w}");
        assert!(w.contains("if __saside_pg_n__ > 1000 then output;"), "{w}");
        assert!(w.contains("if __saside_pg_n__ > 1501 then stop;"), "{w}");

        let i = build_dataset_page_code("WORK", "CLASS", Some((true, "find(name,'a')>0")), 0, 100);
        assert!(i.contains("if (find(name,'a')>0);"), "{i}");
        assert!(i.contains("if __saside_pg_n__ > 0 then output;"), "{i}");
        assert!(i.contains("if __saside_pg_n__ > 101 then stop;"), "{i}");

        let cleanup = build_cleanup_page_dataset_code();
        assert!(cleanup.contains("delete _si_pg_tmp (memtype=data);"), "{cleanup}");
    }

    #[test]
    fn diff_custom_format_detection_and_extraction() {
        use super::{column_needs_sas_format, extract_formatted_diff_columns, DatasetPayload};
        use crate::diff::ColumnMeta;

        let meta = |name: &str, is_numeric: bool, format: &str, varnum: usize| ColumnMeta {
            name: name.into(),
            is_numeric,
            length: 8,
            label: String::new(),
            format: format.into(),
            varnum,
        };

        let vars = vec![
            meta("ID", true, "", 1),
            meta("DT", true, "DATE9.", 2),
            meta("AMT", true, "8.2", 3),
            meta("BESTV", true, "BEST12.", 4),
            meta("FLAG", true, "STATUS.", 5),
            meta("PVAL", true, "PVALUE6.4", 6),
            meta("NAME", false, "$20.", 7),
            meta("NOTE", false, "$CHAR16.", 8),
            meta("ARM", false, "$GROUP.", 9),
            meta("UP", false, "$UPCASE.", 10),
        ];
        assert!(!column_needs_sas_format(&vars[0]));
        assert!(!column_needs_sas_format(&vars[1]));
        assert!(!column_needs_sas_format(&vars[2]));
        assert!(!column_needs_sas_format(&vars[3]));
        assert!(column_needs_sas_format(&vars[4]));
        assert!(column_needs_sas_format(&vars[5]));
        assert!(!column_needs_sas_format(&vars[6]));
        assert!(!column_needs_sas_format(&vars[7]));
        assert!(column_needs_sas_format(&vars[8]));
        assert!(column_needs_sas_format(&vars[9]));

        // None payload -> all None
        assert!(extract_formatted_diff_columns(&vars, 2, None).iter().all(Option::is_none));

        // Matching payload with reordered/mixed-case columns
        let payload = DatasetPayload {
            columns: vec![
                "arm".into(),
                "id".into(),
                "FLAG".into(),
                "pval".into(),
                "UP".into(),
            ],
            rows: vec![
                vec!["甲组".into(), "1".into(), "Yes".into(), "<.0001".into(), "ABC".into()],
                vec!["乙组".into(), "2".into(), "Unknown".into(), "0.0421".into(), "XYZ".into()],
            ],
            truncated: false,
        };
        let extracted = extract_formatted_diff_columns(&vars, 2, Some(&payload));
        assert!(extracted[0].is_none());
        assert!(extracted[1].is_none());
        assert!(extracted[2].is_none());
        assert!(extracted[3].is_none());
        assert_eq!(extracted[4].as_deref(), Some(&["Yes".into(), "Unknown".into()][..]));
        assert_eq!(extracted[5].as_deref(), Some(&["<.0001".into(), "0.0421".into()][..]));
        assert!(extracted[6].is_none());
        assert!(extracted[7].is_none());
        assert_eq!(extracted[8].as_deref(), Some(&["甲组".into(), "乙组".into()][..]));
        assert_eq!(extracted[9].as_deref(), Some(&["ABC".into(), "XYZ".into()][..]));

        // Row-count mismatch -> all None
        assert!(extract_formatted_diff_columns(&vars, 3, Some(&payload)).iter().all(Option::is_none));
    }
}
