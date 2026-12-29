//! cargo run -p lx-music-core --example build_radio_catalog -- <export.json> [labels.json] [output.bin]
use lx_music_core::radio::{binary::Catalog, import::parse_export};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let probe = args.next_if(|arg| arg == "--probe").is_some();
    let args: Vec<_> = args.collect();
    anyhow::ensure!(!probe || args.len() <= 2, "只读巡检不写入目录");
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
    let labels = match std::fs::read_to_string(labels_path) {
        // Keep the historical empty map byte-for-byte in the bundle revision.
        Err(e) if args.len() == 1 && e.kind() == std::io::ErrorKind::NotFound => "{}\n".to_owned(),
        result => result?,
    };
    let (records, report) = parse_export(&source, &labels)?;
    anyhow::ensure!(!records.is_empty(), "没有可接入的电台，保留原目录");
    if probe {
        // Opt-in only. Check every route independently, never allowing a
        // successful backup to mask a broken primary. No URLs in the report.
        let mut checked = 0;
        let mut decoded = 0;
        for record in records {
            let station = record.station;
            for (index, url) in std::iter::once(&station.url)
                .chain(&station.alternate_urls)
                .enumerate()
            {
                let pcm = probe_route(url);
                checked += 1;
                decoded += usize::from(pcm.is_some());
                println!(
                    "{}",
                    serde_json::json!({"station": station.uuid, "route": index, "pcm": pcm})
                );
            }
        }
        println!(
            "{}",
            serde_json::json!({"checked": checked, "decoded": decoded, "import": report})
        );
        return Ok(());
    }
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

fn probe_route(url: &str) -> Option<serde_json::Value> {
    use lx_music_core::{
        player::stream::{open_live_source, LiveCallbacks},
        radio::playlist::route,
    };
    use rodio::Source;
    use std::sync::{atomic::AtomicU64, Arc};
    let mut source = open_live_source(
        vec![route(url.to_owned())],
        None,
        1,
        Arc::new(AtomicU64::new(1)),
        LiveCallbacks {
            on_route: Arc::new(|_, _, _| {}),
            on_candidate: Arc::new(|i, _| i),
            on_meta: Arc::new(|_| {}),
            on_buffering: Arc::new(|_| {}),
            on_fatal: Arc::new(|_| {}),
        },
    )
    .ok()?;
    let channels = source.channels();
    let rate = source.sample_rate();
    for _ in 0..channels {
        if !source.next()?.is_finite() {
            return None;
        }
    }
    Some(serde_json::json!({"channels": channels, "sample_rate": rate}))
}

#[test]
fn probe_requires_decoded_pcm_not_a_successful_http_status() {
    use tiny_http::{Response, Server};
    let server = Server::http("127.0.0.1:0").unwrap();
    let url = format!("http://{}/stream", server.server_addr());
    let responder = std::thread::spawn(move || {
        let mut wav = b"RIFF".to_vec();
        wav.extend(40u32.to_le_bytes());
        wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        wav.extend(8000u32.to_le_bytes());
        wav.extend(16000u32.to_le_bytes());
        wav.extend(b"\x02\0\x10\0data\x04\0\0\0\0\0\0\0");
        for body in [b"<html>offline</html>".to_vec(), wav] {
            server
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap()
                .respond(Response::from_data(body))
                .unwrap();
        }
    });
    assert_eq!(probe_route(&url), None);
    assert_eq!(
        probe_route(&url),
        Some(serde_json::json!({"channels":1,"sample_rate":8000}))
    );
    responder.join().unwrap();
}
