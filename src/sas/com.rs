//! 极简 COM 后期绑定（IDispatch）封装，用于驱动本机 SAS 9.4 对象管理器。

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering, fence};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{
    DISP_E_PARAMNOTFOUND, E_NOINTERFACE, E_POINTER, S_OK, VARIANT_BOOL,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSIDFromProgID, COINIT_APARTMENTTHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT,
    DISPATCH_PROPERTYPUTREF, DISPPARAMS, EXCEPINFO, IConnectionPoint, IConnectionPointContainer,
    IDispatch, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    IEnumVARIANT, SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetDim,
    SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0_0, VT_ARRAY, VT_BOOL, VT_BSTR, VT_BYREF, VT_DISPATCH, VT_EMPTY, VT_ERROR,
    VT_I2, VT_I4, VT_I8, VT_NULL, VT_R4, VT_R8, VT_UI1, VT_UNKNOWN, VT_VARIANT, VariantClear,
    VariantToBoolean, VariantToDouble, VariantToInt32,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT,
    SW_SHOWNORMAL, TranslateMessage,
};
use windows::core::{BSTR, GUID, HRESULT, IUnknown, Interface as _, PCWSTR, w};

#[derive(Clone, Debug, PartialEq)]
pub enum RawCell {
    Number(f64),
    Text(String),
    Missing,
}

const DISPID_PROPERTYPUT: i32 = -3;

pub fn init_com() -> Result<(), String> {
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_ok() {
        Ok(())
    } else {
        Err(format!("CoInitializeEx 失败 (HRESULT 0x{:08X})", hr.0))
    }
}

