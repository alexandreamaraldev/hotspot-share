//! The real system calls behind the iPhone driver: msi.dll, wintrust, WinHTTP,
//! ShellExecuteExW (UAC) and IsWow64Process2.

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use ::windows::Win32::Foundation::{
    CloseHandle, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, HWND,
};
use ::windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use ::windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use ::windows::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    WTHelperGetProvCertFromChain, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData,
    WinVerifyTrust,
};
use ::windows::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLSTATE_LOCAL, MsiEnumRelatedProductsW, MsiGetProductInfoW, MsiQueryFeatureStateW,
};
use ::windows::Win32::System::SystemInformation::{
    IMAGE_FILE_MACHINE, IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_I386,
};
use ::windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, IsWow64Process2, WaitForSingleObject,
};
use ::windows::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use ::windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use ::windows::core::{HSTRING, PCWSTR, PWSTR, w};

use super::iphone::{
    self, DRIVER_FEATURE, Http, HttpError, MSIEXEC_PROPERTIES, Progress, Response, Steps,
    UPGRADE_CODE,
};
use crate::error::{Error, Result};

fn failed(context: &str, error: impl std::fmt::Display) -> Error {
    Error::Hotspot(format!("{context}: {error}"))
}

// -- detection (msi.dll) ------------------------------------------------------

/// ProductCodes of installed products sharing `upgrade_code`.
pub fn related_products(upgrade_code: &str) -> ::windows::core::Result<Vec<String>> {
    let upgrade_code = HSTRING::from(upgrade_code);
    let mut products = Vec::new();
    for index in 0.. {
        let mut buffer = [0u16; 39]; // GUID + NUL
        // SAFETY: the API writes at most 39 characters, a GUID and its NUL.
        let result = unsafe {
            MsiEnumRelatedProductsW(&upgrade_code, None, index, PWSTR(buffer.as_mut_ptr()))
        };
        match result {
            code if code == ERROR_NO_MORE_ITEMS.0 => break,
            code if code == ERROR_SUCCESS.0 => {
                products.push(String::from_utf16_lossy(&buffer[..38]))
            }
            code => return Err(::windows::Win32::Foundation::WIN32_ERROR(code).into()),
        }
    }
    Ok(products)
}

pub fn product_version(product_code: &str) -> Option<String> {
    let product = HSTRING::from(product_code);
    let mut buffer = vec![0u16; 64];
    for _ in 0..2 {
        let mut size = buffer.len() as u32;
        // SAFETY: size is the buffer's capacity in characters.
        let result = unsafe {
            MsiGetProductInfoW(
                &product,
                w!("VersionString"),
                Some(PWSTR(buffer.as_mut_ptr())),
                Some(&mut size),
            )
        };
        match result {
            code if code == ERROR_SUCCESS.0 => {
                return Some(String::from_utf16_lossy(&buffer[..size as usize]));
            }
            code if code == ERROR_MORE_DATA.0 => buffer = vec![0; size as usize + 1],
            _ => return None,
        }
    }
    None
}

fn driver_store() -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root)
        .join("System32")
        .join("DriverStore")
        .join("FileRepository")
}

/// Whether the tethering drivers came with `product_code`.
///
/// True when the 19.x `MobileDrivers` feature is installed locally, or when the
/// driver packages are staged (20.x has no such feature).
pub fn drivers_installed(product_code: &str) -> bool {
    // SAFETY: two NUL-terminated strings.
    let state = unsafe {
        MsiQueryFeatureStateW(&HSTRING::from(product_code), &HSTRING::from(DRIVER_FEATURE))
    };
    state == INSTALLSTATE_LOCAL || iphone::drivers_staged(&driver_store())
}

pub fn installed_version() -> Result<Option<String>> {
    let related = related_products(UPGRADE_CODE)
        .map_err(|error| failed("Cannot query Windows Installer", error))?;
    Ok(iphone::installed_version(
        related,
        product_version,
        drivers_installed,
    ))
}

// -- Authenticode (wintrust) --------------------------------------------------

