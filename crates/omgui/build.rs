fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=app.rc");
        println!("cargo:rerun-if-changed=icons/omp.ico");
        embed_resource::compile_for("app.rc", ["omgui"], embed_resource::NONE).manifest_optional().unwrap();
    }
}
