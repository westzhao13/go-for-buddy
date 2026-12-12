fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/tray-running.ico");
    println!("cargo:rerun-if-changed=assets/tray-stopped.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let compiled = embed_resource::compile("assets/app.rc", embed_resource::NONE);
        if cfg!(target_os = "windows") {
            compiled
                .manifest_required()
                .expect("failed to compile Windows resource script");
        } else {
            let _ = compiled.manifest_optional();
        }
    }
}
