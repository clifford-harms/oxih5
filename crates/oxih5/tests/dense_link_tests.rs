//! Dense link storage as netCDF-4 writes it: a Link Info message (0x0002)
//! that carries a creation-order index address.
//!
//! libhdf5 moves a group's links out of its header once it holds more than
//! eight of them.  netCDF-4 tracks and indexes the creation order of links, so
//! the Link Info message of such a group holds three addresses: the fractal
//! heap, the name index and, last, the creation-order index.
//! `fixtures/dense_links.nc` (source: `dense_links.cdl`, written by
//! `ncgen -4`) has twelve variables in the root group and twelve in
//! `/forecast`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxih5::File;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("dense_links.nc")
}

fn expected_names() -> Vec<String> {
    (0..12).map(|i| format!("v{i:02}")).collect()
}

#[test]
fn a_root_group_of_twelve_links_lists_and_reads_every_dataset() {
    let file = File::open(fixture()).unwrap();
    let mut names = file.root().unwrap().datasets().unwrap();
    names.sort();
    assert_eq!(names, expected_names());
    for (i, name) in expected_names().iter().enumerate() {
        let ds = file.dataset(name).unwrap();
        assert_eq!(ds.as_i32().unwrap(), [i as i32], "{name}");
    }
}

#[test]
fn a_nested_group_of_twelve_links_lists_and_reads_every_dataset() {
    let file = File::open(fixture()).unwrap();
    assert_eq!(file.root().unwrap().groups().unwrap(), ["forecast"]);
    let mut names = file.group("forecast").unwrap().datasets().unwrap();
    names.sort();
    assert_eq!(names, expected_names());
    for (i, name) in expected_names().iter().enumerate() {
        let ds = file.dataset(&format!("forecast/{name}")).unwrap();
        assert_eq!(ds.as_f32().unwrap(), [i as f32 + 0.5], "{name}");
    }
}
