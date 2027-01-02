//! 会话库映射与表级访问租约控制。

use super::*;

#[derive(Default)]
pub(super) struct LibraryMap {
    pub(super) directories: HashMap<String, Arc<str>>,
    // 无单一目录的库只能在同一次映射快照内按逻辑名配对 LOAD / CLOSE。
    pub(super) generation: Arc<()>,
}

impl LibraryMap {
    pub(super) fn refresh(&mut self, log: Result<String, String>) -> Result<Vec<LibraryInfo>, String> {
        // 目录树可以保留旧名称；协调器在任何查询失败后都不能复用旧映射。
        *self = Self::default();
        let rows = parse_library_rows(&log?)?;
        let mut groups = HashMap::<Arc<str>, String>::new();
        let mut libraries = Vec::with_capacity(rows.len());
        for (name, mapping) in rows {
            let alias_group = mapping.map(|(_, dir)| {
                self.directories.insert(name.clone(), dir.clone());
                groups.entry(dir).or_insert_with(|| name.clone()).clone()
            });
            libraries.push(LibraryInfo { name, alias_group });
        }
        Ok(libraries)
    }
}

// 只协调本进程，不代替 SAS 文件锁。不同连接报告相同路径也保守合并，
// 不以主机名、用户或 libref 区分可能共享的存储。路径键仅存于引擎内存，不派生 Debug。
#[derive(Default)]
pub(super) struct AccessPlan {
    pub(super) tables: HashMap<(Arc<str>, String), bool>, // true = 写；别名或重复访问只占一项
    pub(super) read_all: bool,
    pub(super) unknown_generation: Option<Arc<()>>,
    pub(super) exclusive: bool,
    pub(super) program: bool,
}

impl AccessPlan {
    pub(super) fn exclusive() -> Self { Self { exclusive: true, ..Self::default() } }
    pub(super) fn read_all() -> Self { Self { read_all: true, ..Self::default() } }

    pub(super) fn conflicts(&self, other: &Self) -> bool {
        self.exclusive || other.exclusive || (self.program && other.program)
            || (self.read_all && other.tables.values().any(|w| *w))
            || (other.read_all && self.tables.values().any(|w| *w))
            || self.tables.iter().any(|(key, write)| {
                other.tables.get(key).is_some_and(|other_write| *write || *other_write)
            })
    }
}

impl LibraryMap {
    pub(super) fn add(&self, plan: &mut AccessPlan, lib: &str, name: &str, write: bool) {
        let dir = self.directories.get(&lib.to_ascii_uppercase());
        if let Some(dir) = dir && name.is_ascii() && valid_sas_name(name) {
            *plan.tables.entry((dir.clone(), name.to_ascii_uppercase())).or_default() |= write;
        } else if write {
            plan.exclusive = true;
        } else {
            // 未知来源可能是任意表的别名，只与读兼容，不视为独立资源。
            plan.read_all = true;
            plan.unknown_generation = Some(self.generation.clone());
        }
    }

    pub(super) fn read(&self, lib: &str, name: &str) -> AccessPlan {
        let mut plan = AccessPlan::default();
        self.add(&mut plan, lib, name, false);
        plan
    }

    pub(super) fn browse(&self, lib: &str, name: &str, filter: Option<&str>, page: bool) -> AccessPlan {
        // 筛选表达式可执行 SAS 函数或宏，覆盖临时表创建、重试、读取和清理全过程。
        if filter.is_some_and(|s| !s.trim().is_empty()) { return AccessPlan::exclusive(); }
        let mut plan = self.read(lib, name);
        if page { self.add(&mut plan, "WORK", "_SI_PG_TMP", true); }
        plan
    }

    pub(super) fn comparison(&self, req: &crate::diff::CompareRequest) -> AccessPlan {
        let mut plan = self.read(&req.base_lib, &req.base_name);
        self.add(&mut plan, &req.comp_lib, &req.comp_name, false);
        plan
    }

    pub(super) fn submission(&self, code: &str) -> (AccessPlan, bool) {
        let evidence = crate::lineage::execution_access(code);
        let mut plan = AccessPlan { program: true, ..Default::default() };
        if let Some(tables) = evidence.tables {
            for (table, write) in tables { self.add(&mut plan, &table.lib, &table.name, write); }
        } else {
            plan.exclusive = true;
        }
        (plan, evidence.session_lock)
    }
}

#[derive(PartialEq, Eq)]
pub(super) enum Occupancy { Active, Pin, Manual, Unconfirmed }

pub(super) struct Claim {
    plan: AccessPlan,
    kind: Occupancy,
}

pub(super) type Claims = Arc<Mutex<HashMap<u64, Claim>>>;
pub(super) static PROCESS_CLAIMS: LazyLock<Claims> = LazyLock::new(Claims::default);

pub(super) struct Lease {
    claims: Claims,
    id: u64,
}

impl Lease {
    // 不能用重绑后同名表的 CLOSE 回执释放旧目录的占用。
    pub(super) fn same_read_target(&self, plan: &AccessPlan) -> bool {
        self.claims.lock().unwrap().get(&self.id).is_some_and(|c| {
            c.plan.tables == plan.tables && match (c.plan.read_all, plan.read_all) {
                (false, false) => !plan.tables.is_empty(),
                (true, true) => c.plan.unknown_generation.as_ref().zip(plan.unknown_generation.as_ref())
                    .is_some_and(|(old, new)| Arc::ptr_eq(old, new)),
                _ => false,
            }
        })
    }

