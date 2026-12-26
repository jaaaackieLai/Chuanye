use std::ffi::c_void;
use windows::{
    Win32::Networking::WinHttp::*,
    core::{PCWSTR, PWSTR, w},
};

struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void) -> Option<Handle> {
        (!h.is_null()).then_some(Handle(h))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: 控制代碼由 WinHttp 建立，只在這裡關閉一次
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

/// 回傳 HTTP 狀態碼；None = 連線失敗或中途斷線。內容分段交給 sink，sink 回傳 false 表示中止。
/// WinHTTP 預設會跟隨轉址，但拒絕從 HTTPS 降級到 HTTP，並檢查憑證。
pub fn get(url: &str, mut sink: impl FnMut(&[u8]) -> bool) -> Option<u32> {
    let url: Vec<u16> = url.encode_utf16().collect();
    let (mut host, mut path) = ([0u16; 256], [0u16; 2048]);
    let mut parts = URL_COMPONENTS {
        dwStructSize: size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host.as_mut_ptr()),
        dwHostNameLength: host.len() as u32,
        lpszUrlPath: PWSTR(path.as_mut_ptr()),
        dwUrlPathLength: path.len() as u32,
        ..Default::default()
    };
    // SAFETY: parts 指向的兩個緩衝區長度正確，且在函式結束前都有效；成功時內容以 0 結尾。
    // 每個控制代碼都檢查過才使用，並且依建立的相反順序關閉。
    unsafe {
        WinHttpCrackUrl(&url, 0, &mut parts).ok()?;
        let session = Handle::new(WinHttpOpen(w!("Chuanye-Updater"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 20_000);
        let connection = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), parts.nPort, 0))?;
        let secure = if parts.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let request = Handle::new(WinHttpOpenRequest(connection.0, w!("GET"), PCWSTR(path.as_ptr()), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_REFRESH | secure))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;
        let (mut code, mut size) = (0u32, size_of::<u32>() as u32);
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some(&raw mut code as _), &mut size, std::ptr::null_mut()).ok()?;
        if code != 200 {
            return Some(code);
        }
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut n = 0;
            WinHttpReadData(request.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut n).ok()?;
            if n == 0 || !sink(&buf[..n as usize]) {
                return Some(code);
            }
        }
    }
}
