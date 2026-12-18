fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // iris's camera crate brings windows 0.34, whose libwindows.a binds WaitOnAddress to vertdll.dll
    // and crashes outside enclaves. MinGW's own import library, linked first, wins that symbol.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "gnu")
    {
        println!("cargo:rustc-link-lib=static:+whole-archive=synchronization");
    }
    // The same on msvc, where an import library is searched only for what is unresolved when the
    // linker reaches it, which windows 0.34's is first. Naming the symbols up front makes ours first.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc")
    {
        println!("cargo:rustc-link-lib=synchronization");
        for symbol in ["WaitOnAddress", "WakeByAddressAll"] {
            println!("cargo:rustc-link-arg-bins=/INCLUDE:__imp_{symbol}");
        }
    }
}
