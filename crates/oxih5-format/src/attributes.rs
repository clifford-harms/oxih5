//! Attribute enumeration for an object header: compact and dense storage.
//!
//! Compact attributes are Attribute messages (0x000C) stored directly in the
//! object header.  Once an object holds more than libhdf5's threshold (eight
//! by default) they move to dense storage: a fractal heap of attribute
//! messages indexed by version-2 B-trees, located through the Attribute Info
//! message (0x0015).  netCDF-4 adds five attributes of its own to every
//! coordinate variable, so real-world CF files reach dense storage with as few
//! as four user attributes; a reader that only walks 0x000C messages sees
//! *none* of them.

use crate::attr_msg::parse_attribute_info;
use crate::btree_v2::{parse_attr_creation_order_index, parse_attr_name_index};
use crate::context::ParseContext;
use crate::fractal_heap::FractalHeap;
use crate::{header, message};
use oxih5_core::{Attribute, OxiH5Error};

const MSG_ATTRIBUTE: u16 = 0x000C;
const MSG_ATTRIBUTE_INFO: u16 = 0x0015;

/// Read every attribute of the object whose header starts at `object_header_addr`.
///
/// Compact (0x000C) attributes come first in header order, followed by dense
/// attributes in creation order when the creation-order index exists, else in
/// name-index order.  An individual attribute message that fails to parse is
/// skipped, matching the long-standing compact-path behaviour; a dense store
/// whose heap or index cannot be parsed is an error, because silently dropping
/// a whole attribute set is exactly the failure this function exists to avoid.
pub fn read_attributes(
    file_data: &[u8],
    object_header_addr: u64,
    ctx: &ParseContext,
) -> Result<Vec<Attribute>, OxiH5Error> {
    let messages = header::parse_messages(file_data, object_header_addr)?;
    let mut attributes = Vec::new();
    let mut attribute_info = None;
    for msg in &messages {
        match msg.msg_type {
            MSG_ATTRIBUTE => {
                if let Ok(attr) = message::parse_attribute(&msg.data) {
                    attributes.push(attr);
                }
            }
            MSG_ATTRIBUTE_INFO => {
                attribute_info = Some(parse_attribute_info(&msg.data, ctx)?);
            }
            _ => {}
        }
    }
    if let Some(info) = attribute_info.filter(|info| info.has_dense_storage()) {
        let heap_addr = info
            .fractal_heap_address
            .ok_or_else(|| OxiH5Error::Format("dense attributes without a heap".into()))?;
        let heap = FractalHeap::parse(file_data, heap_addr, ctx.size_of_offsets)?;
        let heap_ids = match (info.creation_order_index_address, info.name_index_address) {
            (Some(addr), _) => parse_attr_creation_order_index(file_data, addr)?,
            (None, Some(addr)) => parse_attr_name_index(file_data, addr)?,
            (None, None) => Vec::new(),
        };
        for id in &heap_ids {
            let (heap_offset, object_size) = heap.parse_heap_id(id)?;
            if object_size == 0 {
                continue;
            }
            let bytes = heap.read_object(heap_offset, object_size)?;
            if let Ok(attr) = message::parse_attribute(&bytes) {
                attributes.push(attr);
            }
        }
    }
    Ok(attributes)
}
