//! Fixed local namespaces only. No remote machine names, scripts or credentials.
use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
        },
        Ole::{
            SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetElemsize, SafeArrayGetLBound,
            SafeArrayGetUBound,
        },
        Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
        Variant::{VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I4, VT_R4, VT_UI1, VT_UI2, VT_UI4},
        Wmi::*,
    },
    core::{BSTR, HRESULT, PCWSTR, Result, w},
};

fn invalid() -> windows::core::Error {
    HRESULT(WBEM_E_INVALID_OBJECT.0).into()
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: initialization succeeded on this thread, including S_FALSE.
        unsafe { CoUninitialize() };
    }
}

pub(super) struct Session(IWbemServices, Apartment);

impl Session {
    pub(super) fn open() -> Result<Self> {
        Self::local(r"ROOT\WMI")
    }

    pub(super) fn libre_hardware_monitor() -> Result<Self> {
        Self::local(r"ROOT\LibreHardwareMonitor")
    }

    pub(super) fn storage() -> Result<Self> {
        Self::local(r"ROOT\Microsoft\Windows\Storage")
    }

    pub(super) fn cimv2() -> Result<Self> {
        Self::local(r"ROOT\CIMV2")
    }

    fn local(namespace: &'static str) -> Result<Self> {
        let none = BSTR::new();
        // SAFETY: COM objects stay on the caller's thread. Fields drop in
        // declaration order so COM is released before its apartment.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let guard = Apartment;
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let service = locator.ConnectServer(
                &BSTR::from(namespace),
                &none,
                &none,
                &none,
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &none,
                None,
            )?;
            CoSetProxyBlanket(
                &service,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;
            Ok(Self(service, guard))
        }
    }

    pub(super) fn query(&self, query: &str) -> Result<Vec<Row>> {
        // SAFETY: only built-in WQL statements. Require object paths for
        // instance method calls and reject a partial enumeration.
        let rows = unsafe {
            self.0.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(query),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY | WBEM_FLAG_ENSURE_LOCATABLE,
                None,
            )?
        };
        let mut result = Vec::new();
        for _ in 0..32 {
            let mut batch = [const { None }; 16];
            let mut count = 0;
            // SAFETY: Next uses the slice length for its requested row count.
            let code = unsafe { rows.Next(500, &mut batch, &mut count) };
            code.ok()?;
            if code.0 == WBEM_S_TIMEDOUT.0 || count as usize > batch.len() {
                return Err(invalid());
            }
            for item in batch.into_iter().take(count as usize) {
                result.push(Row(item.ok_or_else(invalid)?));
            }
            if code.0 == WBEM_S_FALSE.0 || count == 0 {
                return Ok(result);
            }
        }
        Err(invalid())
    }

    pub(super) fn one(&self, query: &str) -> Result<Row> {
        let mut rows = self.query(query)?;
        if rows.len() != 1 {
            return Err(invalid());
        }
        Ok(rows.remove(0))
    }

    pub(super) fn method(&self, name: &'static str) -> Result<Method<'_>> {
        let class = format!("Lenovo_{name}");
        let path = self
            .one(&format!("SELECT * FROM {class}"))?
            .text(w!("__RELPATH"))?;
        self.instance_method(&class, name, path)
    }

    // Only the monitor instance we have just matched to the active panel.
    pub(super) fn brightness_method(&self, instance: &str) -> Result<Method<'_>> {
        let row = self.one("SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=TRUE")?;
        if row.text(w!("InstanceName"))? != instance {
            return Err(invalid());
        }
        self.instance_method(
            "WmiMonitorBrightnessMethods",
            "WmiSetBrightness",
            row.text(w!("__RELPATH"))?,
        )
    }

    pub(super) fn instance_method(
        &self,
        class: &str,
        name: &str,
        path: String,
    ) -> Result<Method<'_>> {
        if !path
            .split_once('.')
            .is_some_and(|(prefix, _)| prefix.eq_ignore_ascii_case(class))
            || path.contains(char::is_control)
        {
            return Err(invalid());
        }
        let mut definition = None;
        let mut input = None;
        let mut output = None;
        let method = BSTR::from(name);
        // SAFETY: request the class definition in this namespace and inspect
        // its declared input/output signatures before invoking any method.
        unsafe {
            self.0.GetObject(
                &BSTR::from(class),
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                Some(&mut definition),
                None,
            )?;
            definition.ok_or_else(invalid)?.GetMethod(
                PCWSTR(method.as_ptr()),
                0,
                &mut input,
                &mut output,
            )?;
        }
        if output.is_none() || (input.is_none() && name != "SaveBiosSettings") {
            return Err(invalid());
        }
        Ok(Method {
            session: self,
            path: BSTR::from(path.as_str()),
            name: method,
            input,
        })
    }
}

pub(super) struct Row(IWbemClassObject);

