use std::{env, path::Path, process::Command};

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn version_from_tag(tag: &str) -> Option<String> {
    let version = tag.strip_prefix('v').unwrap_or(tag);
    (!version.is_empty()
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-+".contains(&byte)))
    .then(|| version.to_owned())
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_TYPE");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_NAME");

    // Watch both loose and packed refs, including the shared refs in worktrees.
    // Packing loose refs also changes refs/, so a newly created packed-refs file
    // will be picked up on the next run without watching the whole object store.
    for name in ["HEAD", "refs", "packed-refs", "shallow"] {
        if let Some(path) = git(&["rev-parse", "--path-format=absolute", "--git-path", name]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }

    let release_version = if env::var("GITHUB_REF_TYPE").as_deref() == Ok("tag") {
        env::var("GITHUB_REF_NAME")
            .ok()
            .and_then(|tag| version_from_tag(&tag))
    } else {
        None
    };
    let version = release_version
        .or_else(|| {
            git(&["describe", "--tags", "--match", "v[0-9]*"])
                .and_then(|tag| version_from_tag(&tag))
        })
        .unwrap_or_else(|| env::var("CARGO_PKG_VERSION").expect("Cargo package version"));
    println!("cargo:rustc-env=LX_MUSIC_VERSION={version}");
}