pub fn uninit_com() {
    unsafe { CoUninitialize() };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 拥有所有权的 VARIANT，Drop 时调用 VariantClear 释放 BSTR / IDispatch 引用。
#[repr(transparent)]
pub struct Var(VARIANT);

impl Var {
    fn zeroed() -> Self {
        // VARIANT 全零即 VT_EMPTY，是合法的初始状态。
        Var(unsafe { std::mem::zeroed() })
    }

    fn raw(&mut self) -> &mut VARIANT_0_0 {
        unsafe {
            let ptr = &mut self.0.Anonymous.Anonymous as *mut ManuallyDrop<VARIANT_0_0>;
            &mut *ptr.cast::<VARIANT_0_0>()
        }
    }

    pub fn i4(value: i32) -> Self {
        let mut v = Self::zeroed();
        let inner = v.raw();
        inner.vt = VT_I4;
        inner.Anonymous.lVal = value;
        v
    }

    /// 跳过位于参数列表中间的可选实参，不能用 VT_EMPTY 代替。
    pub fn missing() -> Self {
        let mut v = Self::zeroed();
        let inner = v.raw();
        inner.vt = VT_ERROR;
        inner.Anonymous.scode = DISP_E_PARAMNOTFOUND.0;
        v
    }

    pub fn boolean(value: bool) -> Self {
        let mut v = Self::zeroed();
        let inner = v.raw();
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal = VARIANT_BOOL(if value { -1 } else { 0 });
        v
    }

    pub fn bstr(s: &str) -> Self {
        let mut v = Self::zeroed();
        let inner = v.raw();
        inner.vt = VT_BSTR;
        inner.Anonymous.bstrVal = ManuallyDrop::new(BSTR::from(s));
        v
    }

    pub fn dispatch(d: &IDispatch) -> Self {
        let mut v = Self::zeroed();
        let inner = v.raw();
        inner.vt = VT_DISPATCH;
        inner.Anonymous.pdispVal = ManuallyDrop::new(Some(d.clone()));
        v
    }

    pub fn unknown(u: &IUnknown) -> Self {
        let mut v = Self::zeroed();
        let inner = v.raw();
        inner.vt = VT_UNKNOWN;
        inner.Anonymous.punkVal = ManuallyDrop::new(Some(u.clone()));
        v
    }

    /// 生成一份独立的副本，供每次 Invoke 使用（Invoke 不会消耗参数，但为保持所有权简单，这里复制一份）。
    fn dup(&self) -> Self {
        let inner = unsafe { &self.0.Anonymous.Anonymous };
        let vt = inner.vt.0;
        if vt == VT_I4.0 {
            Self::i4(unsafe { inner.Anonymous.lVal })
        } else if vt == VT_ERROR.0 && unsafe { inner.Anonymous.scode } == DISP_E_PARAMNOTFOUND.0 {
            Self::missing()
        } else if vt == VT_BOOL.0 {
            Self::boolean(unsafe { inner.Anonymous.boolVal.0 != 0 })
        } else if vt == VT_BSTR.0 {
            let s = unsafe { String::from_utf16_lossy(&inner.Anonymous.bstrVal) };
            Self::bstr(&s)
        } else if vt == VT_DISPATCH.0 {
            match unsafe { &*inner.Anonymous.pdispVal } {
                Some(d) => Self::dispatch(d),
                None => Self::empty(),
            }
        } else if vt == VT_UNKNOWN.0 {
            match unsafe { &*inner.Anonymous.punkVal } {
                Some(u) => Self::unknown(u),
                None => Self::empty(),
            }
        } else {
            Self::empty()
        }
    }

    fn empty() -> Self {
        Self::zeroed()
    }

    pub fn as_bstr(&self) -> Option<String> {
        unsafe {
            let inner = &self.0.Anonymous.Anonymous;
            if inner.vt.0 != VT_BSTR.0 {
                return None;
            }
            Some(String::from_utf16_lossy(&inner.Anonymous.bstrVal))
        }
    }

    pub fn as_i32(&self) -> Result<i32, String> {
        unsafe { VariantToInt32(&self.0) }.map_err(|e| format!("无法读取 COM 整数: {e}"))
    }

    pub fn as_bool(&self) -> Result<bool, String> {
        unsafe { VariantToBoolean(&self.0) }.map(|v| v.as_bool())
            .map_err(|e| format!("无法读取 COM 布尔值: {e}"))
    }

    /// ADO GetRows 返回二维 SAFEARRAY(VARIANT)，第一维是列，第二维是行。
    pub fn formatted_rows(&self, columns: usize, max_rows: usize) -> Result<Vec<Vec<String>>, String> {
        let inner = unsafe { &self.0.Anonymous.Anonymous };
        if inner.vt.0 != (VT_ARRAY.0 | VT_VARIANT.0) {
            return Err(format!("GetRows 未返回行集 (VT={})", inner.vt.0));
        }
        // 数组由 self 持有，SafeArrayGetElement 复制的每个 VARIANT 由局部 Var 释放。
        let array = unsafe { inner.Anonymous.parray };
        if array.is_null() || unsafe { SafeArrayGetDim(array) } != 2 {
            return Err("GetRows 返回的行集维度不正确".into());
        }
        let bounds = |dim| -> windows::core::Result<_> {
            unsafe { Ok(SafeArrayGetLBound(array, dim)?..=SafeArrayGetUBound(array, dim)?) }
        };
        let fields = bounds(1).map_err(|e| format!("无法读取列范围: {e}"))?;
        let records = bounds(2).map_err(|e| format!("无法读取行范围: {e}"))?;
        if fields.clone().count() != columns || records.is_empty() || records.clone().count() > max_rows {
            return Err("GetRows 返回的行数或列数与请求不符".into());
        }
        let mut rows = Vec::new();
        for r in records {
            let mut row = Vec::with_capacity(columns);
            for c in fields.clone() {
                let mut cell = Var::zeroed();
                unsafe { SafeArrayGetElement(array, [c, r].as_ptr(), (&raw mut cell.0).cast()) }
                    .map_err(|e| format!("读取单元格失败: {e}"))?;
                match unsafe { cell.0.Anonymous.Anonymous.vt } {
                    VT_NULL | VT_EMPTY => row.push(String::new()),
                    VT_BSTR => row.push(cell.as_bstr().unwrap()),
                    vt => return Err(format!("SAS 未返回格式化文本 (VT={})", vt.0)),
                }
            }
            rows.push(row);
        }
        Ok(rows)
    }

    /// 读取 ADO GetRows 的原始类型单元格（不启用 `SAS Formats="_ALL_"`），保留 `f64` 全精度。
    pub fn raw_rows(&self, columns: usize, max_rows: usize) -> Result<Vec<Vec<RawCell>>, String> {
        let inner = unsafe { &self.0.Anonymous.Anonymous };
        if inner.vt.0 != (VT_ARRAY.0 | VT_VARIANT.0) {
            return Err(format!("GetRows 未返回行集 (VT={})", inner.vt.0));
        }
        let array = unsafe { inner.Anonymous.parray };
        if array.is_null() || unsafe { SafeArrayGetDim(array) } != 2 {
            return Err("GetRows 返回的行集维度不正确".into());
        }
        let bounds = |dim| -> windows::core::Result<_> {
            unsafe { Ok(SafeArrayGetLBound(array, dim)?..=SafeArrayGetUBound(array, dim)?) }
        };
        let fields = bounds(1).map_err(|e| format!("无法读取列范围: {e}"))?;
        let records = bounds(2).map_err(|e| format!("无法读取行范围: {e}"))?;
        if fields.clone().count() != columns || records.is_empty() || records.clone().count() > max_rows {
            return Err("GetRows 返回的行数或列数与请求不符".into());
        }
        let mut rows = Vec::with_capacity(records.clone().count());
        for r in records {
            let mut row = Vec::with_capacity(columns);
            for c in fields.clone() {
                let mut cell = Var::zeroed();
                unsafe { SafeArrayGetElement(array, [c, r].as_ptr(), (&raw mut cell.0).cast()) }
                    .map_err(|e| format!("读取单元格失败: {e}"))?;
                let c_inner = unsafe { &cell.0.Anonymous.Anonymous };
                match c_inner.vt {
                    VT_NULL | VT_EMPTY => row.push(RawCell::Missing),
                    VT_R8 => row.push(RawCell::Number(unsafe { c_inner.Anonymous.dblVal })),
                    VT_R4 => row.push(RawCell::Number(unsafe { c_inner.Anonymous.fltVal } as f64)),
                    VT_I4 => row.push(RawCell::Number(unsafe { c_inner.Anonymous.lVal } as f64)),
                    VT_I2 => row.push(RawCell::Number(unsafe { c_inner.Anonymous.iVal } as f64)),
                    VT_I8 => row.push(RawCell::Number(unsafe { c_inner.Anonymous.llVal } as f64)),
                    VT_BSTR => row.push(RawCell::Text(cell.as_bstr().unwrap_or_default())),
                    _ => {
                        if let Ok(v) = unsafe { VariantToDouble(&cell.0) } {
                            row.push(RawCell::Number(v));
                        } else if let Some(s) = cell.as_bstr() {
                            row.push(RawCell::Text(s));
                        } else {
                            return Err(format!("不支持的 SAS 单元格类型 (VT={})", c_inner.vt.0));
                        }
                    }
                }
            }
            rows.push(row);
        }
        Ok(rows)
    }

    pub fn as_dispatch(&self) -> Result<IDispatch, String> {
        unsafe {
            let inner = &self.0.Anonymous.Anonymous;
            let vt = inner.vt.0;
            if vt == VT_DISPATCH.0 {
                return (&*inner.Anonymous.pdispVal)
                    .clone()
                    .ok_or_else(|| "COM 对象指针为空".to_string());
            }
            if vt == VT_UNKNOWN.0 {
                let unk = (&*inner.Anonymous.punkVal)
                    .clone()
                    .ok_or_else(|| "COM 对象指针为空".to_string())?;
                return unk
                    .cast::<IDispatch>()
                    .map_err(|e| format!("COM 对象不支持 IDispatch: {e}"));
            }
            Err(format!("期望 COM 对象 (VT_DISPATCH/VT_UNKNOWN)，实际 VT={vt}"))
        }
    }

    pub fn as_unknown(&self) -> Result<IUnknown, String> {
        unsafe {
            let inner = &self.0.Anonymous.Anonymous;
            let vt = inner.vt.0;
            if vt == VT_UNKNOWN.0 {
                return (&*inner.Anonymous.punkVal)
                    .clone()
                    .ok_or_else(|| "COM IUnknown 指针为空".to_string());
            }
            if vt == VT_DISPATCH.0 {
                let disp = (&*inner.Anonymous.pdispVal)
                    .clone()
                    .ok_or_else(|| "COM IDispatch 指针为空".to_string())?;
                return disp
                    .cast::<IUnknown>()
                    .map_err(|e| format!("IDispatch 转 IUnknown 失败: {e}"));
            }
            Err(format!("期望 COM 对象 (VT_UNKNOWN/VT_DISPATCH)，实际 VT={vt}"))
        }
    }
}

impl Drop for Var {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

pub fn create_dispatch(prog_id: &str) -> Result<IDispatch, String> {
    let prog_w = wide(prog_id);
    let clsid = unsafe { CLSIDFromProgID(PCWSTR(prog_w.as_ptr())) }
        .map_err(|e| format!("未找到 COM 组件 {prog_id}: {e}"))?;
    unsafe { CoCreateInstance::<_, IDispatch>(&clsid, None::<&IUnknown>, CLSCTX_INPROC_SERVER) }
        .map_err(|e| format!("创建 COM 对象 {prog_id} 失败: {e}"))
}

fn dispid(obj: &IDispatch, name: &str) -> Result<i32, String> {
    let name_w = wide(name);
    let mut id = 0i32;
    let null_guid = GUID::zeroed();
    unsafe {
        obj.GetIDsOfNames(&null_guid, &PCWSTR(name_w.as_ptr()), 1, 0, &mut id)
            .map_err(|e| format!("SAS 接口缺少成员 {name}: {e}"))?;
    }
    Ok(id)
}

/// 取出 EXCEPINFO 中由 SAS 分配的 BSTR，读取后释放，避免泄漏。
fn take_bstr(slot: &mut ManuallyDrop<BSTR>) -> String {
    let old = std::mem::replace(slot, unsafe { std::mem::zeroed() });
    let bstr = ManuallyDrop::into_inner(old);
    let text = String::from_utf16_lossy(&bstr);
    drop(bstr);
    text
}

/// 解析 COM 异常信息。`DISP_E_EXCEPTION` 的真实原因在 EXCEPINFO 中，
/// 而 HRESULT 本身只显示为笼统的 "Exception occurred."。
fn take_excep_info(excep: &mut EXCEPINFO) -> String {
    if let Some(fill) = excep.pfnDeferredFillIn {
        unsafe { let _ = fill(excep); }
    }
    let source = take_bstr(&mut excep.bstrSource);
    let description = take_bstr(&mut excep.bstrDescription);
    let help_file = take_bstr(&mut excep.bstrHelpFile);
    let wcode = excep.wCode;
    let scode = excep.scode;
    let help_ctx = excep.dwHelpContext;

    let mut parts = Vec::new();
    if !description.trim().is_empty() {
        parts.push(description.trim().to_string());
    }
    if !source.trim().is_empty() {
        parts.push(format!("来源: {}", source.trim()));
    }
    if wcode != 0 {
        parts.push(format!("wCode: {wcode}"));
    }
    if scode != 0 {
        parts.push(format!("scode: 0x{:08X}", scode as u32));
    }
    if !help_file.trim().is_empty() {
        parts.push(format!("帮助: {}#{}", help_file.trim(), help_ctx));
    }
    parts.join("; ")
}

fn invoke_raw(
    obj: &IDispatch,
    name: &str,
    flags: windows::Win32::System::Com::DISPATCH_FLAGS,
    args: &[Var],
) -> Result<Var, String> {
    let id = dispid(obj, name)?;
    // IDispatch::Invoke 的实参按逆序放入 DISPPARAMS。
    let mut argv: Vec<Var> = args.iter().rev().map(|a| a.dup()).collect();
    let params = DISPPARAMS {
        rgvarg: if argv.is_empty() {
            std::ptr::null_mut()
        } else {
            argv.as_mut_ptr() as *mut VARIANT
        },
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: argv.len() as u32,
        cNamedArgs: 0,
    };
    let mut result = Var::zeroed();
    let mut excep: EXCEPINFO = unsafe { std::mem::zeroed() };
    let null_guid = GUID::zeroed();
    let hr = unsafe {
        obj.Invoke(
            id,
            &null_guid,
            0,
            flags,
            &params,
            Some(&mut result.0),
            Some(&mut excep),
            None,
        )
    };
    // argv 在此处析构并释放各自的 VARIANT。
    match hr {
        Ok(()) => Ok(result),
        Err(e) => {
            let detail = take_excep_info(&mut excep);
            drop(result);
            if detail.is_empty() {
                Err(format!("调用 SAS 成员 {name} 失败: {e}"))
            } else {
                Err(format!("调用 SAS 成员 {name} 失败: {detail} ({e})"))
            }
        }
    }
}

pub fn get_property(obj: &IDispatch, name: &str) -> Result<Var, String> {
    invoke_raw(obj, name, DISPATCH_PROPERTYGET, &[])
}

/// 枚举 COM 集合（通过 `_NewEnum` / `DISPID_NEWENUM = -4` 返回 `IEnumVARIANT`）中的 `IDispatch` 元素。
pub fn enum_dispatches(collection: &IDispatch) -> Result<Vec<IDispatch>, String> {
    const DISPID_NEWENUM: i32 = -4;
    let enum_var = match get_property(collection, "_NewEnum") {
        Ok(v) => v,
        Err(_) => {
            let params = DISPPARAMS::default();
            let mut result = Var::zeroed();
            let mut excep: EXCEPINFO = unsafe { std::mem::zeroed() };
            let null_guid = GUID::zeroed();
            let hr = unsafe {
                collection.Invoke(
                    DISPID_NEWENUM,
                    &null_guid,
                    0,
                    DISPATCH_PROPERTYGET,
                    &params,
                    Some(&mut result.0),
                    Some(&mut excep),
                    None,
                )
            };
            match hr {
                Ok(()) => result,
                Err(e) => {
                    let detail = take_excep_info(&mut excep);
                    drop(result);
                    return Err(if detail.is_empty() {
                        format!("调用 COM _NewEnum 失败: {e}")
                    } else {
                        format!("调用 COM _NewEnum 失败: {detail} ({e})")
                    });
                }
            }
        }
    };
    let enumerator: IEnumVARIANT = enum_var
        .as_unknown()?
        .cast::<IEnumVARIANT>()
        .map_err(|e| format!("COM 枚举器不支持 IEnumVARIANT: {e}"))?;
    let mut items = Vec::new();
    loop {
        let mut buf: [VARIANT; 1] = [unsafe { std::mem::zeroed() }];
        let mut fetched = 0u32;
        let hr = unsafe { enumerator.Next(&mut buf, &mut fetched) };
        if hr.is_err() || fetched == 0 {
            let _ = Var(buf[0].clone());
            break;
        }
        let item = Var(std::mem::replace(&mut buf[0], unsafe { std::mem::zeroed() }));
        if let Ok(disp) = item.as_dispatch() {
            items.push(disp);
        }
    }
    Ok(items)
}

pub fn put_property(obj: &IDispatch, name: &str, mut value: Var) -> Result<(), String> {
    let id = dispid(obj, name)?;
    let flags = if value.raw().vt == VT_DISPATCH { DISPATCH_PROPERTYPUTREF } else { DISPATCH_PROPERTYPUT };
    let mut argv = [value];
    let mut named = DISPID_PROPERTYPUT;
    let params = DISPPARAMS {
        rgvarg: argv.as_mut_ptr() as *mut VARIANT,
        rgdispidNamedArgs: &mut named,
        cArgs: 1,
        cNamedArgs: 1,
    };
    let mut result = Var::zeroed();
    let mut excep: EXCEPINFO = unsafe { std::mem::zeroed() };
    let null_guid = GUID::zeroed();
    let hr = unsafe {
        obj.Invoke(
            id,
            &null_guid,
            0,
            flags,
            &params,
            Some(&mut result.0),
            Some(&mut excep),
            None,
        )
    };
    match hr {
        Ok(()) => Ok(()),
        Err(e) => {
            let detail = take_excep_info(&mut excep);
            drop(result);
            if detail.is_empty() {
                Err(format!("设置 SAS 属性 {name} 失败: {e}"))
            } else {
                Err(format!("设置 SAS 属性 {name} 失败: {detail} ({e})"))
            }
        }
    }
}

pub fn call_method(obj: &IDispatch, name: &str, args: &[Var]) -> Result<Var, String> {
    invoke_raw(obj, name, DISPATCH_METHOD | DISPATCH_PROPERTYGET, args)
}

/// 在当前 STA 线程泵送待处理的 Win32/COM 消息，确保异步回调能够及时触发。
pub fn pump_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 在当前 STA 线程等待消息到达或超时，兼顾 COM 回调低延迟响应与轮询节流。
pub fn wait_for_messages(timeout_ms: u32) {
    unsafe {
        let _ = MsgWaitForMultipleObjects(None, false, timeout_ms, QS_ALLINPUT);
    }
}

// 来自 sas.tlb：LanguageService_1_2 默认事件源为 CILanguageEvents_1_1（派生自 CILanguageEvents）。
const IID_CILANGUAGE_EVENTS: GUID = GUID::from_u128(0xedbf0702_8b5a_11d0_9f3e_00a024bb830c);
const IID_CILANGUAGE_EVENTS_1_1: GUID = GUID::from_u128(0x66660702_8b5a_11d0_9f3e_00a024bb830c);

#[repr(C)]
struct CILanguageEventsVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    proc_start: unsafe extern "system" fn(*mut c_void, *mut u16) -> HRESULT,
    submit_complete: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
    proc_complete: unsafe extern "system" fn(*mut c_void, *mut u16) -> HRESULT,
    datastep_start: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    datastep_complete: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    step_error: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    globalstmt_complete: unsafe extern "system" fn(*mut c_void, *mut u16) -> HRESULT,
    globalstmt_error: unsafe extern "system" fn(*mut c_void, *mut u16) -> HRESULT,
}

/// 异步 Submit 完成状态信号，由 `CILanguageEvents::SubmitComplete` 置位。
/// 通过 `active` 门控忽略同步 `metadata_log` 等非异步提交触发的回调。
pub struct SubmitSignal {
    active: AtomicBool,
    done: AtomicBool,
    sasrc: AtomicI32,
}

impl SubmitSignal {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            done: AtomicBool::new(false),
            sasrc: AtomicI32::new(0),
        }
    }

    pub fn begin_submit(&self) {
        self.done.store(false, Ordering::SeqCst);
        self.active.store(true, Ordering::SeqCst);
    }

    pub fn end_submit(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    #[allow(dead_code)]
    pub fn sasrc(&self) -> i32 {
        self.sasrc.load(Ordering::Acquire)
    }
}

