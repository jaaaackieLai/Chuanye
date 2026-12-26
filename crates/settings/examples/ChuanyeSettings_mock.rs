//! tests/test_update_ui.py 專用：更新來源改成本機的模擬伺服器。放在 examples，不會進安裝檔。
#![windows_subsystem = "windows"]

fn main() -> std::process::ExitCode {
    settings::run("http://127.0.0.1:18765/good")
}
