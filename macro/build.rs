fn main() {
    println!("cargo:rerun-if-changed=../host/win/tinydroid.o");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        println!("cargo:rustc-link-arg-bins={manifest}/../host/win/tinydroid.o");
    }
}
