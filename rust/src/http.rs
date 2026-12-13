//! HTTPS downloads: WinHTTP on Windows, the system `curl` on Linux.

#[derive(Debug)]
pub enum HttpError {
    Status(u32),
    Network(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Status(code) => write!(f, "HTTP {code}"),
            HttpError::Network(reason) => f.write_str(reason),
        }
    }
}

pub trait Response {
    fn content_length(&self) -> Option<u64>;
    fn read(&mut self, buffer: &mut [u8]) -> std::result::Result<usize, HttpError>;
}

pub trait Http {
    fn get(&self, url: &str) -> std::result::Result<Box<dyn Response>, HttpError>;
}

/// The whole body of `url`, refusing more than `limit` bytes.
pub fn fetch(http: &dyn Http, url: &str, limit: u64) -> std::result::Result<Vec<u8>, HttpError> {
    let mut response = http.get(url)?;
    let too_big = || HttpError::Network(format!("refusing a download over {limit} bytes"));
    if response
        .content_length()
        .is_some_and(|length| length > limit)
    {
        return Err(too_big());
    }
    let mut body = Vec::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = response.read(&mut buffer)?;
        if read == 0 {
            return Ok(body);
        }
        body.extend_from_slice(&buffer[..read]);
        if body.len() as u64 > limit {
            return Err(too_big());
        }
    }
}

/// The platform's HTTPS client.
pub fn system() -> Box<dyn Http> {
    #[cfg(windows)]
    return Box::new(crate::platforms::windows::native::WinHttp);
    #[cfg(not(windows))]
    return Box::new(Curl);
}

/// HTTPS through the `curl` program, present on practically every Linux
/// system; it keeps the static binary free of a TLS stack.
#[cfg(not(windows))]
pub struct Curl;

#[cfg(not(windows))]
struct Body(std::io::Cursor<Vec<u8>>);

#[cfg(not(windows))]
impl Response for Body {
    fn content_length(&self) -> Option<u64> {
        Some(self.0.get_ref().len() as u64)
    }
    fn read(&mut self, buffer: &mut [u8]) -> std::result::Result<usize, HttpError> {
        std::io::Read::read(&mut self.0, buffer)
            .map_err(|error| HttpError::Network(error.to_string()))
    }
}

#[cfg(not(windows))]
impl Http for Curl {
    fn get(&self, url: &str) -> std::result::Result<Box<dyn Response>, HttpError> {
        let output = std::process::Command::new("curl")
            .args([
                "--silent",
                "--show-error",
                "--fail",
                "--location",
                "--proto",
                "=https",
            ])
            .args([
                "--proto-redir",
                "=https",
                "--max-time",
                "120",
                "--user-agent",
            ])
            .arg(format!("hotspot-share/{}", env!("CARGO_PKG_VERSION")))
            .arg(url)
            .output()
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound => HttpError::Network(
                    "curl not found: install it (apt/dnf/pacman install curl)".to_owned(),
                ),
                _ => HttpError::Network(format!("cannot run curl: {error}")),
            })?;
        if output.status.success() {
            return Ok(Box::new(Body(std::io::Cursor::new(output.stdout))));
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        // curl --fail: "curl: (22) The requested URL returned error: 404"
        let status = stderr
            .rsplit("error: ")
            .next()
            .and_then(|code| code.trim().parse().ok());
        Err(match status {
            Some(code) => HttpError::Status(code),
            None => HttpError::Network(stderr),
        })
    }
}
