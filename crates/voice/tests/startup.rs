//! 登入時自動啟動的測試。CHUANYE_HOME 有設定時使用另一個登錄機碼，不會碰到真正的 Run
use common::AppConfig;
use voice::startup;

#[test]
fn run_entry_follows_the_setting() {
    // SAFETY: 這個測試程式只有這一個測試會讀寫環境變數
    unsafe { std::env::set_var("CHUANYE_HOME", std::env::temp_dir().join("chuanye-startup")) };
    let exe = std::path::Path::new(r"C:\Program Files\Chuanye\9.8.7\ChuanyeVoice.exe");
    assert!(startup::register(exe));
    assert_eq!(startup::registered().as_deref(), Some(r#""C:\Program Files\Chuanye\9.8.7\ChuanyeVoice.exe""#));
    startup::apply(&AppConfig { voice: false, ..Default::default() });
    assert_eq!(startup::registered(), None);
    startup::apply(&AppConfig { voice: false, ..Default::default() });        // 本來就沒有時也不算錯
    startup::remove_test_key();
}
