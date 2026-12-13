//! Compile the C program against the producer's header, with warnings as errors.

fn main() {
    if std::env::var("CARGO_CFG_UNIX").is_err() {
        return;
    }
    let c = "../tests/c/first_frame.c";
    cc::Build::new()
        .file(c)
        .include("../include")
        .flag("-std=c11")
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true)
        .compile("odp_first_frame");
    println!("cargo:rerun-if-changed={c}");
    println!("cargo:rerun-if-changed=../include/origami_display_producer.h");
}
