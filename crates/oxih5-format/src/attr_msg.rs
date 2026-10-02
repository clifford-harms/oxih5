//! Attribute Info message (HDF5 message type 0x0015).
//!
//! When an object carries more attributes than fit compactly in its header
//! (libhdf5's default threshold is eight), the attributes move to *dense*
//! storage: each attribute message lives in a fractal heap and is indexed by
//! one or two version-2 B-trees (by name, and optionally by creation order).
//! The Attribute Info message holds the addresses of those structures.  It is
//! the attribute counterpart of the Link Info message in [`crate::link_msg`].

use crate::context::ParseContext;
use oxih5_core::OxiH5Error;

/// Parsed contents of an Attribute Info message (HDF5 message type 0x0015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedAttributeInfo {
    /// Largest creation-order index assigned so far, when creation order is tracked.
    pub max_creation_index: Option<u16>,
    /// Address of the fractal heap holding the attribute messages (`None` = no dense storage).
    pub fractal_heap_address: Option<u64>,
    /// Address of the B-tree v2 (type 8) indexing attributes by name.
    pub name_index_address: Option<u64>,
    /// Address of the B-tree v2 (type 9) indexing attributes by creation order.
    pub creation_order_index_address: Option<u64>,
}

impl ParsedAttributeInfo {
    /// True when the message points at an existing dense attribute store.
    pub fn has_dense_storage(&self) -> bool {
        self.fractal_heap_address.is_some()
            && (self.name_index_address.is_some() || self.creation_order_index_address.is_some())
    }
}

/// Parse an Attribute Info message body (HDF5 message type 0x0015).
///
/// Layout (all little-endian, soo = `ctx.size_of_offsets`), per HDF5 file
/// format specification §IV.A.2.v:
/// ```text
///  0   1    version = 0
///  1   1    flags
///             bit 0: creation order tracked
///             bit 1: creation order indexed
/// [2   2]   maximum creation index (only if bit 0 set)
///  *   soo  fractal heap address (u64::MAX = absent)
///  *   soo  attribute name v2 B-tree address (u64::MAX = absent)
/// [*   soo] attribute creation order v2 B-tree address (only if bit 1 set)
/// ```
pub fn parse_attribute_info(
    body: &[u8],
    ctx: &ParseContext,
) -> Result<ParsedAttributeInfo, OxiH5Error> {
    if body.len() < 2 {
        return Err(OxiH5Error::Format(
            "attribute info message too short".to_string(),
        ));
    }
    let version = body[0];
    if version != 0 {
        return Err(OxiH5Error::Format(format!(
            "attribute info message: unsupported version {version}"
        )));
    }
    let flags = body[1];
    let creation_order_tracked = (flags & 0b01) != 0;
    let creation_order_indexed = (flags & 0b10) != 0;
    let soo = ctx.size_of_offsets as usize;

    let mut pos = 2usize;
    let max_creation_index = if creation_order_tracked {
        let value = body
            .get(pos..pos + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| {
                OxiH5Error::Format(
                    "attribute info message: missing maximum creation index".to_string(),
                )
            })?;
        pos += 2;
        Some(value)
    } else {
        None
    };

    let fractal_heap_address = defined(ctx.read_offset(body, pos)?);
    pos += soo;
    let name_index_address = defined(ctx.read_offset(body, pos)?);
    pos += soo;
    let creation_order_index_address = if creation_order_indexed {
        defined(ctx.read_offset(body, pos)?)
    } else {
        None
    };

    Ok(ParsedAttributeInfo {
        max_creation_index,
        fractal_heap_address,
        name_index_address,
        creation_order_index_address,
    })
}

fn defined(address: u64) -> Option<u64> {
    if address == u64::MAX {
        None
    } else {
        Some(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(flags: u8, max_index: Option<u16>, addresses: &[u64]) -> Vec<u8> {
        let mut body = vec![0u8, flags];
        if let Some(index) = max_index {
            body.extend_from_slice(&index.to_le_bytes());
        }
        for address in addresses {
            body.extend_from_slice(&address.to_le_bytes());
        }
        body
    }

    #[test]
    fn parses_tracked_and_indexed_creation_order() {
        // The shape netCDF-4 writes: both flag bits set, three addresses.
        let ctx = ParseContext::default_v0();
        let info = parse_attribute_info(&body(0b11, Some(9), &[640, 786, 824]), &ctx).unwrap();
        assert_eq!(
            info,
            ParsedAttributeInfo {
                max_creation_index: Some(9),
                fractal_heap_address: Some(640),
                name_index_address: Some(786),
                creation_order_index_address: Some(824),
            }
        );
        assert!(info.has_dense_storage());
    }

    #[test]
    fn undefined_addresses_mean_compact_storage() {
        // libhdf5 keeps the message around with undefined addresses once the
        // object has been below the dense threshold.
        let ctx = ParseContext::default_v0();
        let info =
            parse_attribute_info(&body(0b11, Some(3), &[u64::MAX, u64::MAX, u64::MAX]), &ctx)
                .unwrap();
        assert!(!info.has_dense_storage());
        assert_eq!(info.fractal_heap_address, None);
    }

    #[test]
    fn flags_zero_has_no_optional_fields() {
        let ctx = ParseContext::default_v0();
        let info = parse_attribute_info(&body(0, None, &[0x100, 0x200]), &ctx).unwrap();
        assert_eq!(info.max_creation_index, None);
        assert_eq!(info.fractal_heap_address, Some(0x100));
        assert_eq!(info.name_index_address, Some(0x200));
        assert_eq!(info.creation_order_index_address, None);
    }

    #[test]
    fn rejects_short_or_unknown_version() {
        let ctx = ParseContext::default_v0();
        assert!(parse_attribute_info(&[0], &ctx).is_err());
        assert!(parse_attribute_info(&body(0, None, &[1]), &ctx).is_err());
        let mut v1 = body(0, None, &[1, 2]);
        v1[0] = 1;
        assert!(parse_attribute_info(&v1, &ctx).is_err());
    }
}
