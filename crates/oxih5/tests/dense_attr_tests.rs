//! Dense attribute storage: attributes indexed through an Attribute Info
//! message (0x0015) into a fractal heap and v2 B-trees.
//!
//! libhdf5 moves an object's attributes out of its header once it holds more
//! than eight of them.  `fixtures/dense_attrs.nc` (source: `dense_attrs.cdl`,
//! written by `ncgen -4`) has two coordinate variables with nine attributes
//! each — four user attributes plus the five netCDF-4 dimension-scale markers —
//! and two objects that stay compact while still carrying an Attribute Info
//! message with undefined addresses.  Expected orders are creation orders as
//! `ncdump -h` (netCDF-C) prints them, which is also the order of the type-9
//! index.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxih5::File;

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("dense_attrs.nc")
}

fn names(attrs: &[oxih5_core::Attribute]) -> Vec<&str> {
    attrs.iter().map(|a| a.name.as_str()).collect()
}

#[test]
fn dense_attributes_are_enumerated_in_creation_order() {
    let file = File::open(fixture()).unwrap();
    let ds = file.dataset("rlat").unwrap();
    assert_eq!(
        names(&ds.attributes),
        [
            "_Netcdf4Coordinates",
            "CLASS",
            "NAME",
            "_Netcdf4Dimid",
            "standard_name",
            "long_name",
            "units",
            "axis",
            "comment",
            "REFERENCE_LIST",
        ]
    );
    let views = file.attr_views("rlat").unwrap();
    let axis = views.iter().find(|v| v.name() == "axis").unwrap();
    assert_eq!(axis.as_str().as_deref(), Some("Y"));
    let dimid = views.iter().find(|v| v.name() == "_Netcdf4Dimid").unwrap();
    assert_eq!(dimid.as_i64(), Some(0));
    let class = views.iter().find(|v| v.name() == "CLASS").unwrap();
    assert_eq!(class.as_str().as_deref(), Some("DIMENSION_SCALE"));
    // The 1.6 KB comment pushes rlat's heap past its 1 KiB starting block, so
    // its root is an indirect block (FHIB) with three rows of direct blocks.
    let comment = views.iter().find(|v| v.name() == "comment").unwrap();
    let text = comment.as_str().unwrap();
    assert!(text.len() > 1024 && text.starts_with("sentence 00 of"));
}

#[test]
fn attrs_of_resolves_dense_storage_by_address() {
    // oxinetcdf resolves dimension scales through `attrs_of(header_addr)`;
    // before dense support every such lookup returned an empty list.
    let file = File::open(fixture()).unwrap();
    let addr = file.header_addr_of("/rlon").unwrap();
    let attrs = file.attrs_of(addr).unwrap();
    assert_eq!(attrs.len(), 9);
    let rlat = file
        .attrs_of(file.header_addr_of("/rlat").unwrap())
        .unwrap();
    assert_eq!(rlat.len(), 10);
    assert!(attrs.iter().any(|a| a.name == "NAME"));
}

#[test]
fn compact_objects_with_an_attribute_info_message_still_read() {
    // `tas` has six attributes: below the threshold, so they are compact
    // 0x000C messages, but libhdf5 still writes an Attribute Info message
    // whose heap and index addresses are undefined.
    let file = File::open(fixture()).unwrap();
    let ds = file.dataset("tas").unwrap();
    assert_eq!(
        names(&ds.attributes),
        [
            "_Netcdf4Coordinates",
            "standard_name",
            "units",
            "grid_mapping",
            "_FillValue",
            "DIMENSION_LIST",
        ]
    );
    let root = file.root().unwrap();
    assert_eq!(
        names(&root.attrs().unwrap()),
        ["_NCProperties", "Conventions", "title"]
    );
}
