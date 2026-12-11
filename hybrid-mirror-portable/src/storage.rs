use crate::StorageBackend;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub offset: u64,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub id: u32,
    pub checksum: u32,
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut i = 0;

    while i < 256 {
        let mut v = i as u32;
        let mut k = 0;

        while k < 8 {
            v = (v >> 1)
                ^ (0xedb88320
                & 0u32.wrapping_sub(v & 1));
            k += 1;
        }

        table[i] = v;
        i += 1;
    }

    table
}

static CRC_TABLE: [u32; 256] = crc_table();

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut c = !0u32;

    for &v in bytes {
        c = CRC_TABLE[
            ((c ^ v as u32) & 255) as usize
        ] ^ (c >> 8);
    }

    !c
}

pub fn validate_ranges(
    size: u64,
    ranges: &[Range],
) -> bool {
    if ranges.len() > u32::MAX as usize {
        return false;
    }

    let mut end = 0u64;

    for range in ranges {
        if range.len == 0 || range.offset < end {
            return false;
        }

        match range.offset.checked_add(
            range.len as u64
        ) {
            Some(next) if next <= size => {
                end = next;
            }
            _ => return false,
        }
    }

    true
}

pub fn encode_record(
    record: Record,
) -> [u8; 12] {
    let mut out = [0u8; 12];

    out[..4].copy_from_slice(
        &record.id.to_le_bytes()
    );

    out[4..8].copy_from_slice(
        &record.checksum.to_le_bytes()
    );

    let checksum = crc32(&out[..8]);

    out[8..].copy_from_slice(
        &checksum.to_le_bytes()
    );

    out
}

pub fn decode_record(
    bytes: &[u8; 12],
) -> Option<Record> {
    let stored = u32::from_le_bytes(
        bytes[8..12].try_into().ok()?
    );

    if crc32(&bytes[..8]) != stored {
        return None;
    }

    Some(Record {
        id: u32::from_le_bytes(
            bytes[..4].try_into().ok()?
        ),
        checksum: u32::from_le_bytes(
            bytes[4..8].try_into().ok()?
        ),
    })
}

pub fn read_verified<B: StorageBackend>(
    backend: &B,
    range: Range,
    expected_crc: u32,
    output: &mut [u8],
) -> bool {
    if output.len() != range.len as usize {
        return false;
    }

    if backend.read_at(
        range.offset, output
    ).is_err() {
        return false;
    }

    crc32(output) == expected_crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_standard_vector() {
        assert_eq!(
            crc32(b"123456789"),
            0xcbf43926
        );
    }

    #[test]
    fn journal_roundtrip() {
        let record = Record {
            id: 123,
            checksum: 456,
        };

        let mut bytes = encode_record(record);

        assert_eq!(
            decode_record(&bytes),
            Some(record)
        );

        bytes[5] ^= 1;

        assert_eq!(
            decode_record(&bytes),
            None
        );
    }

    #[test]
    fn range_validation() {
        assert!(validate_ranges(
            1024,
            &[
                Range { offset: 64, len: 128 },
                Range { offset: 192, len: 128 },
            ]
        ));

        assert!(!validate_ranges(
            1024,
            &[
                Range { offset: 64, len: 128 },
                Range { offset: 100, len: 128 },
            ]
        ));

        assert!(!validate_ranges(
            1024,
            &[Range {
                offset: 1000,
                len: 100,
            }]
        ));
    }
}