#[repr(C)]
struct LanguageEventSink {
    vtbl: &'static CILanguageEventsVtbl,
    ref_count: AtomicU32,
    signal: Arc<SubmitSignal>,
}

static LANGUAGE_EVENTS_VTBL: CILanguageEventsVtbl = CILanguageEventsVtbl {
    query_interface: sink_query_interface,
    add_ref: sink_add_ref,
    release: sink_release,
    proc_start: sink_proc_event,
    submit_complete: sink_submit_complete,
    proc_complete: sink_proc_event,
    datastep_start: sink_void_event,
    datastep_complete: sink_void_event,
    step_error: sink_void_event,
    globalstmt_complete: sink_proc_event,
    globalstmt_error: sink_proc_event,
};

impl LanguageEventSink {
    fn new_raw(signal: Arc<SubmitSignal>) -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtbl: &LANGUAGE_EVENTS_VTBL,
            ref_count: AtomicU32::new(1),
            signal,
        }))
    }
}

unsafe extern "system" fn sink_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        unsafe { *ppv = std::ptr::null_mut() };
        return E_NOINTERFACE;
    }
    let iid = unsafe { *riid };
    if iid == IUnknown::IID || iid == IID_CILANGUAGE_EVENTS || iid == IID_CILANGUAGE_EVENTS_1_1 {
        unsafe {
            sink_add_ref(this);
            *ppv = this;
        }
        S_OK
    } else {
        unsafe { *ppv = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn sink_add_ref(this: *mut c_void) -> u32 {
    let sink = unsafe { &*(this as *const LanguageEventSink) };
    sink.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn sink_release(this: *mut c_void) -> u32 {
    let sink = unsafe { &*(this as *const LanguageEventSink) };
    let prev = sink.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut LanguageEventSink)) };
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn sink_submit_complete(this: *mut c_void, sasrc: i32) -> HRESULT {
    let sink = unsafe { &*(this as *const LanguageEventSink) };
    if sink.signal.active.load(Ordering::Acquire) {
        sink.signal.sasrc.store(sasrc, Ordering::Release);
        sink.signal.done.store(true, Ordering::Release);
    }
    S_OK
}

unsafe extern "system" fn sink_proc_event(_this: *mut c_void, _procname: *mut u16) -> HRESULT {
    S_OK
}

unsafe extern "system" fn sink_void_event(_this: *mut c_void) -> HRESULT {
    S_OK
}

/// 持有 `CILanguageEvents_1_1` / `CILanguageEvents` 连接点订阅，在工作区生命周期内复用，Drop 时自动调用 `Unadvise`。
pub struct LanguageEventSubscription {
    cp: IConnectionPoint,
    cookie: u32,
    signal: Arc<SubmitSignal>,
}

impl LanguageEventSubscription {
    pub fn attach(language: &IDispatch) -> Result<Self, String> {
        let container: IConnectionPointContainer = language
            .cast()
            .map_err(|e| format!("LanguageService 不支持 IConnectionPointContainer: {e}"))?;
        let cp = unsafe {
            container
                .FindConnectionPoint(&IID_CILANGUAGE_EVENTS_1_1)
                .or_else(|_| container.FindConnectionPoint(&IID_CILANGUAGE_EVENTS))
        }
        .map_err(|e| format!("未找到 CILanguageEvents 连接点: {e}"))?;
        let signal = Arc::new(SubmitSignal::new());
        let raw = LanguageEventSink::new_raw(signal.clone());
        // 移交初始引用计数 1 给 IUnknown；Advise 内部会再次 AddRef。
        let sink = unsafe { IUnknown::from_raw(raw.cast()) };
        let cookie = unsafe { cp.Advise(&sink) }
            .map_err(|e| format!("注册 CILanguageEvents 回调失败: {e}"))?;
        Ok(Self { cp, cookie, signal })
    }

    pub fn signal(&self) -> &Arc<SubmitSignal> {
        &self.signal
    }
}

impl Drop for LanguageEventSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.cp.Unadvise(self.cookie);
        }
    }
}

