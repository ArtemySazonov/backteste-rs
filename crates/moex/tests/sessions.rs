use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use backteste_rs_core::{EventSource, OrderEvent};
use backteste_rs_moex::discover;
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const LOG: &str = concat!(
    "NO,SECCODE,BUYSELL,TIME,ORDERNO,ACTION,PRICE,VOLUME,TRADENO,TRADEPRICE\r\n",
    "9,SBER,B,100000000,1,1,12.340,42,,\r\n",
    "\r\n",
    "8,\"SBER\",B,100000000,1,0,12.34,42,,"
);

fn archive(path: &Path, entries: &[(&str, &str)], method: CompressionMethod) {
    let mut writer = ZipWriter::new(File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(method);
    for (name, data) in entries {
        writer.start_file(name, options).unwrap();
        writer.write_all(data.as_bytes()).unwrap();
    }
    writer.finish().unwrap();
}

fn drain(source: &mut dyn EventSource) -> Result<Vec<OrderEvent>, String> {
    let mut events = Vec::new();
    while let Some(event) = source.next_event().map_err(|e| e.0)? {
        events.push(event);
    }
    Ok(events)
}

#[test]
fn replay_mixed_inputs_in_date_order_without_extracting() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("batch.zip");
    let plain = dir.path().join("OrderLog20240229.csv");
    let stored = dir.path().join("stored.ZIP");
    fs::write(&plain, LOG).unwrap();
    archive(
        &path,
        &[
            ("nested/OrderLog20240302.txt", LOG),
            ("OrderLog20240228", LOG),
        ],
        CompressionMethod::Deflated,
    );
    archive(
        &stored,
        &[("OrderLog20240301.csv", LOG)],
        CompressionMethod::Stored,
    );
    let original = fs::read(&path).unwrap();
    let sessions = discover(&[stored, plain, path.clone()]).unwrap();
    assert_eq!(
        sessions.iter().map(|s| s.date.as_str()).collect::<Vec<_>>(),
        ["20240228", "20240229", "20240301", "20240302"]
    );
    let reference = sessions[1].replay(drain).unwrap();
    assert_eq!(reference.len(), 2);
    assert_eq!(reference[1].sequence.0, 2);
    for session in sessions {
        assert_eq!(session.replay(drain).unwrap(), reference);
    }
    assert_eq!(fs::read(path).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn discovery_rejects_bad_dates_duplicates_and_unsafe_names() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("archive.zip");
    let scan = || discover(std::slice::from_ref(&path)).unwrap_err();
    assert!(discover(&[]).is_err());
    archive(&path, &[], CompressionMethod::Stored);
    assert!(scan().contains("no order logs"));
    for invalid in [
        "OrderLog20230229.txt",
        "OrderLog20240132",
        "OrderLog20241301",
        "OrderLog2024081.csv",
        "OrderLog20240301.csv.zip",
        "sample.csv",
        "../OrderLog20240229.txt",
        "/OrderLog20240229.txt",
        "a/../OrderLog20240229",
        "C:/OrderLog20240229.csv",
        "data\\OrderLog20240229.csv",
    ] {
        archive(&path, &[(invalid, LOG)], CompressionMethod::Stored);
        assert!(scan().contains("archive.zip"));
    }
    let mut writer = ZipWriter::new(File::create(&path).unwrap());
    writer
        .add_symlink(
            "OrderLog20240229.txt",
            "target",
            SimpleFileOptions::default(),
        )
        .unwrap();
    writer.finish().unwrap();
    assert!(scan().contains("unsafe"));
    archive(
        &path,
        &[("a/OrderLog20240229.txt", LOG), ("b/OrderLog20240229", LOG)],
        CompressionMethod::Stored,
    );
    assert!(scan().contains("duplicate session date 20240229"));
    archive(
        &path,
        &[("OrderLog20240229.csv", LOG)],
        CompressionMethod::Stored,
    );
    assert!(discover(&[path.clone(), path.clone()])
        .unwrap_err()
        .contains("duplicate session"));
}

#[test]
fn reject_duplicate_raw_names_even_when_the_zip_reader_masks_them() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("duplicate.zip");
    archive(
        &path,
        &[("OrderLog20240228", LOG), ("OrderLog20240229", LOG)],
        CompressionMethod::Stored,
    );
    // Rewrite the second name in both local and central headers.
    let mut bytes = fs::read(&path).unwrap();
    while let Some(i) = bytes.windows(8).position(|w| w == b"20240229") {
        bytes[i + 7] = b'8';
    }
    fs::write(&path, bytes).unwrap();
    assert!(discover(&[path]).unwrap_err().contains("duplicate"));
}

