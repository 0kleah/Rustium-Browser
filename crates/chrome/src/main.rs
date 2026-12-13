//! The Rustium browser window and its command line.
#![windows_subsystem = "windows"]

mod headless;
mod profile;
mod ui;
mod window;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| matches!(a.as_str(), "--screenshot" | "--dump-text" | "--eval" | "--version" | "--help" | "--stats")) {
        attach_console();
        std::process::exit(headless::run(&args));
    }
    if let Err(e) = window::run(args.into_iter().find(|a| !a.starts_with("--"))) {
        attach_console();
        eprintln!("Rustium could not start: {e}");
        std::process::exit(1);
    }
}

/// A windowed program has no console of its own, so borrow the one it was started from.
fn attach_console() {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" { fn AttachConsole(pid: u32) -> i32; fn GetStdHandle(n: u32) -> isize; }
        // SAFETY: both calls take plain integers and have no memory preconditions.
        unsafe { if GetStdHandle(-11i32 as u32) <= 0 { AttachConsole(u32::MAX); } }
    }
}
