//! `File::dataset_header` / `File::dataset_header_at`: a dataset's shape and
//! type from its object header alone.
//!
//! The header-only read must agree with the full read on every dataset of
//! every fixture, and must not need the dataset's values to be there at all.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxih5::{File, OxiH5Error};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

#[test]
fn the_header_agrees_with_the_full_read_on_every_fixture_dataset() {
    let mut compared = 0;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| matches!(p.extension().and_then(|e| e.to_str()), Some("h5" | "nc")))
        .collect();
    entries.sort();
    for path in entries {
        let Ok(file) = File::open(&path) else {
            continue;
        };
        let mut datasets = Vec::new();
        if file
            .walk(&mut |p, is_group| {
                if !is_group {
                    datasets.push(p.to_string());
                }
            })
            .is_err()
        {
            continue;
        }
        for name in datasets {
            // Datasets the full reader cannot read (a link whose target is
            // missing, say) say nothing about the header-only reader.
            let Ok(full) = file.dataset(&name) else {
                continue;
            };
            let header = file
                .dataset_header(&name)
                .unwrap_or_else(|e| panic!("{}: {name}: {e}", path.display()));
            assert_eq!(header.shape, full.shape, "{}: {name}", path.display());
            assert_eq!(header.dtype, full.dtype, "{}: {name}", path.display());
            assert_eq!(header.max_dims, full.max_dims, "{}: {name}", path.display());
            assert_eq!(
                header.is_unlimited(),
                full.is_unlimited(),
                "{}: {name}",
                path.display()
            );
            compared += 1;
        }
    }
    assert!(compared > 50, "only {compared} datasets compared");
}

#[test]
fn the_header_is_read_by_object_address_too() {
    let file = File::open(fixtures_dir().join("chunked_ea.h5")).unwrap();
    let addr = file.header_addr_of("/ea_2d_unlim0").unwrap();
    let header = file.dataset_header_at(addr).unwrap();
    assert_eq!(header.shape, [6, 4]);
    assert_eq!(header.max_dims, Some(vec![u64::MAX, 4]));
    assert!(header.is_unlimited());
    assert!(matches!(
        file.dataset_header_at(u64::MAX),
        Err(OxiH5Error::NotFound(_))
    ));
}

#[test]
fn a_missing_dataset_is_not_found() {
    let file = File::open(fixtures_dir().join("f8_1d_contig.h5")).unwrap();
    assert!(matches!(
        file.dataset_header("no_such_dataset"),
        Err(OxiH5Error::NotFound(_))
    ));
    assert!(matches!(
        file.dataset_header("/"),
        Err(OxiH5Error::NotFound(_))
    ));
}

#[test]
fn the_header_does_not_need_the_values() {
    // One contiguous dataset of 4096 doubles, then the file cut off 64 bytes
    // short: wherever the writer put the values, some of them are gone, so
    // the full read fails; the header still says what the dataset is.
    let values: Vec<f64> = (0..4096).map(f64::from).collect();
    let bytes = oxih5::FileWriter::new()
        .write_dataset_f64("big", &values, &[64, 64])
        .unwrap()
        .build_to_vec()
        .unwrap();
    let whole = File::open_from_bytes(&bytes).unwrap();
    assert_eq!(whole.dataset("big").unwrap().shape, [64, 64]);

    let cut = File::open_from_bytes(&bytes[..bytes.len() - 64]).unwrap();
    assert!(cut.dataset("big").is_err());
    let header = cut.dataset_header("big").unwrap();
    assert_eq!(header.shape, [64, 64]);
    assert_eq!(header.dtype, whole.dataset("big").unwrap().dtype);
}
