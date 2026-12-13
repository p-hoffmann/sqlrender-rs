fn main() {
    // The module's own (linear memory) stack, which the runtime's call stack limit keeps small;
    // `MAX_NESTING` in src/lib.rs bounds the nesting.
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg-cdylib=-zstack-size=8388608");
    }
}
