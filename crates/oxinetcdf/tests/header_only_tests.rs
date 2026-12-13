//! Resolving a file's dimensions and variables from object headers alone, and
//! the handles that make that worth having: `NcFile::open_mmap` and
//! `NcFile::from_h5`.
//!
//! `fixtures/prefix_021_basic.nc` has the dimensions `lat` (4) and `lon` (8)
//! and the variables `temp(lat, lon)` and `flags(lat)`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxinetcdf::{NcFile, NcGroup};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("prefix_021_basic.nc")
}

/// What a resolved group says, in a form that can be compared.
fn summary(group: &NcGroup) -> String {
    format!("{group:#?}")
}

#[test]
fn a_mapped_file_resolves_as_a_file_read_into_memory_does() {
    let read = NcFile::open(fixture()).unwrap();
    let mapped = NcFile::open_mmap(fixture()).unwrap();
    let root = mapped.root_group().unwrap();
    assert_eq!(summary(&root), summary(&read.root_group().unwrap()));

    let temp = root.variables.iter().find(|v| v.name == "temp").unwrap();
    assert_eq!(temp.shape, [4, 8]);
    assert_eq!(
        temp.read_f64(&mapped).unwrap(),
        temp.read_f64(&read).unwrap()
    );
}

#[test]
fn an_open_hdf5_handle_is_read_as_netcdf() {
    let handle = std::fs::File::open(fixture()).unwrap();
    let dir = fixture().parent().unwrap().to_path_buf();
    let wrapped = NcFile::from_h5(oxih5::map_file(&handle, dir).unwrap());
    let read = NcFile::open(fixture()).unwrap();
    assert_eq!(
        summary(&wrapped.root_group().unwrap()),
        summary(&read.root_group().unwrap())
    );
}

#[test]
fn resolving_the_root_group_does_not_read_the_variables_values() {
    // The fixture's last 16 bytes are the values of `flags`.  With them cut
    // off, the variable can no longer be read, but it is still there to be
    // listed, with its shape and type, because resolving reads headers only.
    let bytes = std::fs::read(fixture()).unwrap();
    let whole = NcFile::open_from_bytes(&bytes).unwrap();
    let cut = NcFile::open_from_bytes(&bytes[..bytes.len() - 16]).unwrap();
    assert_eq!(
        summary(&cut.root_group().unwrap()),
        summary(&whole.root_group().unwrap())
    );

    let root = cut.root_group().unwrap();
    let flags = root.variables.iter().find(|v| v.name == "flags").unwrap();
    assert_eq!(flags.shape, [4]);
    assert!(cut.h5().dataset("flags").is_err());
}
