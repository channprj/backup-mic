use backup_mic_lib::transcription::helper;

fn main() {
    // Before anything of Tauri starts, so the helper never gets a menu-bar item of its own.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|argument| argument == helper::FLAG)
    {
        helper::serve();
    }
    backup_mic_lib::run();
}