impl Row {
    pub(super) fn active(&self) -> Result<Option<bool>> {
        match self.get(w!("Active")) {
            Ok(value) if value.vt() == VT_BOOL => bool::try_from(&value).map(Some),
            Ok(_) => Err(invalid()),
            Err(e) if e.code().0 == WBEM_E_NOT_FOUND.0 => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn get(&self, key: PCWSTR) -> Result<VARIANT> {
        let mut value = VARIANT::default();
        // SAFETY: property keys are fixed UTF-16 literals. VARIANT owns its data.
        unsafe { self.0.Get(key, 0, &mut value, None, None) }?;
        Ok(value)
    }

    pub(super) fn text(&self, key: PCWSTR) -> Result<String> {
        let value = self.get(key)?;
        if value.vt() != VT_BSTR {
            return Err(invalid());
        }
        String::from_utf16(&BSTR::try_from(&value)?).map_err(|_| invalid())
    }

    pub(super) fn real32(&self, key: PCWSTR) -> Result<f64> {
        let value = self.get(key)?;
        if value.vt() != VT_R4 {
            return Err(invalid());
        }
        f64::try_from(&value)
    }

    pub(super) fn levels(&self) -> Result<Vec<u8>> {
        let data = self.get(w!("Level"))?;
        if data.vt() != VT_ARRAY | VT_UI1 {
            return Err(invalid());
        }
        // SAFETY: VT_ARRAY | VT_UI1 selects the non-byref SAFEARRAY arm.
        // The owning VARIANT remains live until every byte has been copied.
        unsafe {
            let array = data.Anonymous.Anonymous.Anonymous.parray;
            if array.is_null() || SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 1 {
                return Err(invalid());
            }
            let first = SafeArrayGetLBound(array, 1)?;
            let last = SafeArrayGetUBound(array, 1)?;
            if !(0..=100).contains(&last.saturating_sub(first)) {
                return Err(invalid());
            }
            let mut levels = Vec::new();
            for i in first..=last {
                let mut v = 0u8;
                SafeArrayGetElement(array, &i, std::ptr::from_mut(&mut v).cast())?;
                levels.push(v);
            }
            Ok(levels)
        }
    }

    /// WMI encodes CIM_UINT32 in VT_I4. Firmware status words can have
    /// the high bit set, unlike ordinary non-negative numeric properties.
    pub(super) fn status_word(&self, key: PCWSTR) -> Result<u32> {
        let value = self.get(key)?;
        match value.vt() {
            VT_I4 => i32::try_from(&value).map(i32::cast_unsigned),
            VT_UI4 => u32::try_from(&value),
            _ => Err(invalid()),
        }
    }

    pub(super) fn number(&self, key: PCWSTR) -> Result<u32> {
        let value = self.get(key)?;
        if !matches!(value.vt(), VT_I4 | VT_UI4 | VT_UI2 | VT_UI1) {
            return Err(invalid());
        }
        u32::try_from(&value)
    }
}

pub(super) struct Method<'a> {
    session: &'a Session,
    path: BSTR,
    name: BSTR,
    input: Option<IWbemClassObject>,
}

impl Method<'_> {
    pub(super) fn set_brightness(&self, level: u8) -> Result<()> {
        if self.name != "WmiSetBrightness" || !(1..=100).contains(&level) {
            return Err(invalid());
        }
        let input = self.prepare(None)?.ok_or_else(invalid)?;
        // SAFETY: WMI takes a zero CIM_UINT32 timeout and one CIM_UINT8.
        unsafe {
            input.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;
            input.Put(w!("Brightness"), 0, &VARIANT::from(level), 0)?;
        }
        if self.call(Some(input))?.number(w!("ReturnValue"))? != 0 {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn prepare(
        &self,
        argument: Option<(PCWSTR, &str)>,
    ) -> Result<Option<IWbemClassObject>> {
        let Some(signature) = &self.input else {
            return if argument.is_none() {
                Ok(None)
            } else {
                Err(invalid())
            };
        };
        // SAFETY: create a fresh typed instance for this operation. Leave the
        // optional legacy SaveBiosSettings password parameter unset.
        let input = unsafe { signature.SpawnInstance(0) }?;
        if let Some((key, value)) = argument {
            // SAFETY: WMI copies the BSTR into the instance during Put.
            unsafe { input.Put(key, 0, &VARIANT::from(value), 0) }?;
        }
        Ok(Some(input))
    }

    pub(super) fn call(&self, input: Option<IWbemClassObject>) -> Result<Row> {
        let mut output = None;
        // SAFETY: local instance and class signature are from this connection.
        // The synchronous call borrows all parameters until its return.
        unsafe {
            self.session.0.ExecMethod(
                &self.path,
                &self.name,
                WBEM_FLAG_RETURN_WBEM_COMPLETE,
                None,
                input.as_ref(),
                Some(&mut output),
                None,
            )?;
        }
        Ok(Row(output.ok_or_else(invalid)?))
    }
}

// A zone can cover multiple components. Do not label a thermal-zone sample
// as CPU, GPU or fan data. WMI reports these ACPI values in tenths of kelvin.
fn temperature(raw: u32) -> Option<f64> {
    (2733..=4231)
        .contains(&raw)
        .then(|| f64::from(raw) / 10. - 273.15)
}

pub fn thermal_zones() -> Vec<(String, f64)> {
    let Ok(rows)=Session::open().and_then(|s|
        s.query("SELECT InstanceName, CurrentTemperature FROM MSAcpi_ThermalZoneTemperature WHERE Active = TRUE"))
        else{return vec![]};
    let mut zones: Vec<_> = rows
        .into_iter()
        .filter_map(|row| {
            let name = row.text(w!("InstanceName")).ok()?;
            let temp = temperature(row.number(w!("CurrentTemperature")).ok()?)?;
            if name.is_empty() {
                return None;
            }
            Some((super::fingerprint(&name)?, temp))
        })
        .take(32)
        .collect();
    zones.sort_by(|a, b| a.0.cmp(&b.0));
    zones.dedup_by(|a, b| a.0 == b.0);
    zones
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn convert_active_acpi_zones_and_skip_inactive_sentinels() {
        assert!((temperature(3132).unwrap() - 40.05).abs() < 0.001);
        for v in [0, 2732, 65535, u32::MAX] {
            assert_eq!(temperature(v), None);
        }
    }
}
