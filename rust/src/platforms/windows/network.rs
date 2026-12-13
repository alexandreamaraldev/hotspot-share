//! Windows network adapter information through the IP Helper API (iphlpapi).

use std::collections::HashMap;

use ::windows::Win32::Foundation::{
    ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS, WIN32_ERROR,
};
use ::windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    GAA_FLAG_SKIP_UNICAST, GET_ADAPTERS_ADDRESSES_FLAGS, GetAdaptersAddresses,
    IP_ADAPTER_ADDRESSES_LH,
};
use ::windows::Win32::Networking::WinSock::AF_UNSPEC;
use ::windows::core::{PSTR, PWSTR};

use super::backend::AdapterInfo;
use crate::selection::normalize_guid;

const MAX_ATTEMPTS: usize = 3;

/// Every network adapter known to the IP stack.
pub fn network_adapters() -> ::windows::core::Result<Vec<AdapterInfo>> {
    // Only names are needed: skip the address lists to keep the buffer small.
    let flags = GET_ADAPTERS_ADDRESSES_FLAGS(
        GAA_FLAG_SKIP_UNICAST.0
            | GAA_FLAG_SKIP_ANYCAST.0
            | GAA_FLAG_SKIP_MULTICAST.0
            | GAA_FLAG_SKIP_DNS_SERVER.0,
    );
    let mut size: u32 = 16 * 1024;
    for _ in 0..MAX_ATTEMPTS {
        // u64 elements keep the buffer aligned for IP_ADAPTER_ADDRESSES_LH.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `head` points to `size` writable, aligned bytes that outlive the call.
        let result = WIN32_ERROR(unsafe {
            GetAdaptersAddresses(AF_UNSPEC.0.into(), flags, None, Some(head), &mut size)
        });
        match result {
            ERROR_SUCCESS => {
                // SAFETY: on success the API filled `buffer` with a linked list that lives in it.
                return Ok(unsafe { walk(head) });
            }
            ERROR_NO_DATA => return Ok(Vec::new()),
            ERROR_BUFFER_OVERFLOW => continue, // `size` now holds the required length
            error => return Err(error.into()),
        }
    }
    Err(ERROR_BUFFER_OVERFLOW.into())
}

/// # Safety
/// `current` must be null or the head of a list filled by `GetAdaptersAddresses`.
unsafe fn walk(mut current: *const IP_ADAPTER_ADDRESSES_LH) -> Vec<AdapterInfo> {
    let mut adapters = Vec::new();
    // SAFETY: each node and its strings live in the caller's buffer.
    while let Some(adapter) = unsafe { current.as_ref() } {
        if let Some(id) = unsafe { ansi(adapter.AdapterName) } {
            adapters.push(AdapterInfo {
                id,
                name: unsafe { wide(adapter.FriendlyName) },
                description: unsafe { wide(adapter.Description) },
                interface_type: adapter.IfType,
                interface_index: unsafe { adapter.Anonymous1.Anonymous.IfIndex },
                oper_status: adapter.OperStatus.0 as u32,
            });
        }
        current = adapter.Next;
    }
    adapters
}

unsafe fn ansi(value: PSTR) -> Option<String> {
    (!value.is_null()).then(|| String::from_utf8_lossy(unsafe { value.as_bytes() }).into_owned())
}

unsafe fn wide(value: PWSTR) -> String {
    if value.is_null() {
        String::new()
    } else {
        String::from_utf16_lossy(unsafe { value.as_wide() })
    }
}

/// Adapters by canonical GUID, the key WinRT exposes as NetworkAdapterId.
pub fn adapters_by_guid() -> ::windows::core::Result<HashMap<String, AdapterInfo>> {
    Ok(network_adapters()?
        .into_iter()
        .filter_map(|adapter| normalize_guid(&adapter.id).map(|guid| (guid, adapter)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_adapters_against_real_iphlpapi() {
        const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
        let adapters = network_adapters().unwrap();
        assert!(
            adapters
                .iter()
                .any(|a| a.interface_type == IF_TYPE_SOFTWARE_LOOPBACK),
            "{adapters:?}"
        );
        assert!(
            adapters_by_guid()
                .unwrap()
                .keys()
                .all(|guid| normalize_guid(guid).as_deref() == Some(guid.as_str()))
        );
    }
}