/// 读取 COM 回调传入的 BSTR 裸指针但不释放其所有权。
fn bstr_ptr_to_string(ptr: *mut u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let bstr = ManuallyDrop::new(unsafe { BSTR::from_raw(ptr.cast()) });
    String::from_utf16_lossy(&bstr)
}

// 来自 sas.tlb：ODS_1_2 默认事件源为 CIODSFileEvents_1_1（派生自 CIODSFileEvents）。
const IID_CIODS_FILE_EVENTS: GUID = GUID::from_u128(0x055d93c0_67da_11d4_87ba_00c04f422c57);
const IID_CIODS_FILE_EVENTS_1_1: GUID = GUID::from_u128(0x891fe3a3_e72a_403d_addf_69404500a2ac);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OdsFileEvent {
    pub dest: String,
    pub sub_type: String,
    pub path: String,
}

/// 收集单次 SAS 运行期间由 `CIODSFileEvents` 上报的输出文件路径。
pub struct OdsFileCollector {
    active: AtomicBool,
    files: Mutex<Vec<OdsFileEvent>>,
}

impl OdsFileCollector {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            files: Mutex::new(Vec::new()),
        }
    }

    pub fn begin_run(&self) {
        if let Ok(mut files) = self.files.lock() {
            files.clear();
        }
        self.active.store(true, Ordering::SeqCst);
    }

    pub fn end_run(&self) -> Vec<OdsFileEvent> {
        self.active.store(false, Ordering::SeqCst);
        self.files
            .lock()
            .map(|mut files| std::mem::take(&mut *files))
            .unwrap_or_default()
    }
}

