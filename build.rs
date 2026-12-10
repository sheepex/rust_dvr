fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-changed=packaging/windows/visor-dvr.rc");
    println!("cargo:rerun-if-changed=packaging/windows/visor-dvr.ico");
    embed_resource::compile_for(
        "packaging/windows/visor-dvr.rc",
        ["rustdvr"],
        embed_resource::NONE,
    )
    .manifest_required()
    .expect("failed to embed the Windows application icon");
}
