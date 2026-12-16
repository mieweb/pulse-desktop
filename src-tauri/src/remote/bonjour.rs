//! Publish a locator on the listener's interface. The full certificate pin and
//! the phone's bearer token stay out of the service record.
use std::{
    ffi::{c_char, c_void, CString},
    ptr::{null, null_mut, NonNull},
};

type RegisterReply = unsafe extern "C" fn(
    *mut c_void,
    u32,
    i32,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
);

extern "C" {
    fn if_nametoindex(name: *const c_char) -> u32;
    fn DNSServiceRegister(
        service: *mut *mut c_void,
        flags: u32,
        interface: u32,
        name: *const c_char,
        regtype: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txt_len: u16,
        txt: *const c_void,
        callback: Option<RegisterReply>,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefDeallocate(service: *mut c_void);
}

pub(super) struct Advertisement(NonNull<c_void>);

// SAFETY: Registration uses no callback or dispatch queue. Only the exclusive
// owner in Drop ever accesses the handle, and it may be dropped on any thread.
unsafe impl Send for Advertisement {}
unsafe impl Sync for Advertisement {}

impl Drop for Advertisement {
    fn drop(&mut self) {
        unsafe { DNSServiceRefDeallocate(self.0.as_ptr()) }
    }
}

fn instance_name(pin: &str) -> Result<CString, String> {
    if pin.len() != 64
        || !pin
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err("Invalid desktop certificate fingerprint".into());
    }
    Ok(CString::new(format!("Pulse-{}", &pin[..24])).unwrap())
}

pub(super) fn advertise(interface: &str, port: u16, pin: &str) -> Result<Advertisement, String> {
    let name = instance_name(pin)?;
    let interface = CString::new(interface).map_err(|_| "Invalid network interface")?;
    let index = unsafe { if_nametoindex(interface.as_ptr()) };
    // A zero index would silently advertise on every network.
    if index == 0 || port == 0 {
        return Err("The selected network or port is unavailable".into());
    }
    let mut service = null_mut();
    // DNSServiceRegister copies its arguments and accepts a null reply callback.
    // Explicitly restrict discovery to the selected interface and local domain.
    let status = unsafe {
        DNSServiceRegister(
            &mut service,
            0,
            index,
            name.as_ptr(),
            c"_pulsecam-ptt._tcp".as_ptr(),
            c"local.".as_ptr(),
            null(),
            port.to_be(),
            0,
            null(),
            None,
            null_mut(),
        )
    };
    if status != 0 {
        return Err(format!("Cannot advertise Pulse on this network ({status})"));
    }
    NonNull::new(service)
        .map(Advertisement)
        .ok_or_else(|| "Could not register the Pulse service".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_only_the_known_prefix_and_never_uses_all_interfaces() {
        let pin = "0123456789abcdef".repeat(4);
        assert_eq!(
            instance_name(&pin).unwrap().to_str().unwrap(),
            "Pulse-0123456789abcdef01234567"
        );
        assert!(instance_name(&pin[..24]).is_err());
        assert!(instance_name(&pin.to_uppercase()).is_err());
        assert!(advertise("missing-pulse-interface", 40000, &pin).is_err());
    }
}
