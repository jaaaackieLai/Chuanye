#![windows_subsystem = "windows"]

fn main() -> std::process::ExitCode {
    voice::app::run(voice::audio::Source::Microphone)
}
