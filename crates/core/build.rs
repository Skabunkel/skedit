//! Compiles the library that looks at a program's memory. Linux with glibc only,
//! and there is always a C compiler there: Rust needs one to link.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=heap/heap.c");
    println!("cargo::rerun-if-env-changed=CC");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default()).join("heap.so");
    let is = |key: &str, what: &str| env::var(key).is_ok_and(|v| v == what);
    // Going through the Rust compiler's idea of the target, not of this machine.
    let glibc = is("CARGO_CFG_TARGET_OS", "linux") && is("CARGO_CFG_TARGET_ENV", "gnu");
    let same = env::var("HOST").ok() == env::var("TARGET").ok();
    if glibc && (same || env::var_os("CC").is_some()) {
        let cc = env::var("CC").unwrap_or_else(|_| "cc".into());
        let mut c = Command::new(cc);
        c.args(["-O2", "-fPIC", "-shared", "-fvisibility=hidden", "-static-libgcc", "-o"]);
        c.arg(&out).args(["heap/heap.c", "-lpthread"]);
        match c.output() {
            Ok(o) if o.status.success() => return,
            Ok(o) => {
                let why = String::from_utf8_lossy(&o.stderr);
                let why = why.lines().next().unwrap_or("it did not say why");
                println!("cargo::warning=no memory profiling: {why}");
            }
            Err(e) => println!("cargo::warning=no memory profiling: cannot run cc: {e}"),
        }
    }
    if let Err(e) = fs::write(&out, []) {
        println!("cargo::error=cannot write {}: {e}", out.display());
    }
}
