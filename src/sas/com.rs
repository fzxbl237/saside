//! 极简 COM 后期绑定（IDispatch）封装，用于驱动本机 SAS 9.4 对象管理器。

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{DISP_E_PARAMNOTFOUND, VARIANT_BOOL};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CLSIDFromProgID, COINIT_APARTMENTTHREADED, CoCreateInstance,
    CoInitializeEx, CoUninitialize, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT,
    DISPATCH_PROPERTYPUTREF, DISPPARAMS, EXCEPINFO, IDispatch,
};
use windows::Win32::System::Ole::{
    SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
};
use windows::Win32::System::Variant::{
    VARIANT, VARIANT_0_0, VT_ARRAY, VT_BOOL, VT_BSTR, VT_DISPATCH, VT_EMPTY, VT_ERROR, VT_I4,
    VT_NULL, VT_UNKNOWN, VT_VARIANT, VariantClear, VariantToBoolean, VariantToInt32,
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::SAFEARRAYBOUND;
    use windows::Win32::System::Ole::{SafeArrayCreate, SafeArrayPutElement};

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
}
