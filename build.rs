include!("build/version.rs");

/// Windows version resources use four 16-bit numeric fields; map a release
/// version such as `1.0.2-3-gabcdef0` to `1.0.2.0`.
#[cfg(windows)]
fn numeric_version(version: &str) -> (String, u64) {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = [0u16; 4];
    for (slot, part) in parts.iter_mut().zip(core.split('.').take(4)) {
        *slot = part.parse::<u16>().unwrap_or(0);
    }
    let text = format!("{}.{}.{}.{}", parts[0], parts[1], parts[2], parts[3]);
    let packed = (u64::from(parts[0]) << 48)
        | (u64::from(parts[1]) << 32)
        | (u64::from(parts[2]) << 16)
        | u64::from(parts[3]);
    (text, packed)
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/version.rs");
    println!("cargo:rerun-if-changed=resources/icons/icon.ico");
    println!("cargo:rerun-if-changed=resources/icons/hicolor");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_TYPE");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_NAME");
    watch_git_refs();
    let version = resolved_version();
    println!("cargo:rustc-env=LX_MUSIC_VERSION={version}");

    #[cfg(windows)]
    {
        let (numeric, packed) = numeric_version(&version);
        let ico = std::path::Path::new("resources/icons/icon.ico");
        assert!(
            ico.is_file(),
            "missing resources/icons/icon.ico; run scripts/generate-icons.py"
        );
        let mut res = winres::WindowsResource::new();
        res.set_icon("resources/icons/icon.ico");
        res.set_language(0x0409);
        // Complete version metadata keeps the unsigned build identifiable in
        // Explorer and gives reputation/heuristic scanners real publisher data.
        res.set("ProductName", "LX Music");
        res.set("FileDescription", "LX Music Desktop (GTK4)");
        res.set("CompanyName", "LX Music contributors");
        res.set(
            "LegalCopyright",
            "Copyright (c) LX Music contributors. Licensed under Apache-2.0.",
        );
        res.set("OriginalFilename", "lx-music.exe");
        res.set("InternalName", "lx-music");
        res.set("FileVersion", &numeric);
        res.set("ProductVersion", &version);
        res.set_version_info(winres::VersionInfo::FILEVERSION, packed);
        res.set_version_info(winres::VersionInfo::PRODUCTVERSION, packed);
        res.set_manifest(&format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="org.lxmusic.gtk" version="{numeric}" processorArchitecture="amd64"/>
  <description>LX Music Desktop</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2,PerMonitor</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 / 11 -->
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
      <!-- Windows 8.1 -->
      <supportedOS Id="{{1f676c76-80e1-4239-95bb-83d0f6d0da78}}"/>
      <!-- Windows 8 -->
      <supportedOS Id="{{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}}"/>
    </application>
  </compatibility>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#
        ));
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
