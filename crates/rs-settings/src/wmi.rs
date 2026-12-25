//! Questions to WMI, which knows things Windows tells nowhere else.

use std::collections::HashMap;

use anyhow::{Result, bail};
use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, CoSetProxyBlanket, CoTaskMemFree, EOAC_NONE,
            RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
        },
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::{VARIANT, VariantToStringAlloc},
        Wmi::{
            IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
            WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_FLAG_UPDATE_ONLY, WBEM_GENERIC_FLAG_TYPE,
            WbemLocator,
        },
    },
    core::{BSTR, HSTRING, PCWSTR},
};

/// Longer than anything here should take, in milliseconds.
const PATIENCE: i32 = 20_000;

pub type Object = HashMap<&'static str, String>;

fn connect(space: &str) -> Result<IWbemServices> {
    // SAFETY: plain COM calls with valid arguments. The blanket lets the service act for us.
    unsafe {
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let none = BSTR::new();
        let services =
            locator.ConnectServer(&BSTR::from(space), &none, &none, &none, 0, &none, None)?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )?;
        Ok(services)
    }
}

fn text(object: &IWbemClassObject, name: &str) -> String {
    let mut value = VARIANT::default();
    let name = HSTRING::from(name);
    // SAFETY: the name outlives the call. The text is copied, then released.
    unsafe {
        if object.Get(PCWSTR(name.as_ptr()), 0, &mut value, None, None).is_err() {
            return String::new();
        }
        let Ok(text) = VariantToStringAlloc(&value) else { return String::new() };
        let copy = String::from_utf16_lossy(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        copy
    }
}

/// The wanted fields of everything `class` has, as texts. `rest` may be a condition.
pub fn query(space: &str, class: &str, fields: &[&'static str], rest: &str) -> Result<Vec<Object>> {
    let services = connect(space)?;
    let question = format!("SELECT {} FROM {class} {rest}", fields.join(","));
    let mut found = Vec::new();
    // SAFETY: plain COM calls; the array takes one object at a time.
    unsafe {
        let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
        let answers = services.ExecQuery(&BSTR::from("WQL"), &BSTR::from(question), flags, None)?;
        loop {
            let (mut objects, mut count) = ([None], 0);
            answers.Next(PATIENCE, &mut objects, &mut count).ok()?;
            let [Some(object)] = &objects else { break };
            found.push(fields.iter().map(|field| (*field, text(object, field))).collect());
        }
    }
    Ok(found)
}

/// Changes a number of the one object that fits `rest`. Mostly needs administrator rights.
pub fn change(space: &str, class: &str, rest: &str, field: &str, value: i32) -> Result<()> {
    let services = connect(space)?;
    let question = format!("SELECT * FROM {class} {rest}");
    let field = HSTRING::from(field);
    // SAFETY: plain COM calls; the array takes one object, and the name outlives the call.
    unsafe {
        let flags = WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY;
        let answers = services.ExecQuery(&BSTR::from("WQL"), &BSTR::from(question), flags, None)?;
        let (mut objects, mut count) = ([None], 0);
        answers.Next(PATIENCE, &mut objects, &mut count).ok()?;
        let [Some(object)] = &objects else { bail!("{class} has nothing like that") };
        object.Put(PCWSTR(field.as_ptr()), 0, &VARIANT::from(value), 0)?;
        let update = WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_UPDATE_ONLY.0);
        services.PutInstance(object, update, None, None)?;
    }
    Ok(())
}

/// Like [`query`], with an empty list if WMI does not know the class.
pub fn list(space: &str, class: &str, fields: &[&'static str], rest: &str) -> Vec<Object> {
    query(space, class, fields, rest).unwrap_or_else(|error| {
        tracing::debug!(%error, class, "WMI has no answer");
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_knows_itself() {
        // SAFETY: COM for this test thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            )
        };
        let found =
            query(r"ROOT\CIMV2", "Win32_OperatingSystem", &["Caption", "BuildNumber"], "").unwrap();
        assert!(found[0]["Caption"].contains("Windows"));
        assert!(found[0]["BuildNumber"].parse::<u32>().unwrap() >= 22000);
        assert!(list(r"ROOT\CIMV2", "Win32_Nonsense", &["Name"], "").is_empty());
    }
}
