//! Apple Mobile Device Support: the driver behind iPhone USB tethering on Windows.
//!
//! The MSI is downloaded at run time straight from Apple's CDN; it is never
//! redistributed. Before it runs it must match the pinned SHA-256 *and* carry a
//! valid Authenticode signature from Apple Inc. Everything goes through native
//! APIs: WinHTTP (download), msi.dll (detection), wintrust (signature) and
//! ShellExecuteExW with the `runas` verb (UAC-elevated msiexec).
//!
//! Apple's CDN paths are per build: when Apple pulls this one, update the
//! constants below from the `Apple.AppleMobileDeviceSupport` winget manifest.
//!
//! The pipeline is written against [`Http`] and [`Steps`] so it is tested with
//! fakes; `native.rs` provides the real implementations.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Error, Result, quote};

pub const DRIVER_NAME: &str = "Apple Mobile Device Support";
pub const DRIVER_VERSION: &str = "19.4.0.10";
pub const DRIVER_URL: &str = "https://swcdn.apple.com/content/downloads/20/49/047-76422/\
                              qcw2a7028lr8yp4rdkrfyzkvlhi9q1gg2g/AppleMobileDeviceSupport64.msi";
pub const DRIVER_SHA256: &str = "b60533fb54e7bd81ffc52d99678a9cce04e58cb54a76281bd7b1309f20d360e9";
/// Stable across versions, unlike the ProductCode.
pub const UPGRADE_CODE: &str = "{5CF0656E-F3B8-11DB-BA81-804E56D89593}";
/// 19.x: the feature holding usbaapl64/netaapl64. Its Condition table entry
/// disables it on Windows 10+ unless INSTALL_DRIVERS is set, so a plain install
/// registers the product *without* the tethering driver. 20.x dropped the
/// feature (the drivers ship in the main one), so the feature alone cannot tell.
pub const DRIVER_FEATURE: &str = "MobileDrivers";
/// What actually matters is that both packages are staged in the driver store:
/// the USB device (appleusb) and the "Apple Mobile Device Ethernet" adapter
/// (netaapl64). This holds across versions and however the product was installed.
pub const DRIVER_STORE_PACKAGES: [&str; 2] = ["appleusb.inf_", "netaapl64.inf_"];
pub const MSIEXEC_PROPERTIES: &str = "INSTALL_DRIVERS=1 ADDLOCAL=ALL";
pub const EXPECTED_SIGNER: &str = "Apple Inc.";

pub const MAX_DOWNLOAD_BYTES: u64 = 100 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;
pub const SUPPORTED_MACHINES: [&str; 2] = ["AMD64", "X86_64"];

const ERROR_SUCCESS: u32 = 0;
const ERROR_CANCELLED: u32 = 1223;
const ERROR_INSTALL_USEREXIT: u32 = 1602;
const ERROR_INSTALL_ALREADY_RUNNING: u32 = 1618;
/// Another version of the product is installed (newer).
const ERROR_PRODUCT_VERSION: u32 = 1638;
const ERROR_SUCCESS_REBOOT_INITIATED: u32 = 1641;
const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;

pub type Progress<'a> = &'a mut dyn FnMut(&str);

// -- detection ----------------------------------------------------------------

/// Version of Apple Mobile Device Support *with its drivers*, `None` otherwise.
///
/// The product alone is not enough: without the drivers no "Apple Mobile
/// Device Ethernet" adapter can appear.
pub fn installed_version(
    related: Vec<String>,
    version: impl Fn(&str) -> Option<String>,
    has_drivers: impl Fn(&str) -> bool,
) -> Option<String> {
    related
        .iter()
        .find(|product| has_drivers(product))
        .map(|product| version(product).unwrap_or_else(|| "unknown".to_owned()))
}

/// Whether the USB and Ethernet driver packages are in the Windows driver store.
pub fn drivers_staged(store: &Path) -> bool {
    let Ok(entries) = fs::read_dir(store) else {
        return false;
    };
    let names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    DRIVER_STORE_PACKAGES.iter().all(|package| {
        names
            .iter()
            .any(|name| name.to_lowercase().starts_with(package))
    })
}

