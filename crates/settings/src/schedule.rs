//! 每日檢查更新的排程（工作排程器，一般權限）
use std::{
    env, fs,
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Command, Stdio},
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible},
        System::Threading::{CREATE_NO_WINDOW, WaitForSingleObject},
    },
    core::PWSTR,
};

pub fn register() -> bool {
    let (Some(user), Ok(exe)) = (user(), env::current_exe()) else { return false };
    let file = env::temp_dir().join(format!("chuanye-task-{}.xml", std::process::id()));
    let xml: Vec<u8> = format!("\u{FEFF}{}", task_xml(&user, &exe.to_string_lossy())).encode_utf16().flat_map(u16::to_le_bytes).collect();
    let ok = fs::write(&file, xml).is_ok() && schtasks(&["/Create", "/F", "/TN", &task_name(&user), "/XML", &file.to_string_lossy()]);
    let _ = fs::remove_file(file);
    ok
}

pub fn unregister() -> bool {
    schtasks(&["/Delete", "/F", "/TN", &task_name(&user().unwrap_or_default())])
}

/// 「電腦或網域\使用者」
fn user() -> Option<String> {
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: len 是 buf 的長度；成功時改成不含結尾 0 的字數
    let ok = unsafe { GetUserNameExW(NameSamCompatible, Some(PWSTR(buf.as_mut_ptr())), &mut len) } != 0;
    ok.then(|| String::from_utf16_lossy(&buf[..len as usize])).filter(|u| !u.is_empty())
}

fn task_name(user: &str) -> String {
    format!("Chuanye Update Check - {}", user.rsplit('\\').next().unwrap_or_default())
}

fn task_xml(user: &str, exe: &str) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">",
            "<RegistrationInfo><Description>每天檢查一次川頁有沒有新版；只通知，不會自行安裝。可在川頁設定中關閉。</Description></RegistrationInfo>",
            "<Triggers><CalendarTrigger><StartBoundary>2026-01-01T12:00:00</StartBoundary><RandomDelay>PT1H</RandomDelay><ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay></CalendarTrigger></Triggers>",
            "<Principals><Principal id=\"Author\"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>",
            "<Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<StartWhenAvailable>true</StartWhenAvailable><RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable><ExecutionTimeLimit>PT13H</ExecutionTimeLimit></Settings>",
            "<Actions Context=\"Author\"><Exec><Command>{exe}</Command><Arguments>/check</Arguments></Exec></Actions></Task>",
        ),
        user = escape(user),
        exe = escape(exe)
    )
}

fn schtasks(args: &[&str]) -> bool {
    let exe = common::system_dir().join("schtasks.exe");
    let Ok(mut child) = Command::new(exe).args(args).creation_flags(CREATE_NO_WINDOW.0).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    // SAFETY: child 存在期間控制代碼有效。最多等 30 秒，安裝檔不能因為排程服務沒有回應而卡住
    unsafe { WaitForSingleObject(HANDLE(child.as_raw_handle()), 30_000) };
    matches!(child.try_wait(), Ok(Some(status)) if status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_uses_current_user_and_escapes_xml() {
        assert_eq!(task_name("PC\\某人"), "Chuanye Update Check - 某人");
        let xml = task_xml("PC\\a&b", "C:\\<x>\\ChuanyeSettings.exe");
        assert!(xml.contains("<UserId>PC\\a&amp;b</UserId>"));
        assert!(xml.contains("<Command>C:\\&lt;x&gt;\\ChuanyeSettings.exe</Command><Arguments>/check</Arguments>"));
        assert!(user().is_some_and(|u| u.contains('\\')));
    }
}
