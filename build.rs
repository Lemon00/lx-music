fn main() {
    println!("cargo:rerun-if-changed=resources/icons/icon.ico");
    println!("cargo:rerun-if-changed=resources/icons/hicolor");

    #[cfg(windows)]
    {
        let ico = std::path::Path::new("resources/icons/icon.ico");
        if !ico.is_file() {
            println!("cargo:warning=missing resources/icons/icon.ico — Windows exe will have no icon");
            return;
        }
        let mut res = winres::WindowsResource::new();
        res.set_icon("resources/icons/icon.ico");
        res.set("ProductName", "LX Music");
        res.set("FileDescription", "LX Music");
        if let Err(e) = res.compile() {
            // Still warn (don't hard-fail CI without an RC toolchain), but make it loud.
            println!("cargo:warning=failed to embed Windows icon via winres: {e}");
            println!(
                "cargo:warning=Install Windows SDK (rc.exe) or MinGW windres, then cargo clean && cargo build"
            );
        }
    }
}