// -- download -----------------------------------------------------------------

#[derive(Debug)]
pub enum HttpError {
    Status(u32),
    Network(String),
}

pub trait Response {
    fn content_length(&self) -> Option<u64>;
    fn read(&mut self, buffer: &mut [u8]) -> std::result::Result<usize, HttpError>;
}

pub trait Http {
    fn get(&self, url: &str) -> std::result::Result<Box<dyn Response>, HttpError>;
}

/// Deletes the file on drop unless [`Partial::keep`] is called.
struct Partial(Option<PathBuf>);

impl Partial {
    fn keep(mut self) -> PathBuf {
        self.0.take().expect("not kept twice")
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn file_name(url: &str) -> &str {
    url.rsplit('/').next().unwrap_or(url)
}

/// Download the pinned MSI into `directory`; reject anything not matching the hash.
pub fn download(directory: &Path, http: &dyn Http, progress: Progress<'_>) -> Result<PathBuf> {
    download_from(
        directory,
        http,
        progress,
        DRIVER_URL,
        DRIVER_SHA256,
        MAX_DOWNLOAD_BYTES,
    )
}

fn download_from(
    directory: &Path,
    http: &dyn Http,
    progress: Progress<'_>,
    url: &str,
    expected: &str,
    limit: u64,
) -> Result<PathBuf> {
    let failed = |error: HttpError| match error {
        HttpError::Status(code @ (403 | 404 | 410)) => Error::Hotspot(format!(
            "Apple no longer serves {DRIVER_NAME} {DRIVER_VERSION} at the pinned URL (HTTP {code}). \
             Update hotspot-share, or install the 'Apple Devices' app from the Microsoft Store."
        )),
        HttpError::Status(code) => Error::Hotspot(format!("Download failed: HTTP {code}")),
        HttpError::Network(reason) => Error::Hotspot(format!("Download failed: {reason}")),
    };
    let io_failed = |error: io::Error| Error::Hotspot(format!("Download failed: {error}"));

    let mut response = http.get(url).map_err(failed)?;
    let total = response.content_length().unwrap_or(0);
    if total > limit {
        return Err(Error::Hotspot(format!(
            "Refusing {total} byte download (limit {limit})."
        )));
    }

    let target = directory.join(file_name(url));
    let partial = Partial(Some(target.clone()));
    let mut output = File::create(&target).map_err(io_failed)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; CHUNK];
    let mut size: u64 = 0;
    loop {
        let read = response.read(&mut buffer).map_err(failed)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        if size > limit {
            return Err(Error::Hotspot(format!(
                "Download exceeded {limit} bytes; aborting."
            )));
        }
        digest.update(&buffer[..read]);
        output.write_all(&buffer[..read]).map_err(io_failed)?;
        if let Some(percent) = (size * 100).checked_div(total) {
            progress(&format!(
                "\r  {percent:3}% of {} MiB",
                total / (1024 * 1024)
            ));
        }
    }
    progress("\n");
    output.sync_all().map_err(io_failed)?;
    drop(output);

    let actual = hex(&digest.finalize());
    if actual != expected {
        return Err(Error::Hotspot(format!(
            "SHA-256 mismatch for {}: got {actual}, expected {expected}. The file was deleted and not executed.",
            file_name(url)
        )));
    }
    Ok(partial.keep())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = vec![0; CHUNK];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hex(&digest.finalize()));
        }
        digest.update(&buffer[..read]);
    }
}

// -- orchestration ------------------------------------------------------------

