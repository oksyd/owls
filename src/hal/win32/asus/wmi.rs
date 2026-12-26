//! Some ASUS firmware exposes GPU and thermal controls through ROOT\WMI even
//! without the ATKACPI device. Only use one active, local WMNB instance.
//! https://github.com/seerge/g-helper/blob/main/app/AsusACPI.cs
//! https://github.com/seerge/g-helper/discussions/4385
//! https://github.com/seerge/g-helper/issues/2725#issuecomment-2165018696
use super::{Devs, Endpoint, Error};
use crate::hal::win32::wmi::{Method, Session};
use std::time::Instant;
use windows::{
    Win32::{
        Foundation::E_ACCESSDENIED,
        System::{
            Variant::VARIANT,
            Wmi::{WBEM_E_ACCESS_DENIED, WBEM_E_INVALID_CLASS, WBEM_E_INVALID_NAMESPACE},
        },
    },
    core::w,
};

pub(super) const CLASS: &str = "AsusAtkWmi_WMNB";

pub(super) struct Wmnb {
    session: Session,
    path: String,
}

fn failure(error: windows::core::Error) -> Error {
    let code = error.code();
    if code == E_ACCESSDENIED || code.0 == WBEM_E_ACCESS_DENIED.0 {
        Error::Denied
    } else if code.0 == WBEM_E_INVALID_CLASS.0 || code.0 == WBEM_E_INVALID_NAMESPACE.0 {
        Error::Missing
    } else {
        Error::Unavailable
    }
}

impl Wmnb {
    pub(super) fn open(writable: bool) -> Result<Self, Error> {
        let session = Session::open().map_err(failure)?;
        // WMNB providers do not all expose the optional Active property.
        let row = session
            .one("SELECT * FROM AsusAtkWmi_WMNB")
            .map_err(failure)?;
        if row.active().map_err(failure)? == Some(false) {
            return Err(Error::Unavailable);
        }
        let path = row.text(w!("__RELPATH")).map_err(failure)?;
        let wmnb = Self { session, path };
        if writable {
            wmnb.method("DEVS")?;
        }
        Ok(wmnb)
    }

    pub(super) fn instance(&self) -> &str {
        &self.path
    }

    fn method(&self, name: &'static str) -> Result<Method<'_>, Error> {
        self.session
            .instance_method(CLASS, name, self.path.clone())
            .map_err(failure)
    }

    pub(super) fn status(&self, endpoint: Endpoint) -> Result<u32, Error> {
        let method = self.method("DSTS")?;
        let input = method
            .prepare(None)
            .map_err(failure)?
            .ok_or(Error::InvalidReply)?;
        // SAFETY: Device_ID is a fixed firmware endpoint. WMI copies the
        // VT_I4 representation of the CIM_UINT32 parameter during Put.
        unsafe { input.Put(w!("Device_ID"), 0, &VARIANT::from(endpoint as i32), 0) }
            .map_err(failure)?;
        method
            .call(Some(input))
            .map_err(failure)?
            .status_word(w!("device_status"))
            .map_err(|err| match failure(err) {
                Error::Denied => Error::Denied,
                _ => Error::InvalidReply,
            })
    }

    pub(super) fn apply(&self, change: Devs, deadline: Instant) -> Result<u32, Error> {
        let method = self.method("DEVS")?;
        let input = method
            .prepare(None)
            .map_err(failure)?
            .ok_or(Error::InvalidReply)?;
        let [_, _, endpoint, setting] = change.request();
        // SAFETY: both inputs come from a fixed GPU or thermal command. No
        // caller-provided WMI paths, property names or arbitrary values.
        unsafe {
            input
                .Put(w!("Device_ID"), 0, &VARIANT::from(endpoint as i32), 0)
                .map_err(failure)?;
            input
                .Put(w!("Control_status"), 0, &VARIANT::from(setting as i32), 0)
                .map_err(failure)?;
        }
        // Looking up the method signature can itself block in a WMI provider.
        if Instant::now() >= deadline {
            return Err(Error::Changed);
        }
        method
            .call(Some(input))
            .map_err(failure)?
            .number(w!("result"))
            .map_err(|_| Error::InvalidReply)
    }
}