#[repr(C)]
struct CIODSFileEventsVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    file_open: unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16, i16, *mut u16) -> HRESULT,
    file_close: unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16, i16, *mut u16) -> HRESULT,
    directory_begin: unsafe extern "system" fn(*mut c_void, i32, i32, *mut u16, *mut u16) -> HRESULT,
    directory_end: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT,
    output_element: unsafe extern "system" fn(*mut c_void, i32, *mut u16, *mut u16, i16, *mut u16) -> HRESULT,
    anchor_element: unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16, i32, *mut u16, *mut u16) -> HRESULT,
    ods_complete: unsafe extern "system" fn(*mut c_void) -> HRESULT,
}

#[repr(C)]
struct OdsFileSink {
    vtbl: &'static CIODSFileEventsVtbl,
    ref_count: AtomicU32,
    collector: Arc<OdsFileCollector>,
}

static ODS_FILE_EVENTS_VTBL: CIODSFileEventsVtbl = CIODSFileEventsVtbl {
    query_interface: ods_sink_query_interface,
    add_ref: ods_sink_add_ref,
    release: ods_sink_release,
    file_open: ods_sink_record_file,
    file_close: ods_sink_record_file,
    directory_begin: ods_sink_dir_begin,
    directory_end: ods_sink_dir_end,
    output_element: ods_sink_output_element,
    anchor_element: ods_sink_anchor_element,
    ods_complete: ods_sink_complete,
};

impl OdsFileSink {
    fn new_raw(collector: Arc<OdsFileCollector>) -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtbl: &ODS_FILE_EVENTS_VTBL,
            ref_count: AtomicU32::new(1),
            collector,
        }))
    }
}

unsafe extern "system" fn ods_sink_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        unsafe { *ppv = std::ptr::null_mut() };
        return E_NOINTERFACE;
    }
    let iid = unsafe { *riid };
    if iid == IUnknown::IID || iid == IID_CIODS_FILE_EVENTS || iid == IID_CIODS_FILE_EVENTS_1_1 {
        unsafe {
            ods_sink_add_ref(this);
            *ppv = this;
        }
        S_OK
    } else {
        unsafe { *ppv = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn ods_sink_add_ref(this: *mut c_void) -> u32 {
    let sink = unsafe { &*(this as *const OdsFileSink) };
    sink.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn ods_sink_release(this: *mut c_void) -> u32 {
    let sink = unsafe { &*(this as *const OdsFileSink) };
    let prev = sink.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut OdsFileSink)) };
        0
    } else {
        prev - 1
    }
}

unsafe extern "system" fn ods_sink_record_file(
    this: *mut c_void,
    dest: *mut u16,
    sub_type: *mut u16,
    _stream_type: i16,
    path_name: *mut u16,
) -> HRESULT {
    let sink = unsafe { &*(this as *const OdsFileSink) };
    if sink.collector.active.load(Ordering::Acquire) {
        let path = bstr_ptr_to_string(path_name);
        if !path.trim().is_empty() {
            let dest = bstr_ptr_to_string(dest);
            let sub_type = bstr_ptr_to_string(sub_type);
            if let Ok(mut files) = sink.collector.files.lock() {
                files.push(OdsFileEvent { dest, sub_type, path });
            }
        }
    }
    S_OK
}

unsafe extern "system" fn ods_sink_dir_begin(
    _this: *mut c_void,
    _dir_id: i32,
    _parent_id: i32,
    _name: *mut u16,
    _label: *mut u16,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn ods_sink_dir_end(_this: *mut c_void, _dir_id: i32) -> HRESULT {
    S_OK
}

unsafe extern "system" fn ods_sink_output_element(
    _this: *mut c_void,
    _dir_id: i32,
    _name: *mut u16,
    _label: *mut u16,
    _element_type: i16,
    _output_template: *mut u16,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn ods_sink_anchor_element(
    _this: *mut c_void,
    _dest: *mut u16,
    _sub_type: *mut u16,
    _dir_id: i32,
    _href: *mut u16,
    _label: *mut u16,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn ods_sink_complete(_this: *mut c_void) -> HRESULT {
    S_OK
}

/// 持有 `CIODSFileEvents_1_1` / `CIODSFileEvents` 连接点订阅，Drop 时自动 `Unadvise`。
pub struct OdsFileSubscription {
    cp: IConnectionPoint,
    cookie: u32,
    collector: Arc<OdsFileCollector>,
}

impl OdsFileSubscription {
    pub fn attach(ods: &IDispatch) -> Result<Self, String> {
        let container: IConnectionPointContainer = ods
            .cast()
            .map_err(|e| format!("ODS 不支持 IConnectionPointContainer: {e}"))?;
        let cp = unsafe {
            container
                .FindConnectionPoint(&IID_CIODS_FILE_EVENTS_1_1)
                .or_else(|_| container.FindConnectionPoint(&IID_CIODS_FILE_EVENTS))
        }
        .map_err(|e| format!("未找到 CIODSFileEvents 连接点: {e}"))?;
        let collector = Arc::new(OdsFileCollector::new());
        let raw = OdsFileSink::new_raw(collector.clone());
        let sink = unsafe { IUnknown::from_raw(raw.cast()) };
        let cookie = unsafe { cp.Advise(&sink) }
            .map_err(|e| format!("注册 CIODSFileEvents 回调失败: {e}"))?;
        Ok(Self { cp, cookie, collector })
    }

    pub fn collector(&self) -> &Arc<OdsFileCollector> {
        &self.collector
    }
}

impl Drop for OdsFileSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.cp.Unadvise(self.cookie);
        }
    }
}

/// `CIDataServiceMemEvents` (IUnknown-derived, `sas.tlb`)
const IID_CIDATA_SERVICE_MEM_EVENTS: GUID =
    GUID::from_u128(0xa6154464_9383_11d2_b94d_00c04f8198c6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataMemberEventKind {
    Create,
    Replace,
    Delete,
    Rename,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataMemberEvent {
    pub kind: DataMemberEventKind,
    pub lib: String,
    pub member: String,
}

pub struct DataMemberCollector {
    active: AtomicBool,
    events: Mutex<Vec<DataMemberEvent>>,
}

impl DataMemberCollector {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            events: Mutex::new(Vec::new()),
        }
    }

    pub fn begin_run(&self) {
        if let Ok(mut events) = self.events.lock() {
            events.clear();
        }
        self.active.store(true, Ordering::SeqCst);
    }

    pub fn end_run(&self) -> Vec<DataMemberEvent> {
        self.active.store(false, Ordering::SeqCst);
        self.events
            .lock()
            .map(|mut events| std::mem::take(&mut *events))
            .unwrap_or_default()
    }

    fn record(&self, kind: DataMemberEventKind, lib: String, member: String) {
        if !self.active.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut events) = self.events.lock() {
            events.push(DataMemberEvent { kind, lib, member });
        }
    }
}

#[repr(C)]
struct CIDataServiceMemEventsVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    member_create: unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> HRESULT,
    member_delete: unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> HRESULT,
    member_replace: unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> HRESULT,
    member_rename: unsafe extern "system" fn(*mut c_void, *mut u16, *mut u16) -> HRESULT,
}

#[repr(C)]
struct DataMemberSink {
    vtbl: &'static CIDataServiceMemEventsVtbl,
    ref_count: AtomicU32,
    collector: Arc<DataMemberCollector>,
}

