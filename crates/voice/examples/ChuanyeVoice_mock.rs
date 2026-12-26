//! tests/test_voice.cpp 專用：用 WAV 檔代替麥克風。放在 examples，不會進安裝檔。
//! ChuanyeVoice_mock <wav>
#![windows_subsystem = "windows"]

fn main() -> std::process::ExitCode {
    let wav = std::env::args_os().nth(1).unwrap_or_default();
    voice::app::run(voice::audio::Source::Wav(wav.into()))
}
