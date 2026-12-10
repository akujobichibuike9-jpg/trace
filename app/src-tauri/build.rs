fn main() {
    // On Windows the app asks for administrator rights at launch, because
    // reading raw drives and S.M.A.R.T. data needs them.
    #[cfg(windows)]
    {
        let attrs = tauri_build::Attributes::new()
            .windows_attributes(tauri_build::WindowsAttributes::new().app_manifest(include_str!("app.manifest")));
        tauri_build::try_build(attrs).expect("failed to run tauri-build");
    }
    #[cfg(not(windows))]
    tauri_build::build()
}