static DATA_MEMBER_EVENTS_VTBL: CIDataServiceMemEventsVtbl = CIDataServiceMemEventsVtbl {
    query_interface: data_mem_sink_query_interface,
    add_ref: data_mem_sink_add_ref,
    release: data_mem_sink_release,
    member_create: data_mem_sink_member_create,
    member_delete: data_mem_sink_member_delete,
    member_replace: data_mem_sink_member_replace,
    member_rename: data_mem_sink_member_rename,
};

impl DataMemberSink {
    fn new_raw(collector: Arc<DataMemberCollector>) -> *mut Self {
        Box::into_raw(Box::new(Self {
            vtbl: &DATA_MEMBER_EVENTS_VTBL,
            ref_count: AtomicU32::new(1),
            collector,
        }))
    }
}

unsafe extern "system" fn data_mem_sink_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    if riid.is_null() {
        unsafe { *ppv = std::ptr::null_mut() };
        return E_NOINTERFACE;
    }
    let iid = unsafe { *riid };
    if iid == IUnknown::IID || iid == IID_CIDATA_SERVICE_MEM_EVENTS {
        unsafe {
            data_mem_sink_add_ref(this);
            *ppv = this;
        }
        S_OK
    } else {
        unsafe { *ppv = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn data_mem_sink_add_ref(this: *mut c_void) -> u32 {
    let sink = unsafe { &*(this as *const DataMemberSink) };
    sink.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn data_mem_sink_release(this: *mut c_void) -> u32 {
    let sink = unsafe { &*(this as *const DataMemberSink) };
    let prev = sink.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        fence(Ordering::Acquire);
        unsafe { drop(Box::from_raw(this as *mut DataMemberSink)) };
        0
    } else {
        prev - 1
    }
}

unsafe fn data_mem_sink_record(
    this: *mut c_void,
    kind: DataMemberEventKind,
    lib: *mut u16,
    member: *mut u16,
) -> HRESULT {
    let sink = unsafe { &*(this as *const DataMemberSink) };
    let lib = bstr_ptr_to_string(lib);
    let member = bstr_ptr_to_string(member);
    sink.collector.record(kind, lib, member);
    S_OK
}

unsafe extern "system" fn data_mem_sink_member_create(
    this: *mut c_void,
    lib: *mut u16,
    member: *mut u16,
) -> HRESULT {
    unsafe { data_mem_sink_record(this, DataMemberEventKind::Create, lib, member) }
}

unsafe extern "system" fn data_mem_sink_member_delete(
    this: *mut c_void,
    lib: *mut u16,
    member: *mut u16,
) -> HRESULT {
    unsafe { data_mem_sink_record(this, DataMemberEventKind::Delete, lib, member) }
}

unsafe extern "system" fn data_mem_sink_member_replace(
    this: *mut c_void,
    lib: *mut u16,
    member: *mut u16,
) -> HRESULT {
    unsafe { data_mem_sink_record(this, DataMemberEventKind::Replace, lib, member) }
}

unsafe extern "system" fn data_mem_sink_member_rename(
    this: *mut c_void,
    lib: *mut u16,
    member: *mut u16,
) -> HRESULT {
    unsafe { data_mem_sink_record(this, DataMemberEventKind::Rename, lib, member) }
}

/// 持有 `CIDataServiceMemEvents` 连接点订阅，Drop 时自动 `Unadvise`。
/// 必须保留 `_data_service` 引用：SAS 在 `DataService` 释放后会停止派发成员事件。
pub struct DataMemberSubscription {
    cp: IConnectionPoint,
    cookie: u32,
    _data_service: IDispatch,
    collector: Arc<DataMemberCollector>,
}

impl DataMemberSubscription {
    pub fn attach(data_service: IDispatch) -> Result<Self, String> {
        let container: IConnectionPointContainer = data_service
            .cast()
            .map_err(|e| format!("DataService 不支持 IConnectionPointContainer: {e}"))?;
        let cp = unsafe { container.FindConnectionPoint(&IID_CIDATA_SERVICE_MEM_EVENTS) }
            .map_err(|e| format!("未找到 CIDataServiceMemEvents 连接点: {e}"))?;
        let collector = Arc::new(DataMemberCollector::new());
        let raw = DataMemberSink::new_raw(collector.clone());
        let sink = unsafe { IUnknown::from_raw(raw.cast()) };
        let cookie = unsafe { cp.Advise(&sink) }
            .map_err(|e| format!("注册 CIDataServiceMemEvents 回调失败: {e}"))?;
        Ok(Self {
            cp,
            cookie,
            _data_service: data_service,
            collector,
        })
    }

    pub fn collector(&self) -> &Arc<DataMemberCollector> {
        &self.collector
    }
}

impl Drop for DataMemberSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.cp.Unadvise(self.cookie);
        }
    }
}

fn invoke_with_raw_args(obj: &IDispatch, name: &str, argv: &mut [VARIANT]) -> Result<Var, String> {
    let id = dispid(obj, name)?;
    let params = DISPPARAMS {
        rgvarg: if argv.is_empty() {
            std::ptr::null_mut()
        } else {
            argv.as_mut_ptr()
        },
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: argv.len() as u32,
        cNamedArgs: 0,
    };
    let mut result = Var::zeroed();
    let mut excep: EXCEPINFO = unsafe { std::mem::zeroed() };
    let null_guid = GUID::zeroed();
    let hr = unsafe {
        obj.Invoke(
            id,
            &null_guid,
            0,
            DISPATCH_METHOD,
            &params,
            Some(&mut result.0),
            Some(&mut excep),
            None,
        )
    };
    match hr {
        Ok(()) => Ok(result),
        Err(e) => {
            let detail = take_excep_info(&mut excep);
            drop(result);
            if detail.is_empty() {
                Err(format!("调用 SAS 成员 {name} 失败: {e}"))
            } else {
                Err(format!("调用 SAS 成员 {name} 失败: {detail} ({e})"))
            }
        }
    }
}

