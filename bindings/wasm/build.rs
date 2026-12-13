fn main() {
    // Deep statements recurse in the parser and the generator and wasm32 cannot grow its stack,
    // so the module gets a large one; `MAX_NESTING` in src/lib.rs is what keeps within it.
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg-cdylib=-zstack-size=33554432");
    }
}
