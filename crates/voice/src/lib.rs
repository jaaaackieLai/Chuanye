//! 語音聽寫：按快捷鍵說話，用語音模型轉成文字，再送到目前的應用程式。
//! 錄音只在記憶體中處理，不存檔，也不連網；只有使用者按下「下載」才會連網下載語音模型。
pub mod app;
pub mod assets;
pub mod audio;
pub mod capsule;
pub mod dictation;
pub mod insert;
pub mod keys;
pub mod overlay;
pub mod speech;
pub mod startup;
pub mod text;
mod window;