/// Return a note for successful codes, an error for failures.
pub fn interpret_exit_code(code: u32) -> Result<Option<String>> {
    match code {
        ERROR_SUCCESS => Ok(None),
        ERROR_SUCCESS_REBOOT_REQUIRED | ERROR_SUCCESS_REBOOT_INITIATED => Ok(Some(
            "Restart Windows to finish installing the driver.".to_owned(),
        )),
        ERROR_CANCELLED | ERROR_INSTALL_USEREXIT => {
            Err(Error::Hotspot("Installation cancelled.".to_owned()))
        }
        ERROR_INSTALL_ALREADY_RUNNING => Err(Error::Hotspot(
            "Another installation is in progress; try again when it finishes.".to_owned(),
        )),
        ERROR_PRODUCT_VERSION => Err(Error::Hotspot(format!(
            "A newer {DRIVER_NAME} than {DRIVER_VERSION} is already installed and Windows Installer will not \
             downgrade it. Repair it from Apps > Installed apps, or uninstall it and run this again."
        ))),
        code => Err(Error::Hotspot(format!(
            "msiexec failed with exit code {code}."
        ))),
    }
}

/// What [`install`] needs from the system.
pub trait Steps {
    /// The machine's native architecture, e.g. `AMD64` or `ARM64`.
    fn machine(&self) -> String;
    fn current_version(&self) -> Result<Option<String>>;
    fn fetch(&self, directory: &Path, progress: Progress<'_>) -> Result<PathBuf>;
    /// Keep `path` from being written or replaced until the guard is dropped.
    fn lock(&self, path: &Path) -> Result<Box<dyn std::any::Any>>;
    fn rehash(&self, path: &Path) -> Result<String>;
    fn signer(&self, path: &Path) -> Result<String>;
    /// Run the elevated `msiexec` on `path` and return its exit code.
    fn run(&self, path: &Path) -> Result<u32>;
}

/// A fresh private directory under the temp dir, removed with its contents on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> io::Result<Self> {
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        for attempt in 0..100u32 {
            let path = base.join(format!(
                "hotspot-share-{}-{nanos:x}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(TempDir(path)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no free temporary directory name",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn host(url: &str) -> &str {
    url.split('/').nth(2).unwrap_or(url)
}

/// Download, verify and install the driver. Returns an optional note (e.g. reboot).
pub fn install(force: bool, progress: Progress<'_>, steps: &dyn Steps) -> Result<Option<String>> {
    let machine = steps.machine();
    if !SUPPORTED_MACHINES.contains(&machine.to_uppercase().as_str()) {
        return Err(Error::Hotspot(format!(
            "The pinned {DRIVER_NAME} package is x64-only; this machine is {machine}. \
             Install the 'Apple Devices' app from the Microsoft Store instead."
        )));
    }
    if let Some(version) = steps.current_version()?
        && !force
    {
        return Ok(Some(format!(
            "{DRIVER_NAME} {version} is already installed (use --force to reinstall)."
        )));
    }

    let directory = TempDir::new()
        .map_err(|error| Error::Hotspot(format!("Driver installation failed: {error}")))?;
    progress(&format!(
        "Downloading {DRIVER_NAME} {DRIVER_VERSION} from {}\n",
        host(DRIVER_URL)
    ));
    let msi = steps.fetch(directory.path(), progress)?;
    let _lock = steps.lock(&msi)?;
    if steps.rehash(&msi)? != DRIVER_SHA256 {
        return Err(Error::Hotspot(
            "The installer changed on disk after download; aborting.".to_owned(),
        ));
    }
    let name = steps.signer(&msi)?;
    if name != EXPECTED_SIGNER {
        return Err(Error::Hotspot(format!(
            "Installer is signed by {}, expected {}.",
            quote(&name),
            quote(EXPECTED_SIGNER)
        )));
    }
    progress("SHA-256 and Apple signature verified. Approve the UAC prompt to install.\n");
    interpret_exit_code(steps.run(&msi)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    const PAYLOAD: &[u8] = b"fake msi payload";

    fn payload_hash() -> String {
        hex(&Sha256::digest(PAYLOAD))
    }

    struct FakeResponse {
        data: Vec<u8>,
        position: usize,
        length: Option<u64>,
    }

    impl Response for FakeResponse {
        fn content_length(&self) -> Option<u64> {
            self.length
        }
        fn read(&mut self, buffer: &mut [u8]) -> std::result::Result<usize, HttpError> {
            let rest = &self.data[self.position..];
            let count = rest.len().min(buffer.len()).min(5); // several chunks
            buffer[..count].copy_from_slice(&rest[..count]);
            self.position += count;
            Ok(count)
        }
    }

    enum FakeHttp {
        Serve(&'static [u8], Option<u64>),
        Fail(fn() -> HttpError),
    }

    impl Http for FakeHttp {
        fn get(&self, url: &str) -> std::result::Result<Box<dyn Response>, HttpError> {
            assert_eq!(url, DRIVER_URL);
            match self {
                FakeHttp::Serve(data, length) => Ok(Box::new(FakeResponse {
                    data: data.to_vec(),
                    position: 0,
                    length: Some(length.unwrap_or(data.len() as u64)),
                })),
                FakeHttp::Fail(error) => Err(error()),
            }
        }
    }

    fn fetch(
        directory: &TempDir,
        http: FakeHttp,
        limit: u64,
        messages: &mut Vec<String>,
    ) -> Result<PathBuf> {
        let mut progress = |message: &str| messages.push(message.to_owned());
        download_from(
            directory.path(),
            &http,
            &mut progress,
            DRIVER_URL,
            &payload_hash(),
            limit,
        )
    }

    fn is_empty(directory: &TempDir) -> bool {
        fs::read_dir(directory.path()).unwrap().next().is_none()
    }

    #[test]
    fn download_accepts_pinned_hash() {
        let directory = TempDir::new().unwrap();
        let mut messages = Vec::new();
        let path = fetch(
            &directory,
            FakeHttp::Serve(PAYLOAD, None),
            MAX_DOWNLOAD_BYTES,
            &mut messages,
        )
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), PAYLOAD);
        assert_eq!(path.file_name().unwrap(), "AppleMobileDeviceSupport64.msi");
        assert!(messages.iter().any(|m| m.contains('%')));
        assert_eq!(messages.last().unwrap(), "\n");
    }

    #[test]
    fn download_deletes_file_on_hash_mismatch() {
        let directory = TempDir::new().unwrap();
        let error = fetch(
            &directory,
            FakeHttp::Serve(b"tampered", None),
            MAX_DOWNLOAD_BYTES,
            &mut Vec::new(),
        );
        let message = error.unwrap_err().to_string();
        assert!(
            message.starts_with("SHA-256 mismatch") && message.ends_with("not executed."),
            "{message}"
        );
        assert!(is_empty(&directory));
    }

    #[test]
    fn download_refuses_oversized_content_length() {
        let directory = TempDir::new().unwrap();
        let http = FakeHttp::Serve(PAYLOAD, Some(MAX_DOWNLOAD_BYTES + 1));
        let message = fetch(&directory, http, MAX_DOWNLOAD_BYTES, &mut Vec::new())
            .unwrap_err()
            .to_string();
        assert!(message.starts_with("Refusing"), "{message}");
        assert!(is_empty(&directory));
    }

    #[test]
    fn download_caps_streamed_size() {
        let directory = TempDir::new().unwrap();
        let http = FakeHttp::Serve(PAYLOAD, Some(0));
        let message = fetch(&directory, http, 4, &mut Vec::new())
            .unwrap_err()
            .to_string();
        assert!(message.contains("exceeded"), "{message}");
        assert!(is_empty(&directory));
    }

    #[test]
    fn download_explains_removed_url() {
        for status in [|| HttpError::Status(404), || HttpError::Status(410)] {
            let directory = TempDir::new().unwrap();
            let message = fetch(
                &directory,
                FakeHttp::Fail(status),
                MAX_DOWNLOAD_BYTES,
                &mut Vec::new(),
            )
            .unwrap_err()
            .to_string();
            assert!(
                message.contains("no longer serves") && message.contains("Apple Devices"),
                "{message}"
            );
        }
    }

    #[test]
    fn download_network_and_server_errors() {
        let directory = TempDir::new().unwrap();
        let offline = FakeHttp::Fail(|| HttpError::Network("offline".into()));
        let message = fetch(&directory, offline, MAX_DOWNLOAD_BYTES, &mut Vec::new())
            .unwrap_err()
            .to_string();
        assert_eq!(message, "Download failed: offline");
        let server = FakeHttp::Fail(|| HttpError::Status(500));
        let message = fetch(&directory, server, MAX_DOWNLOAD_BYTES, &mut Vec::new())
            .unwrap_err()
            .to_string();
        assert_eq!(message, "Download failed: HTTP 500");
    }

    #[test]
    fn pinned_url_points_at_the_msi() {
        assert_eq!(file_name(DRIVER_URL), "AppleMobileDeviceSupport64.msi");
        assert_eq!(host(DRIVER_URL), "swcdn.apple.com");
        assert!(!DRIVER_URL.contains(' '));
        assert_eq!(DRIVER_SHA256.len(), 64);
    }

    /// Records the pipeline; every step can be overridden per test.
    struct Installer {
        steps: Rc<RefCell<Vec<&'static str>>>,
        version: Option<String>,
        machine: &'static str,
        signer: &'static str,
        code: u32,
        rehash: Option<&'static str>,
        directory: RefCell<Option<PathBuf>>,
    }

    impl Default for Installer {
        fn default() -> Self {
            Installer {
                steps: Rc::default(),
                version: None,
                machine: "AMD64",
                signer: EXPECTED_SIGNER,
                code: 0,
                rehash: None,
                directory: RefCell::new(None),
            }
        }
    }

    struct Unlock(Rc<RefCell<Vec<&'static str>>>);

    impl Drop for Unlock {
        fn drop(&mut self) {
            self.0.borrow_mut().push("unlock");
        }
    }

    impl Steps for Installer {
        fn machine(&self) -> String {
            self.machine.into()
        }
        fn current_version(&self) -> Result<Option<String>> {
            Ok(self.version.clone())
        }
        fn fetch(&self, directory: &Path, _: Progress<'_>) -> Result<PathBuf> {
            self.steps.borrow_mut().push("fetch");
            *self.directory.borrow_mut() = Some(directory.to_owned());
            let path = directory.join("x.msi");
            fs::write(&path, PAYLOAD).unwrap();
            Ok(path)
        }
        fn lock(&self, _: &Path) -> Result<Box<dyn std::any::Any>> {
            self.steps.borrow_mut().push("lock");
            Ok(Box::new(Unlock(self.steps.clone())))
        }
        fn rehash(&self, _: &Path) -> Result<String> {
            self.steps.borrow_mut().push("rehash");
            Ok(self.rehash.unwrap_or(DRIVER_SHA256).into())
        }
        fn signer(&self, _: &Path) -> Result<String> {
            self.steps.borrow_mut().push("signer");
            Ok(self.signer.into())
        }
        fn run(&self, path: &Path) -> Result<u32> {
            self.steps.borrow_mut().push("run");
            assert!(path.exists());
            Ok(self.code)
        }
    }

    impl Installer {
        fn install(&self, force: bool) -> Result<Option<String>> {
            install(force, &mut |_| {}, self)
        }
        fn steps(&self) -> Vec<&'static str> {
            self.steps.borrow().clone()
        }
        fn directory_exists(&self) -> bool {
            self.directory.borrow().as_ref().is_some_and(|d| d.exists())
        }
    }

    #[test]
    fn install_pipeline_order_and_cleanup() {
        let installer = Installer::default();
        assert_eq!(installer.install(false).unwrap(), None);
        assert_eq!(
            installer.steps(),
            ["fetch", "lock", "rehash", "signer", "run", "unlock"]
        );
        assert!(!installer.directory_exists());
    }

    #[test]
    fn already_installed_skips_download() {
        let installer = Installer {
            version: Some("19.4.0.10".into()),
            ..Default::default()
        };
        assert!(
            installer
                .install(false)
                .unwrap()
                .unwrap()
                .contains("already installed")
        );
        assert!(installer.steps().is_empty());
    }

    #[test]
    fn force_reinstalls() {
        let installer = Installer {
            version: Some("19.4.0.10".into()),
            ..Default::default()
        };
        installer.install(true).unwrap();
        assert!(installer.steps().contains(&"run"));
    }

    #[test]
    fn arm64_is_refused() {
        let installer = Installer {
            machine: "ARM64",
            ..Default::default()
        };
        assert!(
            installer
                .install(false)
                .unwrap_err()
                .to_string()
                .contains("x64-only")
        );
        assert!(installer.steps().is_empty());
    }

    #[test]
    fn wrong_signer_never_runs() {
        let installer = Installer {
            signer: "Evil Corp",
            ..Default::default()
        };
        let message = installer.install(false).unwrap_err().to_string();
        assert_eq!(
            message,
            "Installer is signed by 'Evil Corp', expected 'Apple Inc.'."
        );
        assert!(!installer.steps().contains(&"run"));
        assert!(!installer.directory_exists());
    }

    #[test]
    fn file_swapped_after_download_never_runs() {
        let installer = Installer {
            rehash: Some("0000"),
            ..Default::default()
        };
        assert!(
            installer
                .install(false)
                .unwrap_err()
                .to_string()
                .contains("changed on disk")
        );
        assert!(!installer.steps().contains(&"run"));
    }

    #[test]
    fn exit_codes() {
        for (code, expected) in [
            (3010, Ok("Restart Windows")),
            (1641, Ok("Restart Windows")),
            (1223, Err("cancelled")),
            (1602, Err("cancelled")),
            (1618, Err("Another installation")),
            (1638, Err("newer Apple Mobile Device Support")),
            (1603, Err("exit code 1603")),
        ] {
            let result = Installer {
                code,
                ..Default::default()
            }
            .install(false);
            match (result, expected) {
                (Ok(Some(note)), Ok(text)) => assert!(note.contains(text), "{code}"),
                (Err(error), Err(text)) => {
                    assert!(error.to_string().contains(text), "{code}: {error}")
                }
                (other, _) => panic!("{code}: unexpected {other:?}"),
            }
        }
        assert_eq!(Installer::default().install(false).unwrap(), None);
    }

    #[test]
    fn installed_version_requires_the_drivers() {
        let products = || vec!["{A}".to_owned()];
        assert_eq!(
            installed_version(products(), |_| Some("19.4".into()), |_| true).as_deref(),
            Some("19.4")
        );
        assert_eq!(
            installed_version(Vec::new(), |_| Some("19.4".into()), |_| true),
            None
        );
        assert_eq!(
            installed_version(products(), |_| None, |_| true).as_deref(),
            Some("unknown")
        );
        // product registered but MobileDrivers skipped (the default on Windows 10+)
        assert_eq!(
            installed_version(products(), |_| Some("19.4".into()), |_| false),
            None
        );
    }

    #[test]
    fn drivers_staged_needs_both_packages() {
        let store = TempDir::new().unwrap();
        assert!(!drivers_staged(store.path()));
        fs::create_dir(store.path().join("netaapl64.inf_amd64_56f23639c9617984")).unwrap();
        assert!(!drivers_staged(store.path())); // Ethernet without the USB driver
        fs::create_dir(store.path().join("appleusb.inf_amd64_3866887075459a3d")).unwrap();
        assert!(drivers_staged(store.path()));
        assert!(!drivers_staged(&store.path().join("missing")));
    }

    #[test]
    fn msiexec_forces_the_driver_feature() {
        // AMDS disables MobileDrivers on Windows 10+ unless INSTALL_DRIVERS is set.
        assert!(MSIEXEC_PROPERTIES.contains("INSTALL_DRIVERS=1"));
        assert!(MSIEXEC_PROPERTIES.contains("ADDLOCAL=ALL"));
    }

    #[test]
    fn sha256_file_matches_the_streamed_digest() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("x");
        fs::write(&path, PAYLOAD).unwrap();
        assert_eq!(sha256_file(&path).unwrap(), payload_hash());
    }
}
