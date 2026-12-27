use super::*;

const MEMBER: &str = "OrderLog20240229.csv";

#[test]
fn archived_session_is_bound_to_the_discovered_member_identity() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("day.zip");
    let stored = CompressionMethod::Stored;
    archive(&path, &[(MEMBER, LOG)], stored);
    let session = discover(std::slice::from_ref(&path)).unwrap().remove(0);
    assert!(session.replay_through(86_400_000_000, drain).is_err());
    let changed = LOG.replace("SBER", "GAZP");
    archive(&path, &[(MEMBER, &changed)], stored);
    let error = session.replay(drain).unwrap_err();
    assert!(error.contains("member changed after discovery"));
    archive(&path, &[("OrderLog20240301", LOG)], stored);
    assert!(session.replay(drain).is_err());
    fs::remove_file(&path).unwrap();
    assert!(session.replay(drain).is_err());
    assert!(discover(&[path]).is_err());
    assert!(discover(&[dir.path().to_owned()]).is_err());
}

#[test]
fn unreadable_inputs_and_incomplete_rows_are_not_silent_end_of_session() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("day.zip");
    fs::write(&path, b"partial archive").unwrap();
    assert!(discover(std::slice::from_ref(&path))
        .unwrap_err()
        .contains("missing ZIP end"));
    assert!(backteste_rs_moex::MoexEventSource::from_path(dir.path().join("absent")).is_err());
    archive(&path, &[(MEMBER, LOG)], CompressionMethod::Stored);
    let session = discover(&[path]).unwrap().remove(0);
    let records = session.replay_through(35_999_999_999, drain).unwrap();
    assert!(records.is_empty());
    assert_eq!(
        session.replay_through(36_000_000_000, drain).unwrap().len(),
        2
    );
}

#[test]
fn directory_entries_are_not_sessions() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nested.zip");
    let mut writer = ZipWriter::new(File::create(&path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    writer.add_directory("logs/", options).unwrap();
    writer
        .start_file(format!("logs/{MEMBER}"), options)
        .unwrap();
    writer.write_all(LOG.as_bytes()).unwrap();
    writer.finish().unwrap();
    let sessions = discover(&[path]).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].replay(drain).unwrap().len(), 2);
}

#[test]
fn invalid_zip64_locator_target_fails_before_decompression() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bad.zip");
    let mut writer = ZipWriter::new(File::create(&path).unwrap());
    writer.set_raw_zip64_extensible_data_sector(Box::new([]));
    writer
        .start_file(MEMBER, SimpleFileOptions::default())
        .unwrap();
    writer.write_all(LOG.as_bytes()).unwrap();
    writer.finish().unwrap();
    let mut bytes = fs::read(&path).unwrap();
    let start = bytes.windows(4).position(|w| w == b"PK\x06\x06").unwrap();
    bytes[start] = b'X';
    fs::write(&path, bytes).unwrap();
    let error = discover(&[path]).unwrap_err();
    assert!(error.contains("invalid ZIP64 end record"), "{error}");
}

#[test]
fn conflicting_local_header_and_unsupported_compression_are_rejected() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("headers.zip");
    archive(&path, &[(MEMBER, LOG)], CompressionMethod::Stored);
    let raw = fs::read(&path).unwrap();
    let central = raw.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let mut conflict = raw.clone();
    conflict[30] = b'X';
    fs::write(&path, conflict).unwrap();
    assert!(discover(std::slice::from_ref(&path)).is_err());

    let mut unsupported = raw;
    // The local and central compression-method fields must agree.
    for offset in [8, central + 10] {
        unsupported[offset..offset + 2].copy_from_slice(&12_u16.to_le_bytes());
    }
    fs::write(&path, &unsupported).unwrap();
    let error = discover(std::slice::from_ref(&path)).unwrap_err();
    assert!(error.contains("unsupported"), "{error}");
    assert_eq!(fs::read(path).unwrap(), unsupported);
}
