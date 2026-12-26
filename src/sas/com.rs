//! 极简 COM 后期绑定（IDispatch）封装，用于驱动本机 SAS 9.4 对象管理器。

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSIDFromProgID, COINIT_APARTMENTTHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT,
    DISPPARAMS, EXCEPINFO, IDispatch,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0_0, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_I4, VT_UNKNOWN, VariantClear,
};
use windows::core::{BSTR, GUID, IUnknown, Interface as _, PCWSTR};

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

    /// 生成一份独立的副本，供每次 Invoke 使用（Invoke 不会消耗参数，但为保持所有权简单，这里复制一份）。
    fn dup(&self) -> Self {
        let inner = unsafe { &self.0.Anonymous.Anonymous };
        let vt = inner.vt.0;
        if vt == VT_I4.0 {
            Self::i4(unsafe { inner.Anonymous.lVal })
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
            let unk = unsafe { &*inner.Anonymous.punkVal };
            match unk.as_ref().and_then(|u| u.cast::<IDispatch>().ok()) {
                Some(d) => Self::dispatch(&d),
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

pub fn put_property(obj: &IDispatch, name: &str, value: Var) -> Result<(), String> {
    let id = dispid(obj, name)?;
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
            DISPATCH_PROPERTYPUT,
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
