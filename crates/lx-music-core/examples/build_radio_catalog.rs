//! cargo run -p lx-music-core --example build_radio_catalog -- <export.json> [labels.json] [output.bin]
use lx_music_core::radio::{binary::Catalog, import::parse_export};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf};

fn main() -> anyhow::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    anyhow::ensure!(
        (1..=3).contains(&args.len()),
        "需要 export.json；可选 labels.json、output.bin"
    );
    let source = std::fs::read_to_string(&args[0])?;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let labels_path = args
        .get(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("docs/radio-source-labels.json"));
    let labels = std::fs::read_to_string(labels_path)?;
    let (records, report) = parse_export(&source, &labels)?;
    anyhow::ensure!(!records.is_empty(), "没有可接入的电台，保留原目录");
    let path = args
        .get(2)
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("crates/lx-music-core/assets/radio-catalog.bin"));
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut hasher = Sha256::new();
    hasher.update(source.as_bytes());
    hasher.update([0]);
    hasher.update(labels.as_bytes());
    hasher.update(lx_music_core::radio::import::POLICY_VERSION.as_bytes());
    let revision = hex::encode(hasher.finalize());
    let meta = BTreeMap::from([
        (
            "source".into(),
            PathBuf::from(&args[0])
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ),
        (
            "catalog_version".into(),
            lx_music_core::radio::catalog::CATALOG_VERSION.into(),
        ),
        (
            "classifier_version".into(),
            lx_music_core::radio::classifier::CLASSIFIER_VERSION.into(),
        ),
        (
            "source_policy".into(),
            lx_music_core::radio::import::POLICY_VERSION.into(),
        ),
        ("bundle_revision".into(), revision.clone()),
    ]);
    let catalog = Catalog::write(&temporary, records.into_iter().map(Ok), &meta)?;
    // Exercise every summary and detail before publishing the bundled artifact.
    for record in catalog.records() {
        record?;
    }
    let output_report = serde_json::json!({"stations": catalog.count, "bytes": std::fs::metadata(&temporary)?.len(), "revision": revision, "report": report});
    println!("{}", serde_json::to_string_pretty(&output_report)?);
    drop(catalog);
    std::fs::rename(&temporary, &path)?;
    lx_music_core::core::storage::atomic_write(
        &path.with_extension("version"),
        revision.as_bytes(),
    )?;
    lx_music_core::core::storage::atomic_write(
        &path.with_extension("report.json"),
        serde_json::to_string_pretty(&output_report)?.as_bytes(),
    )?;
    Ok(())
}
