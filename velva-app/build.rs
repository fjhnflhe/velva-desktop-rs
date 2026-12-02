fn main() {
    println!("cargo:rerun-if-changed=assets/velva.ico");

    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("assets/velva.ico")
        .compile()
        .expect("failed to embed Windows application icon");
}
