use crate::superblock::{read_u16_le, read_u32_le, read_u64_le};
use oxih5_core::OxiH5Error;

/// Sentinel address in HDF5 files (all-bits-1 means "undefined").
const UNDEF: u64 = u64::MAX;

/// Maximum B-tree depth before we abort to prevent infinite recursion.
const MAX_DEPTH: u16 = 64;

// ---------------------------------------------------------------------------
// Child pointers of internal nodes
// ---------------------------------------------------------------------------

/// Bytes a node spends outside its records and child pointers: signature (4),
/// version (1), type (1) and checksum (4).
const NODE_OVERHEAD: u64 = 10;

/// Byte width of a file address, fixed at eight as everywhere in this module.
const ADDRESS_LEN: usize = 8;

/// The layout of the child pointers in a tree's internal nodes.
///
/// Beside each child's address an internal node keeps the number of records
/// in that child and, above the lowest internal level, the number of records
/// in the child's whole subtree.  HDF5 writes each count in as few bytes as
/// the largest value the tree's node size allows (specification III.A.2,
/// "Version 2 B-tree Internal Node"; libhdf5 `H5B2__hdr_init`), so the widths
/// follow from the header's node size and record size.  A 512-byte node of
/// 13-byte records holds at most 38, a count written in one byte: reading two
/// puts every pointer after the first a byte out of place.
#[derive(Debug, Clone)]
struct ChildPointers {
    /// Bytes of "records in the child": what the fullest leaf's count needs.
    count_len: usize,
    /// Bytes of "records below the child", by the child's depth.  A leaf
    /// child (index 0) has no such field.
    total_len: Vec<usize>,
}

/// One decoded child pointer.
#[derive(Debug, Clone, Copy)]
struct Child {
    address: u64,
    num_records: u16,
}

impl ChildPointers {
    /// The widths for a tree of `depth` whose header states `node_size` and
    /// `record_size`.  A tree that is a single leaf has no child pointers and
    /// its node size is not looked at.
    fn of(node_size: u32, record_size: u16, depth: u16) -> Result<Self, OxiH5Error> {
        if depth == 0 {
            return Ok(Self {
                count_len: 0,
                total_len: Vec::new(),
            });
        }
        let node = u64::from(node_size);
        let record = u64::from(record_size);
        let too_small = || {
            OxiH5Error::Format(format!(
                "BTHD: node size {node_size} holds no record of {record_size} bytes"
            ))
        };
        if record == 0 {
            return Err(too_small());
        }
        let leaf_records = node.saturating_sub(NODE_OVERHEAD) / record;
        if leaf_records == 0 {
            return Err(too_small());
        }
        let count_len = bytes_to_hold(leaf_records);
        let mut total_len = vec![0usize];
        // The most records a subtree rooted one level down can hold.
        let mut below = leaf_records;
        for _ in 1..depth {
            let pointer = (ADDRESS_LEN + count_len + total_len[total_len.len() - 1]) as u64;
            let records = node.saturating_sub(NODE_OVERHEAD + pointer) / (record + pointer);
            if records == 0 {
                return Err(too_small());
            }
            below = (records + 1).saturating_mul(below).saturating_add(records);
            total_len.push(bytes_to_hold(below));
        }
        Ok(Self {
            count_len,
            total_len,
        })
    }

    /// Bytes of one child pointer in an internal node at `depth`.
    fn len(&self, depth: u16) -> usize {
        let total = usize::from(depth)
            .checked_sub(1)
            .and_then(|child_depth| self.total_len.get(child_depth))
            .copied()
            .unwrap_or(0);
        ADDRESS_LEN + self.count_len + total
    }

    /// The child pointer written at `offset`.
    fn read(&self, file_data: &[u8], offset: usize) -> Result<Child, OxiH5Error> {
        let address = read_u64_le(file_data, offset)?;
        let count = read_uint_le(file_data, offset + ADDRESS_LEN, self.count_len)?;
        let num_records = u16::try_from(count).map_err(|_| {
            OxiH5Error::Format(format!("BTIN: a child of {count} records is not read"))
        })?;
        Ok(Child {
            address,
            num_records,
        })
    }
}

/// Bytes HDF5 uses for a count that can reach `limit` (libhdf5
/// `H5VM_limit_enc_size`).
fn bytes_to_hold(limit: u64) -> usize {
    (limit.max(1).ilog2() / 8 + 1) as usize
}

/// A little-endian unsigned integer of `len` bytes, eight at most.
fn read_uint_le(data: &[u8], offset: usize, len: usize) -> Result<u64, OxiH5Error> {
    let bytes = offset
        .checked_add(len)
        .and_then(|end| data.get(offset..end))
        .ok_or_else(|| {
            OxiH5Error::Format(format!(
                "read_uint_le: {len} bytes at {offset} out of bounds (len={})",
                data.len()
            ))
        })?;
    Ok(bytes
        .iter()
        .rev()
        .fold(0u64, |value, byte| (value << 8) | u64::from(*byte)))
}

// ---------------------------------------------------------------------------
// Heap-ID indices: group links (type 5) and dense attributes (types 8 and 9)
// ---------------------------------------------------------------------------

