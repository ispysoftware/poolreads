use std::process::Command;

fn main() {
    let target = |part: &str| std::env::var(format!("CARGO_CFG_TARGET_{part}")).unwrap_or_default();
    if target("OS") == "macos" && target("ARCH") == "x86_64" {
        link_compiler_runtime();
    }
    tauri_build::build()
}

/// LAME checks what the processor can do in a way that needs clang's own runtime library on Intel
/// Macs. Rust leaves that library out, so it's added here.
fn link_compiler_runtime() {
    let out = Command::new("clang").arg("--print-search-dirs").output().expect("clang should be installed");
    let said = String::from_utf8_lossy(&out.stdout);
    let runtime = said
        .lines()
        .find_map(|l| l.strip_prefix("libraries: ="))
        .into_iter()
        .flat_map(|dirs| dirs.split(':'))
        .map(|dir| format!("{dir}/lib/darwin/libclang_rt.osx.a"))
        .find(|path| std::path::Path::new(path).is_file())
        .expect("clang's runtime library should come with it");
    println!("cargo:rustc-link-arg={runtime}");
}
