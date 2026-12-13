//! `oxih5::map_file` / `File::map_file`: mapping a file that is already open.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxih5::{File, FileWriter};

fn tmp_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("oxih5_map_file_{}_{name}.h5", std::process::id()))
}

fn write(path: &PathBuf, values: &[i32]) {
    FileWriter::new()
        .write_dataset_i32("data", values, &[values.len()])
        .unwrap()
        .build(path)
        .unwrap();
}

#[test]
fn an_open_file_maps_to_the_same_datasets_as_its_path() {
    let path = tmp_path("same");
    write(&path, &[1, 2, 3, 4]);

    let handle = std::fs::File::open(&path).unwrap();
    let source_dir = path.parent().unwrap().to_path_buf();
    let mapped = oxih5::map_file(&handle, source_dir.clone()).unwrap();
    let by_method = File::map_file(&handle, source_dir).unwrap();
    let by_path = File::open(&path).unwrap();
    std::fs::remove_file(&path).ok();

    assert_eq!(mapped.dataset_names().unwrap(), ["data"]);
    assert_eq!(
        mapped.dataset("data").unwrap().as_i32().unwrap(),
        [1, 2, 3, 4]
    );
    assert_eq!(
        by_method.dataset("data").unwrap().data,
        by_path.dataset("data").unwrap().data
    );
}

/// The mapping follows the open file, not the path: a file renamed over the
/// path after the handle was opened is not the one that is read.
#[cfg(unix)]
#[test]
fn the_mapping_is_of_the_open_file_not_of_what_its_path_names_now() {
    let path = tmp_path("first");
    let other = tmp_path("second");
    write(&path, &[1, 2, 3, 4]);
    write(&other, &[9, 9, 9, 9, 9, 9]);

    let handle = std::fs::File::open(&path).unwrap();
    std::fs::rename(&other, &path).unwrap();
    let mapped = oxih5::map_file(&handle, std::env::temp_dir()).unwrap();
    let by_path = File::open(&path).unwrap();
    std::fs::remove_file(&path).ok();

    assert_eq!(
        mapped.dataset("data").unwrap().as_i32().unwrap(),
        [1, 2, 3, 4]
    );
    assert_eq!(by_path.dataset("data").unwrap().as_i32().unwrap(), [9; 6]);
}