/// Where the fractal-heap ID sits inside one record of a heap-ID index.
///
/// Every record type that indexes heap objects carries the heap ID verbatim;
/// the surrounding fields (name hash, message flags, creation order) differ
/// per type but are not needed for enumeration.
#[derive(Debug, Clone, Copy)]
struct HeapIdRecord {
    /// B-tree record type this layout belongs to (5, 8 or 9).
    record_type: u8,
    /// Total record size in bytes, validated against the header.
    record_size: u16,
    /// Byte offset of the heap ID within the record.
    heap_id_offset: usize,
    /// Byte length of the heap ID.
    heap_id_len: usize,
}

/// Parse a B-tree v2 group name index (type 5), returning all raw heap IDs.
///
/// Each leaf record in the tree has: 4-byte name_hash (Jenkins lookup3) +
/// `heap_id_len` bytes of heap ID.  Only the heap IDs are returned (the hash
/// is ignored — we want full enumeration, not lookup).
///
/// Returns `Vec` of heap ID byte vectors (one per link in the group).
pub fn parse_name_index(
    file_data: &[u8],
    header_address: u64,
    heap_id_len: u8,
) -> Result<Vec<Vec<u8>>, OxiH5Error> {
    let layout = HeapIdRecord {
        record_type: 5,
        record_size: 4u16.saturating_add(heap_id_len as u16),
        heap_id_offset: 4,
        heap_id_len: heap_id_len as usize,
    };
    parse_heap_id_index(file_data, header_address, layout)
}

/// Heap ID length used by libhdf5 for dense attribute heaps; types 8 and 9
/// embed it directly in their record layout (HDF5 spec §III.A.2, record types
/// 8 and 9).
const ATTR_HEAP_ID_LEN: usize = 8;

/// Parse a B-tree v2 attribute name index (type 8), returning all raw heap IDs.
///
/// Record layout: heap ID (8) + message flags (1) + creation order (4) +
/// name hash (4) = 17 bytes.  Records come back in hash order.
pub fn parse_attr_name_index(
    file_data: &[u8],
    header_address: u64,
) -> Result<Vec<Vec<u8>>, OxiH5Error> {
    let layout = HeapIdRecord {
        record_type: 8,
        record_size: 17,
        heap_id_offset: 0,
        heap_id_len: ATTR_HEAP_ID_LEN,
    };
    parse_heap_id_index(file_data, header_address, layout)
}

/// Parse a B-tree v2 attribute creation-order index (type 9), returning all
/// raw heap IDs in creation order.
///
/// Record layout: heap ID (8) + message flags (1) + creation order (4) = 13 bytes.
pub fn parse_attr_creation_order_index(
    file_data: &[u8],
    header_address: u64,
) -> Result<Vec<Vec<u8>>, OxiH5Error> {
    let layout = HeapIdRecord {
        record_type: 9,
        record_size: 13,
        heap_id_offset: 0,
        heap_id_len: ATTR_HEAP_ID_LEN,
    };
    parse_heap_id_index(file_data, header_address, layout)
}

/// Shared traversal for every heap-ID index type: validates the BTHD header
/// against `layout` and collects the heap ID of every record, leaves in
/// left-to-right order.
fn parse_heap_id_index(
    file_data: &[u8],
    header_address: u64,
    layout: HeapIdRecord,
) -> Result<Vec<Vec<u8>>, OxiH5Error> {
    let label = format!("BTHD (type {} index)", layout.record_type);
    let base = usize::try_from(header_address)
        .map_err(|_| OxiH5Error::Format(format!("{label}: header address overflow")))?;

    // B-tree v2 header ("BTHD") — identical layout to the chunk-index case.
    let hdr_end = base
        .checked_add(38)
        .ok_or_else(|| OxiH5Error::Format(format!("{label}: header address overflow")))?;
    if hdr_end > file_data.len() {
        return Err(OxiH5Error::Format(format!(
            "{label}: header at {:#x} exceeds file length {}",
            base,
            file_data.len()
        )));
    }

    let sig = &file_data[base..base + 4];
    if sig != b"BTHD" {
        return Err(OxiH5Error::Format(format!(
            "{label}: bad signature {sig:?} at {base:#x}"
        )));
    }

    let version = file_data[base + 4];
    if version != 0 {
        return Err(OxiH5Error::Format(format!(
            "{label}: unsupported version {version}"
        )));
    }

    let btree_type = file_data[base + 5];
    if btree_type != layout.record_type {
        return Err(OxiH5Error::NotImplemented(format!(
            "{label}: expected type {}, got {btree_type}",
            layout.record_type
        )));
    }

    let node_size = read_u32_le(file_data, base + 6)?;
    let record_size = read_u16_le(file_data, base + 10)?;
    let tree_depth = read_u16_le(file_data, base + 12)?;

    if record_size != layout.record_size {
        return Err(OxiH5Error::Format(format!(
            "{label}: record_size {record_size} != expected {}",
            layout.record_size
        )));
    }

    if tree_depth > MAX_DEPTH {
        return Err(OxiH5Error::Format(format!(
            "{label}: tree depth {tree_depth} exceeds maximum {MAX_DEPTH}"
        )));
    }

    let root_addr = read_u64_le(file_data, base + 16)?;
    let root_nrecords = read_u16_le(file_data, base + 24)?;

    if root_addr == UNDEF {
        // Empty tree — no records.
        return Ok(Vec::new());
    }

    let mut heap_ids = Vec::new();
    let root = IndexNode {
        address: root_addr,
        depth: tree_depth,
        num_records: root_nrecords,
    };
    let pointers = ChildPointers::of(node_size, record_size, tree_depth)?;
    let tree = HeapIdTree {
        layout,
        pointers: &pointers,
    };
    parse_heap_id_node(file_data, root, tree, &mut heap_ids, 0)?;

    Ok(heap_ids)
}