/// 通过 SAS `IFileService` + `IBinaryStream` 读取远程服务器上的输出文件字节。
pub fn read_remote_file(
    workspace: &IDispatch,
    remote_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let file_service = get_property(workspace, "FileService")?.as_dispatch()?;

    // AssignFileref(RequestedName, AccessMethodOrDevice, ExternalFile, HostOptions, out AssignedName)
    let mut assigned_raw: *mut u16 = std::ptr::null_mut();
    let mut assigned_var = Var::zeroed();
    {
        let inner = assigned_var.raw();
        inner.vt = VT_BYREF | VT_BSTR;
        inner.Anonymous.pbstrVal = (&raw mut assigned_raw).cast();
    }
    let req_name = Var::bstr("");
    let device = Var::bstr("DISK");
    let ext_file = Var::bstr(remote_path);
    let host_opts = Var::bstr("");
    // IDispatch::Invoke 实参按逆序排列。
    let mut argv = [
        assigned_var.0.clone(),
        host_opts.0.clone(),
        ext_file.0.clone(),
        device.0.clone(),
        req_name.0.clone(),
    ];
    let fileref_res = invoke_with_raw_args(&file_service, "AssignFileref", &mut argv);
    // 防止 assigned_var 在 Drop 时错误释放栈上指针。
    assigned_var.raw().vt = VT_EMPTY;
    let assigned_name = if assigned_raw.is_null() {
        String::new()
    } else {
        let bstr = unsafe { BSTR::from_raw(assigned_raw.cast()) };
        let s = String::from_utf16_lossy(&bstr);
        drop(bstr);
        s
    };
    let fileref = fileref_res?.as_dispatch()?;

    let result = (|| {
        const STREAM_OPEN_MODE_FOR_READING: i32 = 1;
        const CHUNK_SIZE: i32 = 65_536;
        let stream = call_method(&fileref, "OpenBinaryStream", &[Var::i4(STREAM_OPEN_MODE_FOR_READING)])?
            .as_dispatch()?;
        let read_res = (|| {
            let mut bytes = Vec::new();
            loop {
                let mut psa: *mut SAFEARRAY = unsafe { SafeArrayCreateVector(VT_UI1, 0, 0) };
                if psa.is_null() {
                    return Err("无法分配 SAFEARRAY 缓冲区".to_string());
                }
                let mut data_var = Var::zeroed();
                {
                    let inner = data_var.raw();
                    inner.vt = VT_BYREF | VT_ARRAY | VT_UI1;
                    inner.Anonymous.pparray = &raw mut psa;
                }
                let req_len = Var::i4(CHUNK_SIZE);
                let mut read_argv = [data_var.0.clone(), req_len.0.clone()];
                let call_res = invoke_with_raw_args(&stream, "Read", &mut read_argv);
                data_var.raw().vt = VT_EMPTY;
                if let Err(e) = call_res {
                    if !psa.is_null() {
                        unsafe { let _ = SafeArrayDestroy(psa); }
                    }
                    return Err(e);
                }
                let chunk_res = if psa.is_null() {
                    Ok(0usize)
                } else {
                    unsafe {
                        let lb = SafeArrayGetLBound(psa, 1);
                        let ub = SafeArrayGetUBound(psa, 1);
                        let out = match (lb, ub) {
                            (Ok(l), Ok(u)) if u >= l => {
                                let len = (u - l + 1) as usize;
                                if len > max_bytes.saturating_sub(bytes.len()) {
                                    Err(format!("输出文件超过 {} MiB，无法下载打开", max_bytes / (1024 * 1024)))
                                } else {
                                    let mut ptr: *mut c_void = std::ptr::null_mut();
                                    SafeArrayAccessData(psa, &mut ptr)
                                        .map_err(|e| format!("读取远程文件数据失败: {e}"))?;
                                    let slice = std::slice::from_raw_parts(ptr as *const u8, len);
                                    bytes.extend_from_slice(slice);
                                    let _ = SafeArrayUnaccessData(psa);
                                    Ok(len)
                                }
                            }
                            _ => Ok(0usize),
                        };
                        let _ = SafeArrayDestroy(psa);
                        out
                    }
                };
                if chunk_res? == 0 {
                    break;
                }
            }
            Ok(bytes)
        })();
        let _ = call_method(&stream, "Close", &[]);
        read_res
    })();

    if !assigned_name.is_empty() {
        let _ = call_method(&file_service, "DeassignFileref", &[Var::bstr(&assigned_name)]);
    }
    result
}

