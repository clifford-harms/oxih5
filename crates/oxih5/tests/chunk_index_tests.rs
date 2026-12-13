//! `oxih5_format::chunked::chunk_records` as a public entry point: locating
//! every chunk of a dataset from its index, whatever the index kind, so that a
//! caller can read the chunks itself.
//!
//! For one unfiltered dataset of each index kind the chunks found through the
//! public API, copied straight out of [`File::bytes`], must assemble into
//! exactly what [`File::dataset`] returns.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use oxih5::File;
use oxih5_format::btree_v2::ChunkRecord;
use oxih5_format::chunked::{chunk_records, index_of, ChunkIndex, ChunkIndexQuery};
use oxih5_format::header::parse_messages;
use oxih5_format::message::{parse_dataspace, parse_layout, LayoutInfo};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

/// The chunk index kind, the chunk shape and the chunk records of `path`.
fn chunks_of(file: &File, path: &str) -> (ChunkIndex, Vec<u64>, Vec<ChunkRecord>) {
    let bytes = file.bytes();
    let messages = parse_messages(bytes, file.header_addr_of(path).unwrap()).unwrap();
    let body = |kind: u16| &messages.iter().find(|m| m.msg_type == kind).unwrap().data;
    let dataspace = parse_dataspace(body(0x0001)).unwrap();
    let LayoutInfo::Chunked {
        data_address,
        chunk_dims,
        index_type,
        single_chunk,
        ..
    } = parse_layout(body(0x0008)).unwrap()
    else {
        panic!("{path} is not chunked");
    };
    // The layout's chunk shape ends with the element size.
    let rank = dataspace.dims.len();
    assert_eq!(chunk_dims.len(), rank + 1, "{path}");
    let elem_size = chunk_dims[rank] as usize;
    let index = index_of(index_type, path).unwrap();
    let records = chunk_records(
        bytes,
        &ChunkIndexQuery {
            index,
            index_address: data_address,
            real_chunk_dims: &chunk_dims[..rank],
            dataset_dims: &dataspace.dims,
            max_dims: dataspace.max_dims.as_deref(),
            elem_size,
            single_chunk,
        },
        None,
    )
    .unwrap();
    (index, chunk_dims[..rank].to_vec(), records.to_vec())
}

/// Copies every element of every chunk to its place in the dataset.
fn assemble(file: &File, shape: &[usize], chunk: &[u64], records: &[ChunkRecord]) -> Vec<u8> {
    let bytes = file.bytes();
    let rank = shape.len();
    let chunk_elems: usize = chunk.iter().product::<u64>() as usize;
    let total: usize = shape.iter().product();
    let mut out = Vec::new();
    for record in records {
        let elem_size = record.size as usize / chunk_elems;
        out.resize(total * elem_size, 0u8);
        let start = record.address as usize;
        for within in 0..chunk_elems {
            // Row-major position of this element within the chunk, then in the dataset.
            let mut rest = within;
            let mut position = vec![0usize; rank];
            for d in (0..rank).rev() {
                position[d] = record.offsets[d] as usize + rest % chunk[d] as usize;
                rest /= chunk[d] as usize;
            }
            if position.iter().zip(shape).any(|(p, s)| p >= s) {
                continue; // an edge chunk's padding
            }
            let flat = position
                .iter()
                .zip(shape)
                .fold(0, |acc, (p, s)| acc * s + p);
            let from = start + within * elem_size;
            out[flat * elem_size..(flat + 1) * elem_size]
                .copy_from_slice(&bytes[from..from + elem_size]);
        }
    }
    out
}

#[test]
fn chunks_located_through_the_index_assemble_into_the_dataset() {
    let cases = [
        ("chunked_i4_1d.h5", "data", ChunkIndex::BTreeV1, 3),
        ("layout_v4.h5", "chunk_fa", ChunkIndex::FixedArray, 5),
        ("layout_v4.h5", "chunk_ea", ChunkIndex::ExtensibleArray, 4),
        ("layout_v4.h5", "chunk_bt2", ChunkIndex::BTreeV2, 4),
        ("layout_v4.h5", "chunk_single", ChunkIndex::SingleChunk, 1),
        ("layout_v4.h5", "chunk_implicit", ChunkIndex::Implicit, 2),
        (
            "chunked_ea.h5",
            "ea_3d_unlim2",
            ChunkIndex::ExtensibleArray,
            12,
        ),
    ];
    for (name, path, expected_index, expected_chunks) in cases {
        let file = File::open(fixture(name)).unwrap();
        let (index, chunk, records) = chunks_of(&file, path);
        assert_eq!(index, expected_index, "{name}: {path}");
        assert_eq!(records.len(), expected_chunks, "{name}: {path}");
        let dataset = file.dataset(path).unwrap();
        assert_eq!(
            assemble(&file, &dataset.shape, &chunk, &records),
            dataset.data,
            "{name}: {path}"
        );
    }
}
