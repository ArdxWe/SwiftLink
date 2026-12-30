use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let icon = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../assets/SwiftLink.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-env-changed=ZIG");

    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    let icon = fs::canonicalize(&icon)
        .unwrap_or_else(|e| panic!("missing Windows icon {}: {e}", icon.display()));
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("SwiftLink.rc");
    let res_path = out_dir.join("SwiftLink.res");

    // Forward slashes work in both Microsoft rc.exe and zig rc.
    let icon_escaped = icon.to_string_lossy().replace('\\', "/");
    fs::write(&rc_path, format!("1 ICON \"{icon_escaped}\"\n"))
        .expect("failed to write Windows resource script");

    compile_resource(&rc_path, &res_path);
    println!("cargo:rustc-link-arg-bin=swiftlink-win={}", res_path.display());
}

fn compile_resource(rc: &Path, res: &Path) {
    if let Some(zig) = env::var_os("ZIG") {
        let status = Command::new(&zig)
            .arg("rc")
            .arg("--")
            .arg(rc)
            .arg(res)
            .status()
            .expect("failed to invoke zig rc");
        assert!(status.success(), "zig rc failed with {status}");
        return;
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        for tool in ["rc.exe", "llvm-rc"] {
            if let Ok(status) = Command::new(tool)
                .args(["/nologo", "/fo"])
                .arg(res)
                .arg(rc)
                .status()
            {
                assert!(status.success(), "{tool} failed with {status}");
                return;
            }
        }
        panic!("could not find rc.exe or llvm-rc to embed SwiftLink.ico");
    }

    for tool in ["x86_64-w64-mingw32-windres", "windres", "llvm-windres"] {
        if let Ok(status) = Command::new(tool)
            .args(["-O", "res", "-i"])
            .arg(rc)
            .arg("-o")
            .arg(res)
            .status()
        {
            assert!(status.success(), "{tool} failed with {status}");
            return;
        }
    }
    panic!("could not find zig rc or windres to embed SwiftLink.ico");
}