#[test]
fn errors_identify_member_and_physical_line_with_no_unpacked_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bad.zip");
    let bad = LOG.replace("12.34,42", "-1,42");
    archive(
        &path,
        &[("nested/OrderLog20240229.txt", &bad)],
        CompressionMethod::Deflated,
    );
    let original = fs::read(&path).unwrap();
    let session = discover(std::slice::from_ref(&path)).unwrap().remove(0);
    let err = session.replay(drain).unwrap_err();
    assert!(
        err.contains("bad.zip!nested/OrderLog20240229.txt: line 4"),
        "{err}"
    );
    assert!(err.contains("PRICE"));
    let early = session.replay(|_| Ok(())).unwrap_err();
    assert!(early.contains("stopped before EOF"));
    let engine = session
        .replay(|src| {
            src.next_event().map_err(|e| e.0)?;
            Err::<(), _>("replay error".to_owned())
        })
        .unwrap_err();
    assert!(engine.contains("line 2: replay error"));
    assert_eq!(fs::read(path).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn corrupt_truncated_and_excessive_archives_are_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bad.zip");
    archive(
        &path,
        &[("OrderLog20240229", LOG)],
        CompressionMethod::Stored,
    );
    let mut raw = fs::read(&path).unwrap();
    let i = raw.windows(4).position(|w| w == b"SBER").unwrap();
    raw[i] = b'A'; // still parses, but the CRC is no longer valid.
    fs::write(&path, &raw).unwrap();
    let sessions = discover(std::slice::from_ref(&path)).unwrap();
    assert!(sessions[0].replay(drain).is_err());
    let end = raw.len() - 22;
    raw[end + 10..end + 12].copy_from_slice(&4097u16.to_le_bytes());
    fs::write(&path, &raw).unwrap();
    assert!(discover(std::slice::from_ref(&path))
        .unwrap_err()
        .contains("exceeds limits"));
    fs::write(&path, &raw[..end]).unwrap();
    assert!(discover(&[path]).is_err());
}

#[test]
fn zip64_metadata_and_comments_do_not_change_replay() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("zip64.zip");
    let mut writer = ZipWriter::new(File::create(&path).unwrap());
    writer.set_comment("daily archive").unwrap();
    writer.set_raw_zip64_extensible_data_sector(Box::new([]));
    writer
        .start_file(
            "OrderLog20240229",
            SimpleFileOptions::default().large_file(true),
        )
        .unwrap();
    writer.write_all(LOG.as_bytes()).unwrap();
    writer.finish().unwrap();
    let session = discover(&[path]).unwrap().remove(0);
    assert_eq!(session.replay(drain).unwrap().len(), 2);
}

#[test]
fn reject_incorrect_declared_size_even_when_both_zip_headers_agree() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("size.zip");
    archive(
        &path,
        &[("OrderLog20240229", LOG)],
        CompressionMethod::Deflated,
    );
    let mut raw = fs::read(&path).unwrap();
    let central = raw.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    for len in [LOG.len() - 1, LOG.len() + 1] {
        let declared = (len as u32).to_le_bytes();
        raw[22..26].copy_from_slice(&declared);
        raw[central + 24..central + 28].copy_from_slice(&declared);
        fs::write(&path, &raw).unwrap();
        let session = discover(std::slice::from_ref(&path)).unwrap().remove(0);
        assert!(session.replay(drain).is_err());
    }
}

#[test]
fn check_actual_bytes_instead_of_trusting_declared_size() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("OrderLog20240229");
    for (before, after) in [
        (LOG.to_owned(), format!("{LOG}\n")),
        (format!("{LOG}\n"), LOG.to_owned()),
    ] {
        fs::write(&path, before).unwrap();
        let session = discover(std::slice::from_ref(&path)).unwrap().remove(0);
        fs::write(&path, after).unwrap();
        assert!(session.replay(drain).unwrap_err().contains("byte count"));
    }
}

#[test]
fn same_sized_log_replaced_before_or_during_replay_is_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("OrderLog20240229");
    let replace = || {
        let other = dir.path().join("next");
        fs::write(&other, LOG.replace("12.34", "67.89")).unwrap();
        File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
            .unwrap();
        fs::rename(&other, &path).unwrap();
    };
    for during in [false, true] {
        fs::write(&path, LOG).unwrap();
        let session = discover(std::slice::from_ref(&path)).unwrap().remove(0);
        if !during {
            replace();
        }
        let err = session
            .replay(|source| {
                if during {
                    replace();
                }
                drain(source)
            })
            .unwrap_err();
        assert!(err.contains("changed after discovery"), "{err}");
    }
}
