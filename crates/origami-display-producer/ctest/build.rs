//! Compile the C program against the producer's header, with warnings as errors.

fn main() {
    if std::env::var("CARGO_CFG_UNIX").is_err() {
        return;
    }
    let sources = [
        "../tests/c/first_frame.c",
        "../tests/c/conformance_host.c",
        "../tests/c/extras.c",
    ];
    cc::Build::new()
        .files(sources)
        .include("../include")
        .flag("-std=c11")
        .flag("-pthread")
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true)
        .compile("odp_c_hosts");
    for c in sources {
        println!("cargo:rerun-if-changed={c}");
    }
    println!("cargo:rerun-if-changed=../include/origami_display_producer.h");
}