/// 调用 Windows 默认关联程序打开指定文件（如 RTF、PDF、XLSX、HTML、PNG 等）。
pub fn open_with_default_app(path: &Path) -> Result<(), String> {
    let path_w = wide(&path.to_string_lossy());
    let hinst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(path_w.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    let code = hinst.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        let reason = match code {
            2 => "找不到文件",
            3 => "找不到路径",
            5 => "拒绝访问",
            31 => "系统未配置该文件类型的默认打开方式",
            _ => "ShellExecuteW 调用失败",
        };
        Err(format!("{reason} (错误码 {code})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::SAFEARRAYBOUND;
    use windows::Win32::System::Ole::{SafeArrayCreate, SafeArrayPutElement};

    #[test]
    fn language_event_sink_handles_qi_refcount_and_submit_complete() {
        let signal = Arc::new(SubmitSignal::new());
        let raw = LanguageEventSink::new_raw(signal.clone()) as *mut c_void;
        let unknown_iid = GUID::from_u128(0x11111111_2222_3333_4444_555555555555);
        unsafe {
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(sink_query_interface(raw, &unknown_iid, std::ptr::null_mut()), E_POINTER);
            assert_eq!(sink_query_interface(raw, &unknown_iid, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            assert_eq!(sink_query_interface(raw, &IUnknown::IID, &mut out), S_OK);
            assert_eq!(out, raw);
            assert_eq!(sink_release(out), 1);

            assert_eq!(sink_query_interface(raw, &IID_CILANGUAGE_EVENTS, &mut out), S_OK);
            assert_eq!(out, raw);
            assert_eq!(sink_release(out), 1);

            assert_eq!(sink_query_interface(raw, &IID_CILANGUAGE_EVENTS_1_1, &mut out), S_OK);
            assert_eq!(out, raw);
            assert_eq!(sink_release(out), 1);

            // 非激活状态下（如同步 metadata_log），SubmitComplete 必须被忽略。
            assert_eq!(sink_submit_complete(raw, 99), S_OK);
            assert!(!signal.is_done());

            // 激活后应正常记录完成信号与返回码。
            signal.begin_submit();
            assert!(!signal.is_done());
            assert_eq!(sink_submit_complete(raw, 2), S_OK);
            assert!(signal.is_done());
            assert_eq!(signal.sasrc(), 2);

            signal.end_submit();
            signal.begin_submit();
            assert!(!signal.is_done());
            signal.end_submit();
            assert_eq!(sink_submit_complete(raw, 7), S_OK);
            assert!(!signal.is_done());

            assert_eq!(sink_release(raw), 0);
        }
    }

    #[test]
    fn ods_file_sink_handles_qi_gating_and_recording() {
        let collector = Arc::new(OdsFileCollector::new());
        let raw = OdsFileSink::new_raw(collector.clone()) as *mut c_void;
        let dest = wide("PRINTER");
        let sub = wide("PDF");
        let path = wide(r"C:\out\report.pdf");
        let mut dest_bstr = BSTR::from_wide(&dest[..dest.len() - 1]);
        let mut sub_bstr = BSTR::from_wide(&sub[..sub.len() - 1]);
        let mut path_bstr = BSTR::from_wide(&path[..path.len() - 1]);
        let unknown_iid = GUID::from_u128(0x22222222_3333_4444_5555_666666666666);
        unsafe {
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(ods_sink_query_interface(raw, &unknown_iid, std::ptr::null_mut()), E_POINTER);
            assert_eq!(ods_sink_query_interface(raw, &unknown_iid, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            assert_eq!(ods_sink_query_interface(raw, &IUnknown::IID, &mut out), S_OK);
            assert_eq!(ods_sink_release(out), 1);
            assert_eq!(ods_sink_query_interface(raw, &IID_CIODS_FILE_EVENTS, &mut out), S_OK);
            assert_eq!(ods_sink_release(out), 1);
            assert_eq!(ods_sink_query_interface(raw, &IID_CIODS_FILE_EVENTS_1_1, &mut out), S_OK);
            assert_eq!(ods_sink_release(out), 1);

            let dp = (&raw mut dest_bstr).cast::<*mut u16>().read();
            let sp = (&raw mut sub_bstr).cast::<*mut u16>().read();
            let pp = (&raw mut path_bstr).cast::<*mut u16>().read();
            // 非激活期不应记录。
            assert_eq!(ods_sink_record_file(raw, dp, sp, 1, pp), S_OK);
            assert!(collector.end_run().is_empty());

            // 激活后应记录并在 end_run 返回。
            collector.begin_run();
            assert_eq!(ods_sink_record_file(raw, dp, sp, 1, pp), S_OK);
            let files = collector.end_run();
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].dest, "PRINTER");
            assert_eq!(files[0].sub_type, "PDF");
            assert_eq!(files[0].path, r"C:\out\report.pdf");
            assert!(collector.end_run().is_empty());

            assert_eq!(ods_sink_release(raw), 0);
        }
    }

    #[test]
    fn data_member_sink_handles_qi_refcount_and_events() {
        let collector = Arc::new(DataMemberCollector::new());
        let raw = DataMemberSink::new_raw(collector.clone()) as *mut c_void;
        let lib = wide("WORK    ");
        let mem1 = wide("OUT1.DATA    ");
        let mem2 = wide("OUT2.DATA");
        let mut lib_bstr = BSTR::from_wide(&lib[..lib.len() - 1]);
        let mut mem1_bstr = BSTR::from_wide(&mem1[..mem1.len() - 1]);
        let mut mem2_bstr = BSTR::from_wide(&mem2[..mem2.len() - 1]);
        let unknown_iid = GUID::from_u128(0x33333333_4444_5555_6666_777777777777);
        unsafe {
            let mut out: *mut c_void = std::ptr::null_mut();
            assert_eq!(data_mem_sink_query_interface(raw, &unknown_iid, std::ptr::null_mut()), E_POINTER);
            assert_eq!(data_mem_sink_query_interface(raw, &unknown_iid, &mut out), E_NOINTERFACE);
            assert!(out.is_null());

            assert_eq!(data_mem_sink_query_interface(raw, &IUnknown::IID, &mut out), S_OK);
            assert_eq!(out, raw);
            assert_eq!(data_mem_sink_release(out), 1);

            assert_eq!(
                data_mem_sink_query_interface(raw, &IID_CIDATA_SERVICE_MEM_EVENTS, &mut out),
                S_OK
            );
            assert_eq!(out, raw);
            assert_eq!(data_mem_sink_release(out), 1);

            let lp = (&raw mut lib_bstr).cast::<*mut u16>().read();
            let m1 = (&raw mut mem1_bstr).cast::<*mut u16>().read();
            let m2 = (&raw mut mem2_bstr).cast::<*mut u16>().read();

            // 非激活期不应记录。
            assert_eq!(data_mem_sink_member_create(raw, lp, m1), S_OK);
            assert!(collector.end_run().is_empty());

            // 激活后应记录全部四类事件。
            collector.begin_run();
            assert_eq!(data_mem_sink_member_create(raw, lp, m1), S_OK);
            assert_eq!(data_mem_sink_member_replace(raw, lp, m1), S_OK);
            assert_eq!(data_mem_sink_member_delete(raw, lp, m1), S_OK);
            assert_eq!(data_mem_sink_member_rename(raw, lp, m2), S_OK);
            let events = collector.end_run();
            assert_eq!(
                events,
                vec![
                    DataMemberEvent {
                        kind: DataMemberEventKind::Create,
                        lib: "WORK    ".to_string(),
                        member: "OUT1.DATA    ".to_string(),
                    },
                    DataMemberEvent {
                        kind: DataMemberEventKind::Replace,
                        lib: "WORK    ".to_string(),
                        member: "OUT1.DATA    ".to_string(),
                    },
                    DataMemberEvent {
                        kind: DataMemberEventKind::Delete,
                        lib: "WORK    ".to_string(),
                        member: "OUT1.DATA    ".to_string(),
                    },
                    DataMemberEvent {
                        kind: DataMemberEventKind::Rename,
                        lib: "WORK    ".to_string(),
                        member: "OUT2.DATA".to_string(),
                    },
                ]
            );

            // end_run 之后不应再记录。
            assert_eq!(data_mem_sink_member_create(raw, lp, m2), S_OK);
            assert!(collector.end_run().is_empty());

            assert_eq!(data_mem_sink_release(raw), 0);
        }
    }

    #[test]
    fn formatted_rows_keep_column_order_and_reject_raw_numbers() {
        let bounds = [
            SAFEARRAYBOUND { cElements: 3, lLbound: 0 },
            SAFEARRAYBOUND { cElements: 2, lLbound: 0 },
        ];
        let array = unsafe { SafeArrayCreate(VT_VARIANT, 2, bounds.as_ptr()) };
        assert!(!array.is_null());
        let mut page = Var::zeroed();
        page.raw().vt = VT_ARRAY | VT_VARIANT;
        page.raw().Anonymous.parray = array;
        let put = |index: [i32; 2], value: Var| {
            unsafe { SafeArrayPutElement(array, index.as_ptr(), (&raw const value.0).cast()) }.unwrap();
        };
        put([0, 0], Var::bstr("01JAN2026"));
        put([2, 0], Var::bstr("中文,\"值\"\r\n下一行"));
        put([1, 1], Var::bstr("001"));
        let rows = page.formatted_rows(3, 2).unwrap();
        assert_eq!(rows[0], ["01JAN2026", "", "中文,\"值\"\r\n下一行"]);
        assert_eq!(rows[1], ["", "001", ""]);
        assert!(page.formatted_rows(2, 2).is_err());
        assert!(page.formatted_rows(3, 1).is_err());
        put([1, 1], Var::i4(1));
        assert!(page.formatted_rows(3, 2).is_err());
    }

    #[test]
    fn raw_rows_decodes_numbers_strings_and_missing() {
        let bounds = [
            SAFEARRAYBOUND { cElements: 3, lLbound: 0 },
            SAFEARRAYBOUND { cElements: 2, lLbound: 0 },
        ];
        let array = unsafe { SafeArrayCreate(VT_VARIANT, 2, bounds.as_ptr()) };
        assert!(!array.is_null());
        let mut page = Var::zeroed();
        page.raw().vt = VT_ARRAY | VT_VARIANT;
        page.raw().Anonymous.parray = array;
        let put = |index: [i32; 2], value: Var| {
            unsafe { SafeArrayPutElement(array, index.as_ptr(), (&raw const value.0).cast()) }.unwrap();
        };
        let mut r8 = Var::zeroed();
        r8.raw().vt = VT_R8;
        r8.raw().Anonymous.dblVal = 1.25;
        let mut null_v = Var::zeroed();
        null_v.raw().vt = VT_NULL;
        put([0, 0], Var::bstr("001"));
        put([1, 0], r8);
        put([2, 0], null_v);
        put([0, 1], Var::bstr("002"));
        put([1, 1], Var::i4(42));
        put([2, 1], Var::empty());
        let rows = page.raw_rows(3, 2).unwrap();
        assert_eq!(rows[0], [RawCell::Text("001".into()), RawCell::Number(1.25), RawCell::Missing]);
        assert_eq!(rows[1], [RawCell::Text("002".into()), RawCell::Number(42.0), RawCell::Missing]);
    }
}
