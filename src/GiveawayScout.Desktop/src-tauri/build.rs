fn main() {
    if std::env::var_os("CARGO_FEATURE_UI_TESTS").is_some()
        && std::env::var("PROFILE").as_deref() != Ok("debug")
    {
        panic!("ui-tests is forbidden outside the debug profile");
    }
    tauri_build::build();
}
