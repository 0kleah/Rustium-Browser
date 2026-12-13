fn main() {
    // Layout and the JavaScript engine recurse deeply on real pages; the 1 MB Windows default is too small.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") { println!("cargo:rustc-link-arg-bins=/STACK:268435456"); }
}
