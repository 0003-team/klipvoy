use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/klipvoy.ico");
    println!("cargo:rerun-if-changed=assets/klipvoy.rc");

    #[cfg(windows)]
    {
        // Embed Windows .ico resource via MinGW windres when building on the GNU toolchain.
        if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu") {
            return;
        }
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
        let out_obj = out_dir.join("klipvoy_icon.o");
        let windres = if PathBuf::from(r"C:\mingw64\bin\windres.exe").exists() {
            r"C:\mingw64\bin\windres.exe"
        } else {
            "windres"
        };

        // Run inside `assets/` using relative paths so MinGW windres avoids apostrophes in `project's`.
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
