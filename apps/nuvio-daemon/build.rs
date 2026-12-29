use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=nuvio-daemon.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let manifest_path = manifest_dir.join("nuvio-daemon.manifest");
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    // `tauri` enables `muda/common-controls-v6` across workspace builds, which imports
    // `TaskDialogIndirect` from comctl32.dll v6. Embed a Common-Controls v6 manifest so
    // `nuvio-daemon` and its unit-test binaries never fail with STATUS_ENTRYPOINT_NOT_FOUND.
    if target_env == "msvc" {
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest_path.display());
        return;
    }

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("nuvio-daemon-manifest.rc");
    let obj_path = out_dir.join("nuvio-daemon-manifest.o");
    let escaped_manifest = manifest_path.display().to_string().replace('\\', "/");
    // Resource ID 1 = CREATEPROCESS_MANIFEST_RESOURCE_ID, type 24 = RT_MANIFEST.
    std::fs::write(&rc_path, format!("1 24 \"{escaped_manifest}\"\n")).expect("write manifest rc");

    let status = std::process::Command::new("windres")
        .arg("-i")
        .arg(&rc_path)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj_path)
        .status()
        .expect("run windres for Common-Controls v6 manifest");
    assert!(status.success(), "windres failed with status {status}");

    println!("cargo:rustc-link-arg={}", obj_path.display());
}
