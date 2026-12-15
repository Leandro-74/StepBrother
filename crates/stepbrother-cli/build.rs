fn main() {
    #[cfg(windows)]
    {
        let icon = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/stepbrother.ico");
        println!("cargo:rerun-if-changed={}", icon.display());

        let mut resource = winresource::WindowsResource::new();
        resource.set_icon(icon.to_str().expect("icon path is valid UTF-8"));
        resource.compile().expect("failed to embed Windows icon");
    }
}
