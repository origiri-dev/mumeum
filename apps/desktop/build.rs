fn main() {
    let mut libraries = origiri_build::library_paths();
    libraries.insert(
        "explorer".to_string(),
        std::env::var("DEP_MUMEUM_EXPLORER_UI_DIR")
            .expect("mumeum-explorer must be a dependency")
            .into(),
    );
    libraries.insert(
        "preview".to_string(),
        std::env::var("DEP_MUMEUM_PREVIEW_UI_DIR")
            .expect("mumeum-preview must be a dependency")
            .into(),
    );
    libraries.insert(
        "properties".to_string(),
        std::env::var("DEP_MUMEUM_PROPERTIES_UI_DIR")
            .expect("mumeum-properties must be a dependency")
            .into(),
    );
    let config = slint_build::CompilerConfiguration::new().with_library_paths(libraries);
    origiri_build::compile_mirrored("ui/app.slint", "AppWindow", &[], config).unwrap();
}