    pub(super) fn set_kind(&self, kind: Occupancy) {
        if let Some(claim) = self.claims.lock().unwrap().get_mut(&self.id) { claim.kind = kind; }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut claims = self.claims.lock().unwrap();
        if claims.get(&self.id).is_some_and(|c| c.kind != Occupancy::Unconfirmed) {
            claims.remove(&self.id);
        }
    }
}

pub(super) struct SessionAccess {
    pub(super) claims: Claims,
    pub(super) running: Option<Lease>,
    // 用户源码显式 LOCK / SASFILE 的生存期可能超过本次运行。仅本会话可继续串行使用。
    pub(super) manual: Option<Lease>,
    pub(super) pins: HashMap<(String, String), Lease>,
}

impl SessionAccess {
    pub(super) fn new(claims: Claims) -> Self {
        Self { claims, running: None, manual: None, pins: HashMap::new() }
    }

    // 一次检查和登记整个集合，绝不持 Mutex 调 COM、等待用户释放常驻表或发送回执。
    pub(super) fn acquire(&self, plan: AccessPlan) -> Result<Lease, String> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut claims = self.claims.lock().unwrap();
        for (&id, claim) in claims.iter() {
            if self.manual.as_ref().is_some_and(|guard| guard.id == id) { continue; }
            if plan.conflicts(&claim.plan) {
                return Err(match claim.kind {
                    Occupancy::Active => "数据集访问冲突：IDE 正在使用相关资源，请稍后重试",
                    Occupancy::Pin => "数据集访问冲突：请先释放 SASFILE 常驻表，再重试写入或无法确定范围的操作",
                    Occupancy::Manual => "数据集访问冲突：其他会话执行过 LOCK 或 SASFILE，请先关闭该会话",
                    Occupancy::Unconfirmed => "旧 SAS 会话关闭未确认，相关数据集已隔离。请确认旧会话已终止后重启 IDE",
                }.into());
            }
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        claims.insert(id, Claim { plan, kind: Occupancy::Active });
        Ok(Lease { claims: self.claims.clone(), id })
    }

    pub(super) fn with_access<T>(&self, plan: AccessPlan, operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let _lease = self.acquire(plan)?;
        operation()
    }

    pub(super) fn begin_submit(&mut self, map: &LibraryMap, code: &str, epoch: u64, current: &AtomicU64,
        events: &AsyncSender<EngineEvent>) -> Option<bool> {
        let (plan, manual) = map.submission(code);
        if skip_cancelled_submit(epoch, current, events) { return None; }
        match self.acquire(plan) {
            Ok(lease) => {
                self.running = Some(lease);
                Some(manual)
            }
            Err(e) => {
                let _ = events.send_blocking(EngineEvent::RunFailed(format!("未提交 SAS 程序：{e}")));
                None
            }
        }
    }

    pub(super) fn finish_submit(&mut self, exit: &SubmitExit, manual: bool) {
        match exit {
            SubmitExit::Done if manual && self.manual.is_none() => {
                self.manual = self.running.take();
                if let Some(lease) = &self.manual { lease.set_kind(Occupancy::Manual); }
            }
            SubmitExit::Done | SubmitExit::Skipped => self.running = None,
            // 停止请求、断线和引擎退出均不证明服务器已释放文件，等 Workspace.Close。
            SubmitExit::Shutdown | SubmitExit::Lost(_) => {}
        }
    }

    pub(super) fn update_pin(&mut self, key: (String, String), plan: AccessPlan, load: bool,
        execute: impl FnOnce(&str) -> Result<String, String>) -> Result<(), String> {
        if let Some(pin) = self.pins.get(&key) {
            if load { return Err("表已登记常驻，请先释放 SASFILE 再重新加载".into()); }
            if !pin.same_read_target(&plan) {
                return Err("SASFILE 的库映射已变化或不可用，原占用仍保留，请刷新逻辑库或重置会话".into());
            }
        }
        let lease = self.acquire(plan)?;
        let result = confirmed_internal_step("SASFILE", execute);
        if load {
            // 即使回执丢失，服务器也可能已经 LOAD。保留 CLOSE 入口和原物理表占用。
            lease.set_kind(Occupancy::Pin);
            self.pins.insert(key, lease);
        } else if result.is_ok() {
            self.pins.remove(&key);
        }
        result.map_err(|e| format!("{e}；占用未确认解除，请释放 SASFILE 或重置会话"))
    }

    pub(super) fn close_confirmed(&mut self) {
        self.running = None;
        self.manual = None;
        self.pins.clear();
    }
}

impl Drop for SessionAccess {
    fn drop(&mut self) {
        // Close 失败或线程异常退出：保留冲突记录直至进程结束，重连不继承也不能绕过它。
        for lease in self.running.iter().chain(self.manual.iter()).chain(self.pins.values()) {
            lease.set_kind(Occupancy::Unconfirmed);
        }
    }
}

