fn main() {
    println!("cargo:rerun-if-changed=resources/icons/icon.ico");
    println!("cargo:rerun-if-changed=resources/icons/hicolor");

    #[cfg(windows)]
    {
        let ico = std::path::Path::new("resources/icons/icon.ico");
        assert!(
            ico.is_file(),
            "missing resources/icons/icon.ico; run scripts/generate-icons.py"
        );
        let mut res = winres::WindowsResource::new();
        res.set_icon("resources/icons/icon.ico");
        res.set("ProductName", "LX Music");
        res.set("FileDescription", "LX Music");
        res.set_manifest(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2,PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#,
        );
        res.compile()
            .expect("cannot embed Windows icon; install windres (MinGW) or rc.exe (Windows SDK)");
        // A resource-only static archive can be discarded by the GNU linker.
        // Link the COFF object directly into the actual desktop executable.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
            && std::env::var_os("CARGO_FEATURE_DESKTOP").is_some()
        {
            let object =
                std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("resource.o");
            println!("cargo:rustc-link-arg-bin=lx-music={}", object.display());
        }
    }
}