/// A child pointer of a heap-ID index: where the node is and what it holds.
#[derive(Debug, Clone, Copy)]
struct IndexNode {
    address: u64,
    depth: u16,
    num_records: u16,
}

/// What every node of one heap-ID index shares: its records' layout and its
/// child pointers' widths.
#[derive(Debug, Clone, Copy)]
struct HeapIdTree<'a> {
    layout: HeapIdRecord,
    pointers: &'a ChildPointers,
}

/// Recursive traversal of a heap-ID index node.
///
/// Leaf nodes (BTLF, depth=0): collect the heap ID of every record.
/// Internal nodes (BTIN, depth>0): recurse into children.
fn parse_heap_id_node(
    file_data: &[u8],
    node: IndexNode,
    tree: HeapIdTree<'_>,
    heap_ids: &mut Vec<Vec<u8>>,
    recursion: u16,
) -> Result<(), OxiH5Error> {
    let layout = tree.layout;
    let label = format!("BTreeV2 type {} index", layout.record_type);
    if recursion > MAX_DEPTH {
        return Err(OxiH5Error::Format(format!(
            "{label}: recursion limit reached"
        )));
    }
    if node.address == UNDEF {
        return Ok(());
    }

    let base = usize::try_from(node.address)
        .map_err(|_| OxiH5Error::Format(format!("{label}: node address overflow")))?;

    // Both BTIN and BTLF start with: signature(4) + version(1) + type(1) = 6 bytes.
    let sig_end = base
        .checked_add(6)
        .ok_or_else(|| OxiH5Error::Format(format!("{label}: node address overflow")))?;
    if sig_end > file_data.len() {
        return Err(OxiH5Error::Format(format!(
            "{label}: node at {base:#x} truncated"
        )));
    }

    let expected_sig: &[u8] = if node.depth == 0 { b"BTLF" } else { b"BTIN" };
    let sig = &file_data[base..base + 4];
    if sig != expected_sig {
        return Err(OxiH5Error::Format(format!(
            "{label}: node at {base:#x} depth={}: expected {expected_sig:?}, got {sig:?}",
            node.depth
        )));
    }

    let node_version = file_data[base + 4];
    if node_version != 0 {
        return Err(OxiH5Error::Format(format!(
            "{label}: unsupported node version {node_version}"
        )));
    }

    // Records start at offset 6 in the node.
    let records_start = base + 6;
    let record_count = node.num_records as usize;
    let rs = layout.record_size as usize;

    let records_end = records_start
        .checked_add(record_count * rs)
        .ok_or_else(|| OxiH5Error::Format(format!("{label}: record range overflow")))?;

    let heap_id = |i: usize| -> Result<Vec<u8>, OxiH5Error> {
        let id_off = records_start + i * rs + layout.heap_id_offset;
        let id_end = id_off + layout.heap_id_len;
        file_data
            .get(id_off..id_end)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| {
                OxiH5Error::Format(format!(
                    "{label}: node at {base:#x} record {i} heap_id out of bounds"
                ))
            })
    };

    if node.depth == 0 {
        // ---------- Leaf node (BTLF) ----------
        if records_end > file_data.len() {
            return Err(OxiH5Error::Format(format!(
                "{label}: leaf at {base:#x} record data truncated (need {records_end}, have {})",
                file_data.len()
            )));
        }

        for i in 0..record_count {
            heap_ids.push(heap_id(i)?);
        }
    } else {
        // ---------- Internal node (BTIN) ----------
        let child_count = record_count + 1;
        let child_ptr_size = tree.pointers.len(node.depth);

        let children_end = records_end
            .checked_add(child_count * child_ptr_size)
            .ok_or_else(|| OxiH5Error::Format(format!("{label}: children range overflow")))?;

        if children_end > file_data.len() {
            return Err(OxiH5Error::Format(format!(
                "{label}: internal node at {base:#x} truncated (need {children_end}, have {})",
                file_data.len()
            )));
        }

        for c in 0..child_count {
            let pointer = tree
                .pointers
                .read(file_data, records_end + c * child_ptr_size)?;
            let child = IndexNode {
                address: pointer.address,
                depth: node.depth - 1,
                num_records: pointer.num_records,
            };
            if child.address != UNDEF {
                parse_heap_id_node(file_data, child, tree, heap_ids, recursion + 1)?;
            }
            // An internal node's records are the tree's own, each sorting
            // between the children either side of it: not copies of leaf
            // records, so leaving them out loses one entry a split.
            if c < record_count {
                heap_ids.push(heap_id(c)?);
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Chunk index (types 10/11) — original implementation
// ---------------------------------------------------------------------------

/// A located chunk in a chunked dataset, returned from B-tree v2 traversal.
#[derive(Debug, Clone)]
pub struct ChunkRecord {
    /// Byte offset of this chunk's data within the file.
    pub address: u64,
    /// Compressed (or raw) size of this chunk's data in bytes.
    pub size: u32,
    /// Bitmask of disabled filters (0 = all filters active).
    pub filter_mask: u32,
    /// N-dimensional chunk offset in element units.
    pub offsets: Vec<u64>,
}

/// B-tree v2 (HDF5 1.10+) chunk index.
pub struct BTreeV2 {
    records: Vec<ChunkRecord>,
}

impl BTreeV2 {
    /// Parse a B-tree v2 chunk index rooted at `header_address`.
    ///
    /// `ndims` is the number of dataset dimensions (used to size the offset array).
    pub fn parse(
        file_data: &[u8],
        header_address: u64,
        ndims: usize,
        geom: &ChunkGeometry<'_>,
    ) -> Result<Self, OxiH5Error> {
        let base = header_address as usize;

        // --- B-tree v2 header ("BTHD") ---
        // Offset  Size  Field
        //  0       4     Signature "BTHD"
        //  4       1     Version
        //  5       1     Type (chunk record format selector)
        //  6       4     Node size (bytes in a node, including signature)
        // 10       2     Record size (bytes per record)
        // 12       2     Tree depth
        // 14       1     Split percent
        // 15       1     Merge percent
        // 16       8     Root node address
        // 24       2     Num records in root node
        // 26       8     Total records in tree (all levels)
        // 34       4     Checksum
        // Total: 38 bytes

        let hdr_end = base
            .checked_add(38)
            .ok_or_else(|| OxiH5Error::Format("BTHD: header address overflow".into()))?;
        if hdr_end > file_data.len() {
            return Err(OxiH5Error::Format(format!(
                "BTHD: header at {:#x} exceeds file length {}",
                base,
                file_data.len()
            )));
        }

        let sig = &file_data[base..base + 4];
        if sig != b"BTHD" {
            return Err(OxiH5Error::Format(format!(
                "BTHD: bad signature {sig:?} at {base:#x}"
            )));
        }

        let version = file_data[base + 4];
        if version != 0 {
            return Err(OxiH5Error::Format(format!(
                "BTHD: unsupported version {version}"
            )));
        }

        let btree_type = file_data[base + 5];
        // We support type 10 (non-filtered) and type 11 (filtered) chunk records.
        if btree_type != 10 && btree_type != 11 {
            return Err(OxiH5Error::NotImplemented(format!(
                "BTHD: unsupported record type {btree_type} (expected 10 or 11)"
            )));
        }

        let node_size = read_u32_le(file_data, base + 6)?;
        let record_size = read_u16_le(file_data, base + 10)?;
        let tree_depth = read_u16_le(file_data, base + 12)?;

        if tree_depth > MAX_DEPTH {
            return Err(OxiH5Error::Format(format!(
                "BTHD: tree depth {tree_depth} exceeds maximum {MAX_DEPTH}"
            )));
        }
        let pointers = ChildPointers::of(node_size, record_size, tree_depth)?;

        let root_addr = read_u64_le(file_data, base + 16)?;
        let root_nrecords = read_u16_le(file_data, base + 24)?;

        if root_addr == UNDEF {
            // Empty tree — no chunks.
            return Ok(Self {
                records: Vec::new(),
            });
        }

        let mut records = Vec::new();
        parse_node(
            file_data,
            root_addr,
            tree_depth,
            root_nrecords,
            record_size,
            btree_type,
            ndims,
            geom,
            &pointers,
            &mut records,
            0,
        )?;

        Ok(Self { records })
    }

    /// Return all chunk records collected from this tree.
    pub fn records(&self) -> &[ChunkRecord] {
        &self.records
    }
}

// ---------------------------------------------------------------------------
// Internal recursive node parser
// ---------------------------------------------------------------------------

/// Parse one B-tree v2 node (internal or leaf) and accumulate chunk records.
///
/// `depth == 0` means this is a leaf node ("BTLF").
/// `depth > 0`  means this is an internal node ("BTIN").
#[allow(clippy::too_many_arguments)]
fn parse_node(
    file_data: &[u8],
    node_addr: u64,
    depth: u16,
    num_records: u16,
    record_size: u16,
    btree_type: u8,
    ndims: usize,
    geom: &ChunkGeometry<'_>,
    pointers: &ChildPointers,
    records: &mut Vec<ChunkRecord>,
    recursion: u16,
) -> Result<(), OxiH5Error> {
    if recursion > MAX_DEPTH {
        return Err(OxiH5Error::Format(
            "BTreeV2: recursion limit reached".into(),
        ));
    }
    if node_addr == UNDEF {
        return Ok(());
    }

    let base = node_addr as usize;

    // Both BTIN and BTLF start with: signature(4) + version(1) + type(1) = 6 bytes.
    let sig_end = base
        .checked_add(6)
        .ok_or_else(|| OxiH5Error::Format("BTreeV2 node: address overflow".into()))?;
    if sig_end > file_data.len() {
        return Err(OxiH5Error::Format(format!(
            "BTreeV2 node at {:#x}: truncated",
            base
        )));
    }

    let expected_sig: &[u8] = if depth == 0 { b"BTLF" } else { b"BTIN" };
    let sig = &file_data[base..base + 4];
    if sig != expected_sig {
        return Err(OxiH5Error::Format(format!(
            "BTreeV2 node at {base:#x} depth={depth}: expected {expected_sig:?}, got {sig:?}"
        )));
    }

    let node_version = file_data[base + 4];
    if node_version != 0 {
        return Err(OxiH5Error::Format(format!(
            "BTreeV2 node: unsupported version {node_version}"
        )));
    }

    // Records start at offset 6 in the node.
    let records_start = base + 6;
    let record_count = num_records as usize;
    let rs = record_size as usize;

    if depth == 0 {
        // ---------- Leaf node (BTLF) ----------
        // Layout: sig(4) + ver(1) + type(1) + records(num_records * record_size) + checksum(4)
        let records_end = records_start
            .checked_add(record_count * rs)
            .ok_or_else(|| OxiH5Error::Format("BTLF: record range overflow".into()))?;
        if records_end > file_data.len() {
            return Err(OxiH5Error::Format(format!(
                "BTLF at {base:#x}: record data truncated (need {records_end}, have {})",
                file_data.len()
            )));
        }

        for i in 0..record_count {
            let r_off = records_start + i * rs;
            let rec = parse_chunk_record(&file_data[r_off..r_off + rs], btree_type, ndims, geom)?;
            records.push(rec);
        }
    } else {
        // ---------- Internal node (BTIN) ----------
        // Layout: sig(4) + ver(1) + type(1)
        //       + records(num_records * record_size)
        //       + child_pointers((num_records+1) * pointer size, see ChildPointers)
        //       + checksum(4)
        let child_count = record_count + 1;
        let child_ptr_size = pointers.len(depth);

        let records_end = records_start
            .checked_add(record_count * rs)
            .ok_or_else(|| OxiH5Error::Format("BTIN: record range overflow".into()))?;
        let children_end = records_end
            .checked_add(child_count * child_ptr_size)
            .ok_or_else(|| OxiH5Error::Format("BTIN: children range overflow".into()))?;

        if children_end > file_data.len() {
            return Err(OxiH5Error::Format(format!(
                "BTIN at {base:#x}: node data truncated (need {children_end}, have {})",
                file_data.len()
            )));
        }

        // Parse child pointers.
        for c in 0..child_count {
            let child = pointers.read(file_data, records_end + c * child_ptr_size)?;
            let (child_addr, child_nrecords) = (child.address, child.num_records);

            if child_addr != UNDEF {
                parse_node(
                    file_data,
                    child_addr,
                    depth - 1,
                    child_nrecords,
                    record_size,
                    btree_type,
                    ndims,
                    geom,
                    pointers,
                    records,
                    recursion + 1,
                )?;
            }
            // An internal node's records are chunks of their own, each
            // sorting between the children either side of it.
            if c < record_count {
                let r_off = records_start + c * rs;
                records.push(parse_chunk_record(
                    &file_data[r_off..r_off + rs],
                    btree_type,
                    ndims,
                    geom,
                )?);
            }
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Record parsing
// ---------------------------------------------------------------------------

/// Chunk geometry needed to turn a version-2 B-tree record into a
/// [`ChunkRecord`].
///
/// A v2 B-tree chunk record stores each chunk's position as a *scaled*
/// coordinate — its index in the chunk grid, not its element offset — and an
/// unfiltered record does not store the chunk's size at all, because every
/// chunk of an unfiltered dataset is the same size.  Both therefore have to be
/// reconstructed from the dataset's chunk shape.
#[derive(Debug, Clone, Copy)]
pub struct ChunkGeometry<'a> {
    /// Per-dimension chunk extent in elements.
    pub chunk_dims: &'a [u64],
    /// Uncompressed size of one whole chunk, in bytes.
    pub chunk_bytes: u32,
}

/// Parse a single chunk record from a slice of exactly `record_size` bytes.
///
/// The two chunk record types do **not** share a layout — this is the
/// difference that used to make every unfiltered v2 B-tree chunked dataset
/// decode as zeros:
///
/// ```text
/// type 10 (unfiltered):  address (8) + scaled[ndims] (8 each)
/// type 11 (filtered):    address (8) + chunk_size (4) + filter_mask (4)
///                        + scaled[ndims] (8 each)
/// ```
///
/// An unfiltered record carries neither a size nor a filter mask: every chunk
/// occupies exactly one uncompressed chunk's worth of bytes, and no filter can
/// have been skipped because there is no filter pipeline.
fn parse_chunk_record(
    rec: &[u8],
    btree_type: u8,
    ndims: usize,
    geom: &ChunkGeometry<'_>,
) -> Result<ChunkRecord, OxiH5Error> {
    // Bytes preceding the scaled coordinates.
    let prefix = if btree_type == 11 { 16 } else { 8 };
    if rec.len() < prefix {
        return Err(OxiH5Error::Format(format!(
            "chunk record: too short ({} bytes, need at least {prefix})",
            rec.len()
        )));
    }

    let read_u64_at = |o: usize| -> Result<u64, OxiH5Error> {
        rec.get(o..o + 8)
            .and_then(|s| s.try_into().ok())
            .map(u64::from_le_bytes)
            .ok_or_else(|| OxiH5Error::Format(format!("chunk record: u64 at {o} out of range")))
    };
    let read_u32_at = |o: usize| -> Result<u32, OxiH5Error> {
        rec.get(o..o + 4)
            .and_then(|s| s.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or_else(|| OxiH5Error::Format(format!("chunk record: u32 at {o} out of range")))
    };

    let address = read_u64_at(0)?;
    let (size, filter_mask) = if btree_type == 11 {
        (read_u32_at(8)?, read_u32_at(12)?)
    } else {
        (geom.chunk_bytes, 0u32)
    };

    // Remaining bytes encode the scaled (chunk-grid) coordinates, one u64 each.
    let scaled_bytes = rec.len() - prefix;
    let offsets = if ndims == 0 {
        Vec::new()
    } else {
        let needed = ndims.checked_mul(8).ok_or_else(|| {
            OxiH5Error::Format("chunk record: scaled coordinate size overflows".into())
        })?;
        if scaled_bytes < needed {
            return Err(OxiH5Error::Format(format!(
                "chunk record: {scaled_bytes} bytes of scaled coordinates for {ndims} dimensions \
                 (need {needed})"
            )));
        }
        let mut offs = Vec::with_capacity(ndims);
        for d in 0..ndims {
            let scaled = read_u64_at(prefix + d * 8)?;
            // Scale the chunk-grid coordinate up to an element offset, which is
            // what the chunk assembler works in.
            let extent = geom.chunk_dims.get(d).copied().unwrap_or(1);
            offs.push(scaled.saturating_mul(extent));
        }
        offs
    };

    Ok(ChunkRecord {
        address,
        size,
        filter_mask,
        offsets,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal single-leaf B-tree v2 in memory and verify we can
    /// parse the one chunk record it contains.
    #[test]
    fn test_btree_v2_single_leaf() {
        // One 1-D chunk at file offset 0x1000, size 256, filter_mask 0, offset 0.
        // record_size = 8 (addr) + 4 (size) + 4 (filter_mask) + 8 (offset) = 24 bytes
        // type = 11 (filtered)

        let record_size: u16 = 24;
        let ndims: usize = 1;

        // Build the header at position 0.
        let mut buf = vec![0u8; 512];
        let hdr = 0usize;
        buf[hdr..hdr + 4].copy_from_slice(b"BTHD");
        buf[hdr + 4] = 0; // version
        buf[hdr + 5] = 11; // type = filtered chunk
        buf[hdr + 6..hdr + 10].copy_from_slice(&100u32.to_le_bytes()); // node_size (dummy)
        buf[hdr + 10..hdr + 12].copy_from_slice(&record_size.to_le_bytes());
        buf[hdr + 12..hdr + 14].copy_from_slice(&0u16.to_le_bytes()); // depth = 0 (leaf)
        buf[hdr + 14] = 75; // split percent
        buf[hdr + 15] = 25; // merge percent
                            // root_addr at hdr+16: point to position 64 (leaf node)
        let leaf_pos: u64 = 64;
        buf[hdr + 16..hdr + 24].copy_from_slice(&leaf_pos.to_le_bytes());
        buf[hdr + 24..hdr + 26].copy_from_slice(&1u16.to_le_bytes()); // 1 record in root
                                                                      // total_records at hdr+26 (8 bytes)
        buf[hdr + 26..hdr + 34].copy_from_slice(&1u64.to_le_bytes());
        // checksum at hdr+34 (4 bytes) — ignored in parsing
        buf[hdr + 34..hdr + 38].copy_from_slice(&0u32.to_le_bytes());

        // Build the leaf node at position 64.
        let leaf = leaf_pos as usize;
        buf[leaf..leaf + 4].copy_from_slice(b"BTLF");
        buf[leaf + 4] = 0; // version
        buf[leaf + 5] = 11; // type
                            // Record at leaf+6:
        let r = leaf + 6;
        let chunk_addr: u64 = 0x1000;
        buf[r..r + 8].copy_from_slice(&chunk_addr.to_le_bytes()); // address
        buf[r + 8..r + 12].copy_from_slice(&256u32.to_le_bytes()); // size
        buf[r + 12..r + 16].copy_from_slice(&0u32.to_le_bytes()); // filter_mask
        buf[r + 16..r + 24].copy_from_slice(&0u64.to_le_bytes()); // offset[0] = 0
                                                                  // checksum after records (not validated, just needs to be present)
        buf[r + 24..r + 28].copy_from_slice(&0u32.to_le_bytes());

        let geom = ChunkGeometry {
            chunk_dims: &[1],
            chunk_bytes: 0,
        };
        let tree = BTreeV2::parse(&buf, 0, ndims, &geom).expect("parse failed");
        assert_eq!(tree.records().len(), 1);
        let rec = &tree.records()[0];
        assert_eq!(rec.address, 0x1000);
        assert_eq!(rec.size, 256);
        assert_eq!(rec.filter_mask, 0);
        assert_eq!(rec.offsets, vec![0u64]);
    }

    #[test]
    fn test_btree_v2_empty_undefined_root() {
        // A header pointing to UNDEF root should yield zero records.
        let mut buf = vec![0u8; 64];
        buf[0..4].copy_from_slice(b"BTHD");
        buf[4] = 0; // version
        buf[5] = 10; // type = non-filtered
        buf[6..10].copy_from_slice(&64u32.to_le_bytes()); // node_size
        buf[10..12].copy_from_slice(&24u16.to_le_bytes()); // record_size
        buf[12..14].copy_from_slice(&0u16.to_le_bytes()); // depth
        buf[14] = 75;
        buf[15] = 25;
        // root_addr = UNDEF
        buf[16..24].copy_from_slice(&u64::MAX.to_le_bytes());
        buf[24..26].copy_from_slice(&0u16.to_le_bytes());
        buf[26..34].copy_from_slice(&0u64.to_le_bytes());
        buf[34..38].copy_from_slice(&0u32.to_le_bytes());

        let geom = ChunkGeometry {
            chunk_dims: &[1],
            chunk_bytes: 0,
        };
        let tree = BTreeV2::parse(&buf, 0, 1, &geom).expect("parse failed");
        assert!(tree.records().is_empty());
    }

    #[test]
    fn test_bad_signature_rejected() {
        let buf = vec![0u8; 64];
        // Starts with all zeros — "BTHD" not present.
        let geom = ChunkGeometry {
            chunk_dims: &[1],
            chunk_bytes: 0,
        };
        let result = BTreeV2::parse(&buf, 0, 1, &geom);
        assert!(result.is_err());
    }

    /// Build a minimal BTHD+BTLF with 2 type-5 records (heap_id_len=8:
    /// 4-byte hash + 8-byte heap_id) and verify parse_name_index returns
    /// both heap IDs with correct bytes.
    #[test]
    fn test_btree_v2_name_index_single_leaf() {
        // type 5, heap_id_len = 8 → record_size = 4 + 8 = 12 bytes
        let heap_id_len: u8 = 8;
        let record_size: u16 = 12; // 4 hash + 8 id

        // Leaf node position in the buffer.
        let leaf_pos: u64 = 64;

        let mut buf = vec![0u8; 256];

        // ----- BTHD header at offset 0 -----
        buf[0..4].copy_from_slice(b"BTHD");
        buf[4] = 0; // version
        buf[5] = 5; // type = group name index
        buf[6..10].copy_from_slice(&128u32.to_le_bytes()); // node_size (dummy)
        buf[10..12].copy_from_slice(&record_size.to_le_bytes()); // record_size = 12
        buf[12..14].copy_from_slice(&0u16.to_le_bytes()); // depth = 0 (leaf)
        buf[14] = 75; // split percent
        buf[15] = 25; // merge percent
        buf[16..24].copy_from_slice(&leaf_pos.to_le_bytes()); // root_addr
        buf[24..26].copy_from_slice(&2u16.to_le_bytes()); // 2 records in root
        buf[26..34].copy_from_slice(&2u64.to_le_bytes()); // total records
        buf[34..38].copy_from_slice(&0u32.to_le_bytes()); // checksum (ignored)

        // ----- BTLF leaf at offset 64 -----
        let leaf = leaf_pos as usize;
        buf[leaf..leaf + 4].copy_from_slice(b"BTLF");
        buf[leaf + 4] = 0; // version
        buf[leaf + 5] = 5; // type

        // Record 0: 4-byte hash + 8-byte heap_id
        let r0 = leaf + 6;
        buf[r0..r0 + 4].copy_from_slice(&0xDEAD_BEEF_u32.to_le_bytes()); // hash (ignored)
        let id0: [u8; 8] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        buf[r0 + 4..r0 + 12].copy_from_slice(&id0);

        // Record 1: 4-byte hash + 8-byte heap_id
        let r1 = r0 + 12;
        buf[r1..r1 + 4].copy_from_slice(&0xCAFE_BABE_u32.to_le_bytes()); // hash (ignored)
        let id1: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
        buf[r1 + 4..r1 + 12].copy_from_slice(&id1);

        let ids = parse_name_index(&buf, 0, heap_id_len).expect("parse_name_index failed");
        assert_eq!(ids.len(), 2, "expected 2 heap IDs, got {}", ids.len());
        assert_eq!(ids[0], id0.to_vec(), "first heap_id mismatch");
        assert_eq!(ids[1], id1.to_vec(), "second heap_id mismatch");
    }

    /// Build a BTHD header at offset 0 pointing at a single BTLF leaf holding
    /// `records` raw record bytes of `record_size` each.
    fn single_leaf_tree(record_type: u8, record_size: u16, records: &[Vec<u8>]) -> Vec<u8> {
        let leaf_pos: u64 = 64;
        let mut buf = vec![0u8; 64 + 6 + records.len() * record_size as usize + 4];
        buf[0..4].copy_from_slice(b"BTHD");
        buf[5] = record_type;
        buf[6..10].copy_from_slice(&512u32.to_le_bytes());
        buf[10..12].copy_from_slice(&record_size.to_le_bytes());
        buf[16..24].copy_from_slice(&leaf_pos.to_le_bytes());
        buf[24..26].copy_from_slice(&(records.len() as u16).to_le_bytes());
        buf[26..34].copy_from_slice(&(records.len() as u64).to_le_bytes());
        let leaf = leaf_pos as usize;
        buf[leaf..leaf + 4].copy_from_slice(b"BTLF");
        buf[leaf + 5] = record_type;
        let mut pos = leaf + 6;
        for record in records {
            assert_eq!(record.len(), record_size as usize);
            buf[pos..pos + record.len()].copy_from_slice(record);
            pos += record.len();
        }
        buf
    }

    /// Type 8 records carry the heap ID first, then flags, creation order and
    /// name hash; the heap ID must come back untouched and the header's record
    /// size must be checked against the type.
    #[test]
    fn attr_name_index_returns_heap_ids() {
        let id0 = [0x00, 0xfc, 0, 0, 0, 0, 0x3c, 0];
        let id1 = [0x00, 0x5a, 1, 0, 0, 0, 0x1b, 0];
        let mut r0 = id0.to_vec();
        r0.push(0); // message flags
        r0.extend_from_slice(&5u32.to_le_bytes()); // creation order
        r0.extend_from_slice(&0x1020_a84c_u32.to_le_bytes()); // name hash
        let mut r1 = id1.to_vec();
        r1.push(0);
        r1.extend_from_slice(&7u32.to_le_bytes());
        r1.extend_from_slice(&0x3742_bd87_u32.to_le_bytes());
        let buf = single_leaf_tree(8, 17, &[r0, r1]);
        let ids = parse_attr_name_index(&buf, 0).unwrap();
        assert_eq!(ids, vec![id0.to_vec(), id1.to_vec()]);

        // A creation-order index has a different record size; reading it as a
        // name index must fail loudly rather than mis-slice the records.
        assert!(parse_attr_creation_order_index(&buf, 0).is_err());
    }

    #[test]
    fn attr_creation_order_index_returns_heap_ids() {
        let id = [0x00, 0x16, 0, 0, 0, 0, 0x41, 0];
        let mut record = id.to_vec();
        record.push(0);
        record.extend_from_slice(&0u32.to_le_bytes());
        let buf = single_leaf_tree(9, 13, &[record]);
        assert_eq!(
            parse_attr_creation_order_index(&buf, 0).unwrap(),
            vec![id.to_vec()]
        );
    }

    /// One 13-byte creation-order record whose heap ID is `n` in every byte.
    fn creation_order_record(n: u8) -> Vec<u8> {
        let mut record = vec![n; 8];
        record.push(0);
        record.extend_from_slice(&u32::from(n).to_le_bytes());
        record
    }

    /// Writes a node of `records` at `at` and returns the offset after them.
    fn write_node(buf: &mut [u8], at: usize, signature: &[u8; 4], records: &[Vec<u8>]) -> usize {
        buf[at..at + 4].copy_from_slice(signature);
        buf[at + 5] = 9;
        let mut pos = at + 6;
        for record in records {
            buf[pos..pos + record.len()].copy_from_slice(record);
            pos += record.len();
        }
        pos
    }

    /// A header at offset 0 for a creation-order index of 512-byte nodes.
    fn creation_order_header(buf: &mut [u8], depth: u16, root: u64, root_records: u16) {
        buf[0..4].copy_from_slice(b"BTHD");
        buf[5] = 9;
        buf[6..10].copy_from_slice(&512u32.to_le_bytes());
        buf[10..12].copy_from_slice(&13u16.to_le_bytes());
        buf[12..14].copy_from_slice(&depth.to_le_bytes());
        buf[16..24].copy_from_slice(&root.to_le_bytes());
        buf[24..26].copy_from_slice(&root_records.to_le_bytes());
    }

    /// An object of more than 38 attributes: libhdf5 splits the 512-byte leaf
    /// and writes a root of one record over two leaves.  Each child pointer is
    /// nine bytes there, the count in ONE byte, since no leaf holds more than
    /// 38.  Read as ten, the second address came out as
    /// `0x2500000000000013`: the first address's high bytes under the second
    /// leaf's 37 records.
    #[test]
    fn a_root_over_two_leaves_reads_one_byte_counts() {
        let mut buf = vec![0u8; 0x1800];
        creation_order_header(&mut buf, 1, 0x400, 1);
        let pointers = write_node(&mut buf, 0x400, b"BTIN", &[creation_order_record(3)]);
        for (i, (address, count)) in [(0x1000u64, 2u8), (0x1300, 2)].into_iter().enumerate() {
            let at = pointers + i * 9;
            buf[at..at + 8].copy_from_slice(&address.to_le_bytes());
            buf[at + 8] = count;
        }
        write_node(
            &mut buf,
            0x1000,
            b"BTLF",
            &[creation_order_record(1), creation_order_record(2)],
        );
        write_node(
            &mut buf,
            0x1300,
            b"BTLF",
            &[creation_order_record(4), creation_order_record(5)],
        );
        let ids = parse_attr_creation_order_index(&buf, 0).unwrap();
        // The root's own record is the third attribute, not a copy of one in
        // a leaf.
        let expected: Vec<Vec<u8>> = (1..=5).map(|n| vec![n; 8]).collect();
        assert_eq!(ids, expected);
    }

    /// The widths libhdf5 computes: 38 records a leaf of 13-byte records in
    /// 512 bytes (one byte); 22 a node above the leaves, so 896 below one of
    /// its parents' children (two bytes more in a pointer two levels up).
    #[test]
    fn child_pointer_widths_follow_the_node_size() {
        let pointers = ChildPointers::of(512, 13, 2).unwrap();
        assert_eq!((pointers.len(1), pointers.len(2)), (9, 11));
        // A chunk index's 2048-byte nodes of 40-byte records: 50 a leaf.
        assert_eq!(ChildPointers::of(2048, 40, 1).unwrap().len(1), 9);
        // 4096-byte nodes of 8-byte records hold 510 a leaf: two bytes.
        assert_eq!(ChildPointers::of(4096, 8, 1).unwrap().len(1), 10);
        assert!(ChildPointers::of(8, 13, 1).is_err());
    }
}
