//! Fetching documents, and new versions of the program.
use std::ffi::c_void;
use windows::core::*;
use windows::Win32::Foundation::{ERROR_FILE_TOO_LARGE, ERROR_INSUFFICIENT_BUFFER, E_INVALIDARG};
use windows::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);
impl Handle {
    fn new(p: *mut c_void) -> Result<Handle> {
        if p.is_null() {
            Err(Error::from_thread())
        } else {
            Ok(Handle(p))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

const LIMIT: usize = 8 << 20;
const MAX_REDIRECTS: usize = 5;

pub fn get(url: &str) -> Result<String> {
    get_up_to(url, LIMIT)
}
/// The same for what may be longer.
pub fn get_up_to(url: &str, limit: usize) -> Result<String> {
    fetch(url, limit, |_| {}).map(|b| String::from_utf8_lossy(&b).into_owned())
}
/// The server has answered that there is no such thing.
pub fn missing(e: &Error) -> bool {
    e.code() == status(404)
}
fn status(code: u32) -> HRESULT {
    HRESULT(0x8019_0000u32 as i32 | code as i32)
}

/// Accept only HTTPS redirects or single-slash relative paths so a redirect cannot downgrade to HTTP.
fn resolve_redirect(base_host: &str, base_port: u16, location: &str) -> Result<String> {
    let loc = location.trim();
    if loc.is_empty() || loc.chars().any(char::is_control) {
        return Err(E_INVALIDARG.into());
    }
    if loc.len() >= 8 && loc[..8].eq_ignore_ascii_case("https://") {
        Ok(loc.to_string())
    } else if loc.starts_with('/') && !loc.starts_with("//") {
        let port = if base_port == 443 { String::new() } else { format!(":{base_port}") };
        let host = if base_host.contains(':') && !base_host.starts_with('[') { format!("[{base_host}]") } else { base_host.to_string() };
        Ok(format!("https://{host}{port}{loc}"))
    } else {
        Err(E_INVALIDARG.into())
    }
}

unsafe fn query_location(req: *mut c_void) -> Result<String> {
    let mut len = 0u32;
    let ok = WinHttpQueryHeaders(req, WINHTTP_QUERY_LOCATION, None, None, &mut len, std::ptr::null_mut());
    if ok.is_ok() || Error::from_thread().code() != ERROR_INSUFFICIENT_BUFFER.to_hresult() || len == 0 || len > 16 * 1024 {
        return Err(E_INVALIDARG.into());
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2)];
    WinHttpQueryHeaders(req, WINHTTP_QUERY_LOCATION, None, Some(buf.as_mut_ptr() as _), &mut len, std::ptr::null_mut())?;
    let units = (len as usize / 2).min(buf.len());
    let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
    Ok(String::from_utf16_lossy(&buf[..end]))
}

/// What is longer than `limit` bytes is an error: a part of it could be taken for the whole. `so_far` hears how many there are.
pub fn fetch(url: &str, limit: usize, mut so_far: impl FnMut(usize)) -> Result<Vec<u8>> {
    let mut current = url.to_string();
    unsafe {
        for _ in 0..=MAX_REDIRECTS {
            let wide: Vec<u16> = current.encode_utf16().collect();
            // A length of 0 tells WinHTTP to look for a terminating NUL, which wide does not have.
            if wide.is_empty() {
                return Err(E_INVALIDARG.into());
            }
            let mut u = URL_COMPONENTS { dwStructSize: size_of::<URL_COMPONENTS>() as u32, dwHostNameLength: u32::MAX, dwUrlPathLength: u32::MAX, ..Default::default() };
            WinHttpCrackUrl(&wide, 0, &mut u)?;
            // Nothing the shell fetches has a reason to travel unencrypted or carry URL credentials.
            if u.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS || u.lpszHostName.is_null() || u.dwUserNameLength > 0 || u.dwPasswordLength > 0 {
                return Err(E_INVALIDARG.into());
            }
            let base = wide.as_ptr() as usize;
            let end = base + wide.len() * size_of::<u16>();
            let host_addr = u.lpszHostName.0 as usize;
            if host_addr < base || host_addr > end || !(host_addr - base).is_multiple_of(2) {
                return Err(E_INVALIDARG.into());
            }
            let host_len = u.dwHostNameLength as usize;
            if host_len == 0 || host_len > (end - host_addr) / 2 {
                return Err(E_INVALIDARG.into());
            }
            let host_slice = std::slice::from_raw_parts(u.lpszHostName.0, host_len);
            let host = HSTRING::from_wide(host_slice);
            let host_str = host.to_string();
            let after = (host_addr - base) / 2 + host_len;
            let path = HSTRING::from_wide(&request_path(&wide[after..]));
            let agent = HSTRING::from(concat!("Smooth/", env!("CARGO_PKG_VERSION")));
            let s = Handle::new(WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, None, None, 0))?;
            WinHttpSetTimeouts(s.0, 5000, 5000, 5000, 10000)?;
            let protos = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
            WinHttpSetOption(Some(s.0), WINHTTP_OPTION_SECURE_PROTOCOLS, Some(&protos.to_ne_bytes()))?;
            // No compression: with it, reading fails on some machines, and the documents are small.
            let c = Handle::new(WinHttpConnect(s.0, &host, u.nPort, 0))?;
            let r = Handle::new(WinHttpOpenRequest(c.0, w!("GET"), &path, None, None, std::ptr::null(), WINHTTP_FLAG_SECURE))?;
            let disable = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS;
            WinHttpSetOption(Some(r.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&disable.to_ne_bytes()))?;
            WinHttpSendRequest(r.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(r.0, std::ptr::null_mut())?;
            let (mut code, mut n) = (0u32, 4u32);
            WinHttpQueryHeaders(r.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, None, Some(&mut code as *mut _ as _), &mut n, std::ptr::null_mut())?;
            if matches!(code, 301 | 302 | 303 | 307 | 308) {
                let loc = query_location(r.0)?;
                current = resolve_redirect(&host_str, u.nPort, &loc)?;
                continue;
            }
            if code != 200 {
                return Err(Error::new(status(code), format!("HTTP {code}")));
            }
            let mut out = vec![];
            let mut b = [0u8; 16384];
            loop {
                let mut n = 0;
                WinHttpReadData(r.0, b.as_mut_ptr() as _, b.len() as u32, &mut n)?;
                if n == 0 {
                    break;
                }
                if out.len() + n as usize > limit {
                    return Err(ERROR_FILE_TOO_LARGE.into());
                }
                out.extend_from_slice(&b[..n as usize]);
                so_far(out.len());
            }
            return Ok(out);
        }
    }
    Err(E_INVALIDARG.into())
}

/// What follows the host in a URL, as the path of a request: `:port` is dropped, a missing path
/// becomes `/` (also before a query), and the `#fragment` is never sent.
fn request_path(rest: &[u16]) -> Vec<u16> {
    let rest = rest.strip_prefix(&[b':' as u16]).map_or(rest, |r| {
        let n = r.iter().take_while(|c| (b'0' as u16..=b'9' as u16).contains(c)).count();
        &r[n..]
    });
    let rest = &rest[..rest.iter().position(|c| *c == b'#' as u16).unwrap_or(rest.len())];
    let mut out = vec![];
    if rest.first() != Some(&(b'/' as u16)) {
        out.push(b'/' as u16);
    }
    out.extend_from_slice(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn path(s: &str) -> String {
        String::from_utf16(&request_path(&s.encode_utf16().collect::<Vec<_>>())).unwrap()
    }
    #[test]
    fn a_missing_path_is_the_root() {
        assert_eq!(path(""), "/");
        assert_eq!(path("?ics=1"), "/?ics=1");
        assert_eq!(path(":8443"), "/");
        assert_eq!(path(":8443?x=1#f"), "/?x=1");
    }
    #[test]
    fn paths_stay_and_fragments_go() {
        assert_eq!(path("/a/b?x=1#frag"), "/a/b?x=1");
        assert_eq!(path(":443/cal.ics#top"), "/cal.ics");
    }
    #[test]
    fn only_https_is_fetched() {
        assert!(fetch("http://example.com/a", 10, |_| {}).is_err());
        assert!(fetch("https://user:pass@example.com/a", 10, |_| {}).is_err());
        assert!(fetch("", 10, |_| {}).is_err());
    }
    #[test]
    fn redirects_stay_on_https() {
        assert_eq!(resolve_redirect("example.com", 443, "https://cdn.example.com/file").unwrap(), "https://cdn.example.com/file");
        assert_eq!(resolve_redirect("example.com", 443, "HTTPS://cdn.example.com/file").unwrap(), "HTTPS://cdn.example.com/file");
        assert_eq!(resolve_redirect("example.com", 443, "/next?a=1").unwrap(), "https://example.com/next?a=1");
        assert_eq!(resolve_redirect("example.com", 8443, "/next").unwrap(), "https://example.com:8443/next");
        assert!(resolve_redirect("example.com", 443, "http://example.com/downgrade").is_err());
        assert!(resolve_redirect("example.com", 443, "//evil.example/x").is_err());
        assert!(resolve_redirect("example.com", 443, "/bad\r\nheader").is_err());
        assert!(resolve_redirect("example.com", 443, "").is_err());
    }
}
