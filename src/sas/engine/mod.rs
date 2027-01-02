//! 在独立 STA 线程上托管 SAS 9.4 工作区（经 COM 对象管理器），
//! 并通过通道与 UI 线程通信。

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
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
    // UI 只收到同目录组的代表库名，不传服务器路径。None 为未能确认单一目录。
    pub(crate) alias_group: Option<String>,
}

mod access;
mod dataset_io;
mod metadata;
mod output;

use access::*;
use dataset_io::*;
use metadata::*;
use output::*;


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
    // 筛选表达式中的宏或函数可改写 LIBNAME，不占用手动刷新的请求回执。
    LibraryMappingChanged(Result<Vec<LibraryInfo>, String>),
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
    SocPtDataLoaded {
        seq: u64,
        result: Result<crate::tfl::socpt::SocPtRawData, String>,
    },
    ShiftDataLoaded {
        seq: u64,
        result: Result<crate::tfl::shift::ShiftRawData, String>,
    },
    ChgBaseDataLoaded {
        seq: u64,
        result: Result<crate::tfl::chg_base::ChgBaseRawData, String>,
    },
    BaselineDataLoaded {
        seq: u64,
        result: Result<crate::tfl::baseline::BaselineRawData, String>,
    },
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
        libraries: Option<Result<Vec<LibraryInfo>, String>>,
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
    FetchSocPtData {
        seq: u64,
        req: crate::tfl::socpt::SocPtFetchRequest,
    },
    FetchShiftData {
        seq: u64,
        req: crate::tfl::shift::ShiftFetchRequest,
    },
    FetchChgBaseData {
        seq: u64,
        req: crate::tfl::chg_base::ChgBaseFetchRequest,
    },
    FetchBaselineData {
        seq: u64,
        req: crate::tfl::baseline::BaselineFetchRequest,
    },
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

    #[cfg(test)]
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

    pub fn fetch_socpt_data(
        &self,
        seq: u64,
        req: crate::tfl::socpt::SocPtFetchRequest,
    ) -> bool {
        self.tx.send(Command::FetchSocPtData { seq, req }).is_ok()
    }

    pub fn fetch_shift_data(
        &self,
        seq: u64,
        req: crate::tfl::shift::ShiftFetchRequest,
    ) -> bool {
        self.tx.send(Command::FetchShiftData { seq, req }).is_ok()
    }

    pub fn fetch_chg_base_data(
        &self,
        seq: u64,
        req: crate::tfl::chg_base::ChgBaseFetchRequest,
    ) -> bool {
        self.tx.send(Command::FetchChgBaseData { seq, req }).is_ok()
    }

    pub fn fetch_baseline_data(
        &self,
        seq: u64,
        req: crate::tfl::baseline::BaselineFetchRequest,
    ) -> bool {
        self.tx.send(Command::FetchBaselineData { seq, req }).is_ok()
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

    pub fn load_dataset_columns(&self, lib: &str, name: &str) -> bool {
        self.tx
            .send(Command::LoadDatasetColumns {
                lib: lib.to_string(),
                name: name.to_string(),
            })
            .is_ok()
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
    library_map: std::cell::RefCell<LibraryMap>,
    cached_libs: HashMap<String, CachedLibRecord>,
    access: SessionAccess,
    user_set_listing_gpath: bool,
}

impl Workspace {
    fn with_browse<T>(&self, lib: &str, name: &str, filter: Option<&str>, page: bool,
        events: &AsyncSender<EngineEvent>, operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let plan = self.library_map.borrow().browse(lib, name, filter, page);
        self.access.with_access(plan, || {
            // 普通翻页无需额外查询。函数或宏即使执行失败，也可能已经重绑逻辑库。
            if !filter.is_some_and(|s| s.contains(['%', '&', '('])) { return operation(); }
            let old = self.library_map.take();
            let result = operation();
            let libraries = query_libraries(Some(self));
            if libraries.is_err() || old.directories != self.library_map.borrow().directories {
                let _ = events.send_blocking(EngineEvent::LibraryMappingChanged(libraries));
            }
            result
        })
    }

    fn close(mut self) {
        self.data_mem_sub.take();
        self.ods_sub.take();
        self.event_sub.take();
        if com::call_method(&self.workspace, "Close", &[]).is_ok() {
            self.access.close_confirmed();
        }
    }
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
                    let Some(manual) = w.access.begin_submit(&w.library_map.borrow(), &code, epoch, &run_epoch, &ev_tx) else { continue };
                    let exit = run_submit(w, &code, debug, &cmd_rx, &mut deferred, &ev_tx, epoch, &run_epoch);
                    w.access.finish_submit(&exit, manual);
                    match exit {
                        SubmitExit::Done | SubmitExit::Skipped => {}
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
                    let result = w.with_browse(&lib, &name, filter.as_deref(), false, &ev_tx, || read_dataset(
                        &w.workspace, &w.language, &lib, &name, max_rows, filter.as_deref(),
                    ));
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
                    let result = w.with_browse(&lib, &name, filter.as_deref(), true, &ev_tx, || read_dataset_page(
                        &w.workspace, &w.language, &lib, &name, filter.as_deref(), offset, limit,
                    ));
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
                    let plan = w.library_map.borrow().comparison(&req);
                    let result = w.access.with_access(plan, || {
                        let read = |lib: &str, name: &str| read_diff_dataset(&w.workspace, &w.language, lib, name, max_rows);
                        let left = read(&req.base_lib, &req.base_name)?;
                        let right = read(&req.comp_lib, &req.comp_name)?;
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
                            let plan = w.library_map.borrow().comparison(&req);
                            w.access.with_access(plan, || read_full_diff(&w.workspace, &req, &options, seq, &ev_tx))
                        });
                    if options.active.strong_count() != 0 {
                        let _ = ev_tx.send_blocking(EngineEvent::FullDiffLoaded { seq, result });
                    }
                }
                Command::FetchSocPtData { seq, req } => {
                    let result = ensure_workspace(&mut ws, &config)
                        .map_err(|e| format!("SAS 工作区尚未就绪: {e}"))
                        .and_then(|_| {
                            let w = ws.as_ref().ok_or("SAS 工作区尚未就绪")?;
                            let has_filter = req.denom_filter.as_deref().is_some_and(|s| !s.trim().is_empty())
                                || req.event_filter.as_deref().is_some_and(|s| !s.trim().is_empty());
                            let may_rebind = req.denom_filter.as_deref().is_some_and(|s| s.contains(['%', '&', '(']))
                                || req.event_filter.as_deref().is_some_and(|s| s.contains(['%', '&', '(']));
                            let plan = if has_filter {
                                AccessPlan::exclusive()
                            } else {
                                let mut p = w.library_map.borrow().read(&req.denom_lib, &req.denom_ds);
                                let map = w.library_map.borrow();
                                map.add(&mut p, &req.event_lib, &req.event_ds, false);
                                map.add(&mut p, "WORK", "_SI_TFL_TMP", true);
                                p
                            };
                            w.access.with_access(plan, || {
                                if !may_rebind {
                                    return read_socpt_data(&w.workspace, &w.language, &req);
                                }
                                let old = w.library_map.take();
                                let res = read_socpt_data(&w.workspace, &w.language, &req);
                                let libraries = query_libraries(Some(w));
                                if libraries.is_err() || old.directories != w.library_map.borrow().directories {
                                    let _ = ev_tx.send_blocking(EngineEvent::LibraryMappingChanged(libraries));
                                }
                                res
                            })
                        });
                    let _ = ev_tx.send_blocking(EngineEvent::SocPtDataLoaded { seq, result });
                }
                Command::FetchShiftData { seq, req } => {
                    let result = ensure_workspace(&mut ws, &config)
                        .map_err(|e| format!("SAS 工作区尚未就绪: {e}"))
                        .and_then(|_| {
                            let w = ws.as_ref().ok_or("SAS 工作区尚未就绪")?;
                            let has_filter = req.denom_filter.as_deref().is_some_and(|s| !s.trim().is_empty())
                                || req.data_filter.as_deref().is_some_and(|s| !s.trim().is_empty());
                            let may_rebind = req.denom_filter.as_deref().is_some_and(|s| s.contains(['%', '&', '(']))
                                || req.data_filter.as_deref().is_some_and(|s| s.contains(['%', '&', '(']));
                            let plan = if has_filter {
                                AccessPlan::exclusive()
                            } else {
                                let mut p = w.library_map.borrow().read(&req.denom_lib, &req.denom_ds);
                                let map = w.library_map.borrow();
                                map.add(&mut p, &req.data_lib, &req.data_ds, false);
                                map.add(&mut p, "WORK", "_SI_TFL_TMP", true);
                                p
                            };
                            w.access.with_access(plan, || {
                                if !may_rebind {
                                    return read_shift_data(&w.workspace, &w.language, &req);
                                }
                                let old = w.library_map.take();
                                let res = read_shift_data(&w.workspace, &w.language, &req);
                                let libraries = query_libraries(Some(w));
                                if libraries.is_err() || old.directories != w.library_map.borrow().directories {
                                    let _ = ev_tx.send_blocking(EngineEvent::LibraryMappingChanged(libraries));
                                }
                                res
                            })
                        });
                    let _ = ev_tx.send_blocking(EngineEvent::ShiftDataLoaded { seq, result });
                }
                Command::FetchChgBaseData { seq, req } => {
                    let result = ensure_workspace(&mut ws, &config)
                        .map_err(|e| format!("SAS 工作区尚未就绪: {e}"))
                        .and_then(|_| {
                            let w = ws.as_ref().ok_or("SAS 工作区尚未就绪")?;
                            let has_filter = req.denom_filter.as_deref().is_some_and(|s| !s.trim().is_empty())
                                || req.data_filter.as_deref().is_some_and(|s| !s.trim().is_empty());
                            let may_rebind = req.denom_filter.as_deref().is_some_and(|s| s.contains(['%', '&', '(']))
                                || req.data_filter.as_deref().is_some_and(|s| s.contains(['%', '&', '(']));
                            let plan = if has_filter {
                                AccessPlan::exclusive()
                            } else {
                                let mut p = w.library_map.borrow().read(&req.denom_lib, &req.denom_ds);
                                let map = w.library_map.borrow();
                                map.add(&mut p, &req.data_lib, &req.data_ds, false);
                                map.add(&mut p, "WORK", "_SI_TFL_TMP", true);
                                p
                            };
                            w.access.with_access(plan, || {
                                if !may_rebind {
                                    return read_chg_base_data(&w.workspace, &w.language, &req);
                                }
                                let old = w.library_map.take();
                                let res = read_chg_base_data(&w.workspace, &w.language, &req);
                                let libraries = query_libraries(Some(w));
                                if libraries.is_err() || old.directories != w.library_map.borrow().directories {
                                    let _ = ev_tx.send_blocking(EngineEvent::LibraryMappingChanged(libraries));
                                }
                                res
                            })
                        });
                    let _ = ev_tx.send_blocking(EngineEvent::ChgBaseDataLoaded { seq, result });
                }
                Command::FetchBaselineData { seq, req } => {
                    let result = ensure_workspace(&mut ws, &config)
                        .map_err(|e| format!("SAS 工作区尚未就绪: {e}"))
                        .and_then(|_| {
                            let w = ws.as_ref().ok_or("SAS 工作区尚未就绪")?;
                            let src_filter = req.data_source.as_ref().and_then(|s| s.data_filter.as_deref());
                            let has_filter = req.denom_filter.as_deref().is_some_and(|s| !s.trim().is_empty())
                                || src_filter.is_some_and(|s| !s.trim().is_empty());
                            let may_rebind = req.denom_filter.as_deref().is_some_and(|s| s.contains(['%', '&', '(']))
                                || src_filter.is_some_and(|s| s.contains(['%', '&', '(']));
                            let plan = if has_filter {
                                AccessPlan::exclusive()
                            } else {
                                let mut p = w.library_map.borrow().read(&req.denom_lib, &req.denom_ds);
                                let map = w.library_map.borrow();
                                if let Some(ref src) = req.data_source {
                                    map.add(&mut p, &src.data_lib, &src.data_ds, false);
                                }
                                map.add(&mut p, "WORK", "_SI_TFL_TMP", true);
                                p
                            };
                            w.access.with_access(plan, || {
                                if !may_rebind {
                                    return read_baseline_data(&w.workspace, &w.language, &req);
                                }
                                let old = w.library_map.take();
                                let res = read_baseline_data(&w.workspace, &w.language, &req);
                                let libraries = query_libraries(Some(w));
                                if libraries.is_err() || old.directories != w.library_map.borrow().directories {
                                    let _ = ev_tx.send_blocking(EngineEvent::LibraryMappingChanged(libraries));
                                }
                                res
                            })
                        });
                    let _ = ev_tx.send_blocking(EngineEvent::BaselineDataLoaded { seq, result });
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
                    let mut kept = VecDeque::new();
                    while let Some(c) = deferred.pop_front() {
                        match c {
                            Command::FetchSocPtData { seq, .. } => {
                                let _ = ev_tx.send_blocking(EngineEvent::SocPtDataLoaded {
                                    seq,
                                    result: Err("已重置 SAS 连接，请重新生成".into()),
                                });
                            }
                            Command::FetchShiftData { seq, .. } => {
                                let _ = ev_tx.send_blocking(EngineEvent::ShiftDataLoaded {
                                    seq,
                                    result: Err("已重置 SAS 连接，请重新生成".into()),
                                });
                            }
                            Command::FetchChgBaseData { seq, .. } => {
                                let _ = ev_tx.send_blocking(EngineEvent::ChgBaseDataLoaded {
                                    seq,
                                    result: Err("已重置 SAS 连接，请重新生成".into()),
                                });
                            }
                            Command::FetchBaselineData { seq, .. } => {
                                let _ = ev_tx.send_blocking(EngineEvent::BaselineDataLoaded {
                                    seq,
                                    result: Err("已重置 SAS 连接，请重新生成".into()),
                                });
                            }
                            Command::LoadDataset { .. }
                            | Command::LoadDatasetPage { .. }
                            | Command::LoadLibrary { .. }
                            | Command::LoadCompletionCatalog { .. }
                            | Command::LoadDatasetColumns { .. }
                            | Command::RefreshLibraries
                            | Command::CacheLibrary { .. }
                            | Command::RestoreLibrary { .. }
                            | Command::SasfilePin { .. }
                            | Command::ClearAllFastCache => {}
                            other => kept.push_back(other),
                        }
                    }
                    deferred = kept;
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
                        Some(w) => w.access.with_access(AccessPlan::read_all(), || query_library_datasets(&w.language, &lib)),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::LibraryMembers { lib, result });
                }
                Command::LoadCompletionCatalog { libs } => {
                    let result = match ws.as_ref() {
                        Some(w) => w.access.with_access(AccessPlan::read_all(), || query_completion_catalog(&w.language, libs.as_deref())),
                        None => Err("SAS 工作区尚未连接".into()),
                    };
                    let _ = ev_tx.send_blocking(EngineEvent::CompletionCatalogLoaded(result));
                }
                Command::LoadDatasetColumns { lib, name } => {
                    let result = match ws.as_ref() {
                        Some(w) => w.access.with_access(w.library_map.borrow().read(&lib, &name), || {
                            query_dataset_columns(&w.language, &lib, &name)
                        }),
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
                            emit_fast_cache_status(w, notice, true, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                libraries: None,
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
                            emit_fast_cache_status(w, notice, true, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                libraries: None,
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
                            emit_fast_cache_status(w, notice, false, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                libraries: None,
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
                            emit_fast_cache_status(w, notice, true, &ev_tx);
                        }
                        None => {
                            let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
                                libraries: None,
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
        // 发送端直接关闭也要先确认工作区关闭，不能只丢弃 COM 引用。
        if let Some(w) = ws.take() { w.close(); }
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
        library_map: Default::default(),
        cached_libs: HashMap::new(),
        access: SessionAccess::new(PROCESS_CLAIMS.clone()),
        user_set_listing_gpath: false,
    })
}

// 同步 Submit 的返回值只有在确认同步模式后才能用于判断执行结束，包括内部元数据查询。
fn synchronous_mode(language: &IDispatch) -> Result<(), String> {
    if com::put_property(language, "Async", Var::boolean(false)).is_ok()
        || matches!(com::get_property(language, "Async").and_then(|v| v.as_bool()), Ok(false))
    {
        Ok(())
    } else {
        Err("无法确认 SAS 语言服务已恢复同步模式".into())
    }
}

struct AsyncGuard<'a>(Option<&'a IDispatch>);

impl AsyncGuard<'_> {
    fn restore(mut self) -> Result<(), String> {
        synchronous_mode(self.0.take().expect("active async guard"))
    }
}

impl Drop for AsyncGuard<'_> {
    fn drop(&mut self) {
        if let Some(language) = self.0 { let _ = synchronous_mode(language); }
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
    Skipped,
    Shutdown,
    Lost(String),
}

fn submit_error(error: String, completed: bool, probe: impl FnOnce() -> Result<(), String>,
    events: &AsyncSender<EngineEvent>) -> SubmitExit {
    // COM 异常不代表服务端未收到请求；LanguageService 属性可读也不是完成回执。
    // 未确认结束时只关闭旧会话，不再提交探针或重播程序。普通 SAS ERROR 仍走正常完成路径。
    if !completed {
        return SubmitExit::Lost(format!("SAS 提交异常，未确认程序已结束：{error}"));
    }
    if let Err(e) = probe() {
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
    if skip_cancelled_submit(epoch, current, ev_tx) { return SubmitExit::Skipped; }
    // Submit 可能在报错前已修改 LIBNAME。只在结束后查询成功时才恢复已知映射。
    *w.library_map.get_mut() = LibraryMap::default();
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
        let async_guard = AsyncGuard(Some(&w.language));
        let submit_guard = SubmitGuard(sub.signal());

        com::pump_messages();
        sub.signal().begin_submit();
        if let Err(e) = com::call_method(&w.language, "Submit", &[user_code_arg(code)]) {
            let completed = sub.signal().is_done();
            drop(submit_guard);
            let restored = async_guard.restore();
            if let Some(collector) = &ods_collector {
                let _ = collector.end_run();
            }
            if let Some(collector) = &data_mem_collector {
                let _ = collector.end_run();
            }
            return submit_error(e, completed, || {
                restored?;
                com::get_property(&w.workspace, "LanguageService")?.as_dispatch().map(|_| ())
            }, ev_tx);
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
        let restored = async_guard.restore();
        com::pump_messages();
        let ods_events = ods_collector.map(|c| c.end_run()).unwrap_or_default();
        let has_mem_sub = data_mem_collector.is_some();
        let mem_events = data_mem_collector.map(|c| c.end_run()).unwrap_or_default();

        if shutdown_requested {
            return SubmitExit::Shutdown;
        }
        if let Err(e) = restored { return SubmitExit::Lost(e); }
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
        if let Err(e) = synchronous_mode(&w.language) {
            if let Some(collector) = &ods_collector { let _ = collector.end_run(); }
            if let Some(collector) = &data_mem_collector { let _ = collector.end_run(); }
            return SubmitExit::Lost(format!("未提交 SAS 程序：{e}"));
        }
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
                // 同步调用抛出异常，没有正常返回或 SubmitComplete 可证明程序已经结束。
                return SubmitExit::Lost(format!("SAS 同步提交异常，未确认程序已结束：{e}"));
            }
        }
        SubmitExit::Done
    }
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
                | EngineEvent::LibraryMappingChanged(_)
                | EngineEvent::LibrariesReset { .. }
                | EngineEvent::LibraryMembers { .. }
                | EngineEvent::CompletionCatalogLoaded(_)
                | EngineEvent::DatasetColumnsLoaded { .. }
                | EngineEvent::SocPtDataLoaded { .. }
                | EngineEvent::ShiftDataLoaded { .. }
                | EngineEvent::ChgBaseDataLoaded { .. }
                | EngineEvent::BaselineDataLoaded { .. }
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
mod tests;
