use super::unpack;

fn tarball(
    entries: impl FnOnce(&mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>),
) -> std::fs::File {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    entries(&mut builder);
    let bytes = builder.into_inner().unwrap().finish().unwrap();
    let mut file = tempfile::tempfile().unwrap();
    std::io::Write::write_all(&mut file, &bytes).unwrap();
    file
}

fn file(builder: &mut tar::Builder<flate2::write::GzEncoder<Vec<u8>>>, path: &str, body: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_size(body.len() as u64);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    builder.append_data(&mut header, path, body).unwrap();
}

#[test]
fn a_commit_unpacks_to_its_one_tree() {
    let into = tempfile::tempdir().unwrap();
    let tree = unpack(
        tarball(|builder| file(builder, "owner-repo-abc/Dockerfile", b"FROM scratch\n")),
        into.path(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(tree.join("Dockerfile")).unwrap(),
        b"FROM scratch\n"
    );
}

#[test]
fn a_symlink_in_the_commit_never_lets_a_later_entry_write_outside() {
    let outside = tempfile::tempdir().unwrap();
    let into = tempfile::tempdir().unwrap();
    let tarball = tarball(|builder| {
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        builder
            .append_link(&mut link, "owner-repo-abc/escape", outside.path())
            .unwrap();
        file(builder, "owner-repo-abc/escape/planted", b"x");
    });
    let _ = unpack(tarball, into.path());
    assert!(!outside.path().join("planted").exists());
}
