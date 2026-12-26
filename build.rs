use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/klipvoy.ico");
    println!("cargo:rerun-if-changed=assets/klipvoy.rc");

    #[cfg(windows)]
    {
        let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

        if target_env == "msvc" {
            // Official GitHub Actions (windows-latest MSVC) icon & metadata embedding
            let mut res = winresource::WindowsResource::new();
            res.set_icon("assets/klipvoy.ico");
            res.set("ProductName", "Klipvoy");
            res.set("FileDescription", "Klipvoy — Offline Clipboard & Screenshot Memory");
            if let Err(e) = res.compile() {
                println!("cargo:warning=winresource failed ({e}); exe icon skipped");
            }
        } else if target_env == "gnu" {
            // Local GNU/MinGW builds: run inside `assets/` with relative paths to avoid
            // apostrophes in paths like `project's` breaking windres.
            let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
            let out_obj = out_dir.join("klipvoy_icon.o");
            let windres = if PathBuf::from(r"C:\mingw64\bin\windres.exe").exists() {
                r"C:\mingw64\bin\windres.exe"
            } else {
                "windres"
            };
            let status = Command::new(windres)
                .current_dir("assets")
                .args([
                    "-i",
                    "klipvoy.rc",
                    "-O",
                    "coff",
                    "-o",
                    out_obj.to_str().expect("valid OUT_DIR path"),
                ])
                .status();
            match status {
                Ok(s) if s.success() => {
                    println!("cargo:rustc-link-arg={}", out_obj.display());
                }
                Ok(s) => {
                    println!("cargo:warning=windres exited with status {s}; exe icon skipped");
                }
                Err(e) => {
                    println!("cargo:warning=windres unavailable ({e}); exe icon skipped");
                }
            }
        }
    }
}
