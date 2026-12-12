#![cfg(unix)]

use std::os::unix::fs::symlink;

use openlens_core::Index;

#[test]
fn index_accepts_a_directory_alias_and_rejects_a_database_symlink() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    let alias = root.path().join("alias");
    std::fs::create_dir(&real).unwrap();
    symlink(&real, &alias).unwrap();
    Index::initialize(&alias).unwrap();
    Index::open_read_only(&alias).unwrap().verify().unwrap();

    let redirected = root.path().join("redirected");
    std::fs::create_dir(&redirected).unwrap();
    symlink(
        real.join("openlens.sqlite3"),
        redirected.join("openlens.sqlite3"),
    )
    .unwrap();
    assert!(Index::open_read_only(&redirected).is_err());
}
