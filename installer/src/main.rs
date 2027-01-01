use hexu_installer::{self as installer, Args};
use std::{env, process};

#[cfg(windows)]
fn attach_parent_console_if_needed() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    #[allow(
        deprecated,
        reason = "Use the same portable ring provider as hexu for HTTPS TLS"
    )]
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("TLS provider already installed");

    let raw_args: Vec<String> = env::args().skip(1).collect();
    let parsed = Args::parse(&raw_args);

    let args = match parsed {
        Ok(args) => args,
        Err(err) => {
            #[cfg(windows)]
            attach_parent_console_if_needed();
            eprintln!("hexu-installer: {err}");
            process::exit(2);
        }
    };

    let code = if args.wants_console() {
        #[cfg(windows)]
        attach_parent_console_if_needed();
        installer::run_headless(&args)
    } else {
        #[cfg(windows)]
        {
            installer::gui_windows::run_gui(&args)
        }
        #[cfg(not(windows))]
        {
            installer::run_headless(&args)
        }
    };
    process::exit(code);
}
