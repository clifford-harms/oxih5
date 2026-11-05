//! Compound datatypes of datatype message version 3, as netCDF-C writes them.
//!
//! Version 3 states each member's byte offset in as few bytes as the
//! compound's size needs, where versions 1 and 2 use four.
//! `fixtures/compound_v3.nc` (source: `compound_v3.cdl`, written by
//! `ncgen -4`) has one variable of a 16-byte compound, whose member offsets
//! therefore take one byte each.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxih5::{Dtype, File};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("compound_v3.nc")
}

#[test]
fn a_netcdf_compound_reads_with_its_member_offsets() {
    let file = File::open(fixture()).unwrap();
    let ds = file.dataset("obs").unwrap();
    assert_eq!(ds.shape, [3]);
    let Dtype::Compound { fields } = &ds.dtype else {
        panic!("expected a compound, got {:?}", ds.dtype);
    };
    let layout: Vec<(&str, usize)> = fields.iter().map(|f| (f.name.as_str(), f.offset)).collect();
    assert_eq!(
        layout,
        [("station", 0), ("temperature", 4), ("pressure", 8)]
    );
    assert!(matches!(
        fields[0].dtype,
        Dtype::Int {
            size: 2,
            signed: true,
            ..
        }
    ));
    assert!(matches!(fields[1].dtype, Dtype::Float { size: 4, .. }));
    assert!(matches!(fields[2].dtype, Dtype::Float { size: 8, .. }));

    // Three 16-byte records; the members are little-endian in this fixture.
    assert_eq!(ds.data.len(), 3 * 16);
    let expected = [
        (1_i16, 20.5_f32, 1013.25_f64),
        (2, 21.5, 1012.0),
        (3, 19.0, 1009.5),
    ];
    for (record, (station, temperature, pressure)) in ds.data.chunks_exact(16).zip(expected) {
        assert_eq!(i16::from_le_bytes([record[0], record[1]]), station);
        let t: [u8; 4] = record[4..8].try_into().unwrap();
        assert_eq!(f32::from_le_bytes(t), temperature);
        let p: [u8; 8] = record[8..16].try_into().unwrap();
        assert_eq!(f64::from_le_bytes(p), pressure);
    }
}