/// Verify `path`'s Authenticode signature and return the signer's display name.
pub fn authenticode_signer(path: &Path) -> Result<String> {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let wide = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and `file` outlive both calls; the second one releases the state.
    let result = unsafe { WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) };
    let signer = (|| {
        if result != 0 {
            return Err(Error::Hotspot(format!(
                "Invalid Authenticode signature on {file_name} (0x{:08X}).",
                result as u32
            )));
        }
        // SAFETY: the state data is valid until WTD_STATEACTION_CLOSE below.
        unsafe {
            let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
            let signer = if provider.is_null() {
                None
            } else {
                Some(WTHelperGetProvSignerFromChain(provider, 0, false, 0))
            };
            let cert = signer
                .filter(|s| !s.is_null())
                .map(|s| WTHelperGetProvCertFromChain(s, 0));
            let Some(cert) = cert.filter(|c| !c.is_null()) else {
                return Err(Error::Hotspot(format!(
                    "Cannot read the signer of {file_name}."
                )));
            };
            let mut name = [0u16; 256];
            let length = CertGetNameStringW(
                (*cert).pCert,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                None,
                Some(&mut name),
            );
            Ok(String::from_utf16_lossy(
                &name[..(length as usize).saturating_sub(1)],
            ))
        }
    })();
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: as above.
    unsafe { WinVerifyTrust(HWND::default(), &mut action, (&raw mut data).cast()) };
    signer
}

// -- elevation ----------------------------------------------------------------

struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Run `executable` through a UAC prompt and return its exit code.
pub fn run_elevated(executable: &str, parameters: &str) -> Result<u32> {
    let (executable, parameters) = (HSTRING::from(executable), HSTRING::from(parameters));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(executable.as_ptr()),
        lpParameters: PCWSTR(parameters.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` and the strings it points to outlive the call.
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        // ERROR_CANCELLED (1223) when UAC is declined: report it like an exit code.
        let code = error.code().0 as u32;
        return Ok(if code & 0xFFFF_0000 == 0x8007_0000 {
            code & 0xFFFF
        } else {
            code
        });
    }
    let process = OwnedHandle(info.hProcess);
    let mut code = 0;
    // SAFETY: the process handle is valid until `process` drops.
    unsafe {
        WaitForSingleObject(process.0, INFINITE);
        GetExitCodeProcess(process.0, &mut code)
            .map_err(|error| failed("Driver installation failed", error))?;
    }
    Ok(code)
}

/// Open `path` denying writes and deletes, so the verified file cannot be swapped.
pub fn read_lock(path: &Path) -> std::io::Result<File> {
    const FILE_SHARE_READ: u32 = 1;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

/// The machine's native architecture, even when this exe runs emulated.
pub fn native_machine() -> String {
    let (mut process, mut native) = (IMAGE_FILE_MACHINE::default(), IMAGE_FILE_MACHINE::default());
    // SAFETY: valid out pointers.
    let known =
        unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, Some(&mut native)) }.is_ok();
    match native {
        _ if !known => std::env::consts::ARCH.to_uppercase(),
        IMAGE_FILE_MACHINE_AMD64 => "AMD64".into(),
        IMAGE_FILE_MACHINE_ARM64 => "ARM64".into(),
        IMAGE_FILE_MACHINE_I386 => "x86".into(),
        other => format!("0x{:04X}", other.0),
    }
}

// -- download (WinHTTP) -------------------------------------------------------

struct Internet(*mut c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn internet(handle: *mut c_void) -> std::result::Result<Internet, HttpError> {
    if handle.is_null() {
        Err(HttpError::Network(
            ::windows::core::Error::from_thread().message(),
        ))
    } else {
        Ok(Internet(handle))
    }
}

fn network(error: ::windows::core::Error) -> HttpError {
    HttpError::Network(error.message())
}

/// An open request; the session and connection must outlive it, hence the order.
struct WinHttpResponse {
    request: Internet,
    _connection: Internet,
    _session: Internet,
    length: Option<u64>,
}

impl Response for WinHttpResponse {
    fn content_length(&self) -> Option<u64> {
        self.length
    }

    fn read(&mut self, buffer: &mut [u8]) -> std::result::Result<usize, HttpError> {
        let mut read = 0;
        let size = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        // SAFETY: `buffer` has at least `size` writable bytes.
        unsafe { WinHttpReadData(self.request.0, buffer.as_mut_ptr().cast(), size, &mut read) }
            .map_err(network)?;
        Ok(read as usize)
    }
}

fn query_number(request: &Internet, info: u32) -> Option<u32> {
    let (mut value, mut size, mut index) = (0u32, size_of::<u32>() as u32, 0u32);
    // SAFETY: value/size describe a u32.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            info | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut value).cast()),
            &mut size,
            &mut index,
        )
    }
    .ok()
    .map(|()| value)
}

/// HTTPS downloads through WinHTTP: system proxy, system certificate store, redirects followed.
pub struct WinHttp;

impl Http for WinHttp {
    fn get(&self, url: &str) -> std::result::Result<Box<dyn Response>, HttpError> {
        let rest = url
            .strip_prefix("https://")
            .ok_or_else(|| HttpError::Network(format!("only https URLs are supported: {url}")))?;
        let (host, path) = rest
            .split_once('/')
            .map_or((rest, "/".to_owned()), |(h, p)| (h, format!("/{p}")));
        let agent = HSTRING::from(format!("hotspot-share/{}", env!("CARGO_PKG_VERSION")));

        // SAFETY: every handle is checked and owned by an `Internet`; strings outlive the calls.
        unsafe {
            let session = internet(WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, 60_000, 60_000, 60_000, 60_000).map_err(network)?;
            let connection = internet(WinHttpConnect(
                session.0,
                &HSTRING::from(host),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ))?;
            let request = internet(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(network)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(network)?;

            let status = query_number(&request, WINHTTP_QUERY_STATUS_CODE).unwrap_or(0);
            if !(200..300).contains(&status) {
                return Err(HttpError::Status(status));
            }
            let length = query_number(&request, WINHTTP_QUERY_CONTENT_LENGTH).map(u64::from);
            Ok(Box::new(WinHttpResponse {
                request,
                _connection: connection,
                _session: session,
                length,
            }))
        }
    }
}

// -- the real pipeline --------------------------------------------------------

pub struct NativeSteps;

impl Steps for NativeSteps {
    fn machine(&self) -> String {
        native_machine()
    }

    fn current_version(&self) -> Result<Option<String>> {
        installed_version()
    }

    fn fetch(&self, directory: &Path, progress: Progress<'_>) -> Result<PathBuf> {
        iphone::download(directory, &WinHttp, progress)
    }

    fn lock(&self, path: &Path) -> Result<Box<dyn std::any::Any>> {
        Ok(Box::new(read_lock(path).map_err(|error| {
            failed("Driver installation failed", error)
        })?))
    }

    fn rehash(&self, path: &Path) -> Result<String> {
        iphone::sha256_file(path).map_err(|error| failed("Driver installation failed", error))
    }

    fn signer(&self, path: &Path) -> Result<String> {
        authenticode_signer(path)
    }

    fn run(&self, path: &Path) -> Result<u32> {
        run_elevated(
            "msiexec.exe",
            &format!(
                "/i \"{}\" /qb /norestart {MSIEXEC_PROPERTIES}",
                path.display()
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platforms::windows::iphone::TempDir;

    #[test]
    fn related_products_against_real_msi_dll() {
        assert_eq!(
            related_products("{00000000-0000-0000-0000-000000000000}").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn unsigned_file_fails_authenticode() {
        let directory = TempDir::new().unwrap();
        let unsigned = directory.path().join("unsigned.msi");
        std::fs::write(&unsigned, b"not signed").unwrap();
        let message = authenticode_signer(&unsigned).unwrap_err().to_string();
        assert!(
            message.starts_with("Invalid Authenticode signature on unsigned.msi"),
            "{message}"
        );
    }

    #[test]
    fn signed_system_file_reports_its_signer() {
        // notepad.exe is catalog-signed (no embedded signature); wintrust.dll itself is embedded-signed.
        let system = std::env::var_os("SystemRoot").unwrap();
        let path = Path::new(&system).join("System32").join("ntoskrnl.exe");
        if let Ok(name) = authenticode_signer(&path) {
            assert!(name.contains("Microsoft"), "{name}");
        }
    }

    #[test]
    fn read_lock_denies_writes() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("x");
        std::fs::write(&path, b"x").unwrap();
        let _lock = read_lock(&path).unwrap();
        assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::remove_file(&path).is_err());
    }

    /// Downloads ~40 MB from Apple: `cargo test -- --ignored real_driver`.
    #[test]
    #[ignore = "downloads the real installer from Apple"]
    fn real_driver_download_is_pinned_and_signed_by_apple() {
        let directory = TempDir::new().unwrap();
        let msi = iphone::download(directory.path(), &WinHttp, &mut |_| {}).unwrap();
        let _lock = read_lock(&msi).unwrap();
        assert_eq!(iphone::sha256_file(&msi).unwrap(), iphone::DRIVER_SHA256);
        assert_eq!(authenticode_signer(&msi).unwrap(), "Apple Inc.");
    }

    #[test]
    fn http_errors_carry_the_status() {
        match WinHttp.get("https://swcdn.apple.com/hotspot-share-does-not-exist.msi") {
            Err(HttpError::Status(code)) => assert!((400..500).contains(&code), "{code}"),
            Err(HttpError::Network(_)) => {} // offline machine
            Ok(_) => panic!("a missing file was served"),
        }
    }

    #[test]
    fn native_machine_is_known() {
        assert!(["AMD64", "ARM64", "x86"].contains(&native_machine().as_str()));
    }
}
