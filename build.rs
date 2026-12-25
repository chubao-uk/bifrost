fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=web/dist");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        assert!(
            std::path::Path::new("web/dist/index.html").is_file(),
            "build the embedded frontend first with npm ci --prefix web && npm run build --prefix web"
        );
    }
}
