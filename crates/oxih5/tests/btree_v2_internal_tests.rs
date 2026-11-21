//! Version 2 B-trees whose root is an internal node, as libhdf5 writes them
//! for dense attributes and dense links.
//!
//! The indices have 512-byte nodes.  A leaf of the attribute creation-order
//! index holds at most 38 records and a leaf of the link name index at most
//! 45; past that the root splits and becomes an internal node, whose child
//! pointers state their record counts in one byte each.
//! `fixtures/btree_v2_internal.nc` (source: `btree_v2_internal.cdl`, written
//! by `ncgen -4`) has a variable of 50 attributes and a group of 60 variables.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxih5::File;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("btree_v2_internal.nc")
}

#[test]
fn fifty_attributes_are_enumerated_in_creation_order() {
    let file = File::open(fixture()).unwrap();
    let views = file.attr_views("wide").unwrap();
    let user: Vec<(String, String)> = views
        .iter()
        .filter(|v| v.name().starts_with('a'))
        .map(|v| (v.name().to_string(), v.as_str().unwrap()))
        .collect();
    let expected: Vec<(String, String)> = (0..50)
        .map(|i| (format!("a{i:02}"), format!("value {i:02}")))
        .collect();
    assert_eq!(user, expected);
}

#[test]
fn a_group_of_sixty_links_lists_and_reads_every_dataset() {
    let file = File::open(fixture()).unwrap();
    let mut names = file.group("members").unwrap().datasets().unwrap();
    names.sort();
    let expected: Vec<String> = (0..60).map(|i| format!("m{i:02}")).collect();
    assert_eq!(names, expected);
    for (i, name) in expected.iter().enumerate() {
        let ds = file.dataset(&format!("members/{name}")).unwrap();
        assert_eq!(ds.as_i16().unwrap(), [i as i16], "{name}");
    }
}
