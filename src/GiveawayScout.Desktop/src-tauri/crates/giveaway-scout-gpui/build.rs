use std::{env, fs, path::Path};
fn main() {
    static_vcruntime::metabuild();
    println!("cargo:rerun-if-changed=assets");
    let mut arms = String::new();
    for entry in fs::read_dir("assets/icons").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|v| v.to_str()) != Some("svg") {
            continue;
        }
        let filename = path.file_name().unwrap().to_str().unwrap();
        arms.push_str(&format!(
            "{filename:?} => Some(&include_bytes!({:?})[..]),\n",
            path.canonicalize().unwrap()
        ));
    }
    fs::write(
        Path::new(&env::var("OUT_DIR").unwrap()).join("icons.rs"),
        format!("match path {{ {arms} _=> None }}"),
    )
    .unwrap();
    if env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("FileDescription", "Giveaway Scout")
            .set("ProductName", "Giveaway Scout")
            .compile()
            .expect("Windows application resources");
    }
}
