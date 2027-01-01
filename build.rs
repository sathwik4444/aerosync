use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(feature = "wayland-native")]
fn find_wayland_protocols_dir() -> PathBuf {
    if let Ok(output) = Command::new("pkg-config")
        .args(["--variable=pkgdatadir", "wayland-protocols"])
        .output()
    {
        if output.status.success() {
            let dir = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !dir.is_empty() && Path::new(&dir).is_dir() {
                return PathBuf::from(dir);
            }
        }
    }

    for candidate in [
        "/usr/share/wayland-protocols",
        "/usr/local/share/wayland-protocols",
    ] {
        let p = Path::new(candidate);
        if p.is_dir() {
            return p.to_path_buf();
        }
    }

    panic!(
        "wayland-protocols not found. Install wayland-protocols (and mesa, libdrm, libglvnd), \
         or build with `--no-default-features` to use Mutter/Portal backends only."
    );
}

#[cfg(feature = "wayland-native")]
fn pkg_config_cflags(pkg: &str) -> Vec<String> {
    if let Ok(output) = Command::new("pkg-config")
        .args(["--cflags", pkg])
        .output()
    {
        if output.status.success() {
            return String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .map(|s| s.to_string())
                .collect();
        }
    }
    Vec::new()
}

fn main() {
    #[cfg(feature = "wayland-native")]
    {
        println!("cargo:rerun-if-changed=src/wayland_bridge.c");
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
        let proto_root = find_wayland_protocols_dir();

        let protocols = [
            (
                proto_root.join("staging/ext-foreign-toplevel-list/ext-foreign-toplevel-list-v1.xml"),
                "ext-foreign-toplevel-list-v1",
            ),
            (
                proto_root.join("staging/ext-image-capture-source/ext-image-capture-source-v1.xml"),
                "ext-image-capture-source-v1",
            ),
            (
                proto_root.join("staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml"),
                "ext-image-copy-capture-v1",
            ),
            (
                proto_root.join("stable/linux-dmabuf/linux-dmabuf-v1.xml"),
                "linux-dmabuf-v1",
            ),
        ];

        let mut c_files: Vec<PathBuf> = vec![PathBuf::from("src/wayland_bridge.c")];

        for (xml, name) in &protocols {
            assert!(
                xml.exists(),
                "Missing protocol XML {:?}. Please upgrade wayland-protocols (>= 1.41) \
                 or build with `--no-default-features`.",
                xml
            );
            println!("cargo:rerun-if-changed={}", xml.display());
            let hdr = out_dir.join(format!("{}-client-protocol.h", name));
            let src = out_dir.join(format!("{}-protocol.c", name));

            let st_h = Command::new("wayland-scanner")
                .arg("client-header")
                .arg(xml)
                .arg(&hdr)
                .status()
                .expect("Failed to run wayland-scanner (install wayland)");
            assert!(st_h.success(), "wayland-scanner client-header failed for {:?}", xml);

            let st_c = Command::new("wayland-scanner")
                .arg("private-code")
                .arg(xml)
                .arg(&src)
                .status()
                .expect("Failed to run wayland-scanner (install wayland)");
            assert!(st_c.success(), "wayland-scanner private-code failed for {:?}", xml);

            c_files.push(src);
        }

        let cc = env::var("CC").unwrap_or_else(|_| "cc".to_string());
        let ar = env::var("AR").unwrap_or_else(|_| "ar".to_string());

        let mut extra_cflags = Vec::new();
        for pkg in ["wayland-client", "gbm", "libdrm", "egl", "glesv2"] {
            extra_cflags.extend(pkg_config_cflags(pkg));
        }
        if !extra_cflags.iter().any(|f| f.contains("libdrm")) {
            extra_cflags.push("-I/usr/include/libdrm".to_string());
        }

        let mut obj_files: Vec<PathBuf> = Vec::new();
        for (idx, c_path) in c_files.iter().enumerate() {
            let obj = out_dir.join(format!("wl_obj_{}.o", idx));
            let status = Command::new(&cc)
                .args([
                    "-O3",
                    "-fPIC",
                    "-D_GNU_SOURCE",
                    "-Wall",
                    "-Wextra",
                    "-Wno-unused-parameter",
                    "-c",
                ])
                .args(&extra_cflags)
                .arg("-I")
                .arg(&out_dir)
                .arg(c_path)
                .arg("-o")
                .arg(&obj)
                .status()
                .expect("Failed to invoke C compiler for Wayland bridge");
            assert!(status.success(), "C compiler failed on {:?}", c_path);
            obj_files.push(obj);
        }

        let lib_path = out_dir.join("libaero_sync_wl.a");
        let _ = std::fs::remove_file(&lib_path);
        let mut ar_cmd = Command::new(&ar);
        ar_cmd.arg("rcs").arg(&lib_path);
        for obj in &obj_files {
            ar_cmd.arg(obj);
        }
        let st_ar = ar_cmd.status().expect("Failed to invoke ar");
        assert!(st_ar.success(), "ar failed to create libaero_sync_wl.a");

        println!("cargo:rustc-link-search=native={}", out_dir.display());
        println!("cargo:rustc-link-lib=static=aero_sync_wl");
        println!("cargo:rustc-link-lib=wayland-client");
        println!("cargo:rustc-link-lib=gbm");
        println!("cargo:rustc-link-lib=drm");
        println!("cargo:rustc-link-lib=EGL");
        println!("cargo:rustc-link-lib=GLESv2");
    }

    #[cfg(not(feature = "wayland-native"))]
    {
        let _ = (env::var("OUT_DIR"), Path::new("."), PathBuf::new(), Command::new("true"));
    }
}
