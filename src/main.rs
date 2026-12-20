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
}
