include!("../../build/version.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../build/version.rs");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_TYPE");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_NAME");
    watch_git_refs();

    let version = resolved_version();
    println!("cargo:rustc-env=LX_MUSIC_VERSION={version}");
}
