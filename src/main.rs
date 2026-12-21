#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

fn main() {
    #[cfg(target_os = "linux")]
    {
        use nsh_platform_linux::{AppOptions, AppSource, Appearance, Limits, run_app, set_ui_sets};

        set_ui_sets(vec![nsh_base::registry(), squirrel_nsh::registry()]);
        let options = AppOptions {
            app_id: "dev.squirrel.nsh".to_owned(),
            title: "Squirrel — ShadowQUIC".to_owned(),
            size: (1160, 760),
            appearance: Appearance::System,
            limits: Limits::standalone(),
            single_instance: false,
            ..AppOptions::default()
        };
        run_app(AppSource::Rust(squirrel_nsh::app_root()), options);
        // Ensure embedded ShadowQUIC and any installed Linux TUN policy routes are torn down on exit.
        let _ = squirrel_nsh::engine::stop_embedded_core();
    }

    #[cfg(target_os = "macos")]
    {
        use nsh_platform_macos::{AppOptions, AppSource, Appearance, Limits, run_app, set_ui_sets};

        set_ui_sets(vec![nsh_base::registry(), squirrel_nsh::registry()]);
        let options = AppOptions {
            app_id: "dev.squirrel.nsh".to_owned(),
            title: "Squirrel — ShadowQUIC".to_owned(),
            size: (1160, 760),
            appearance: Appearance::System,
            limits: Limits::standalone(),
            ..AppOptions::default()
        };
        let _ = run_app(AppSource::Rust(squirrel_nsh::app_root()), options);
        // Ensure embedded ShadowQUIC and any installed macOS utun routes/DNS are torn down on exit.
        let _ = squirrel_nsh::engine::stop_embedded_core();
    }

    #[cfg(target_os = "windows")]
    {
        use nsh_platform_windows::{
            AppOptions, AppSource, Appearance, Limits, run_app, set_ui_sets,
        };
        use windows::Win32::System::Console::SetConsoleCtrlHandler;
        use windows::core::BOOL;

        unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> BOOL {
            let _ = squirrel_nsh::engine::stop_embedded_core();
            BOOL(0)
        }

        // Best-effort cleanup if terminated via Ctrl+C, console close, logoff, or system shutdown.
        unsafe {
            let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
        }

        set_ui_sets(vec![nsh_base::registry(), squirrel_nsh::registry()]);
        let options = AppOptions {
            app_id: "dev.squirrel.nsh".to_owned(),
            title: "Squirrel — ShadowQUIC".to_owned(),
            size: (1160, 760),
            appearance: Appearance::System,
            limits: Limits::standalone(),
            single_instance: false,
            ..AppOptions::default()
        };
        let _ = run_app(AppSource::Rust(squirrel_nsh::app_root()), options);
        let _ = squirrel_nsh::engine::stop_embedded_core();
    }
}
