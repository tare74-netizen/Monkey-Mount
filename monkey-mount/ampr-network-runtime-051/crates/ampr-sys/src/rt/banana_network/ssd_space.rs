//! CONTROL-plane filesystem-space decoding.
//!
//! The statfs prefix and storage alignment are verified against the
//! PS5 SDK headers by scripts/check_ssd_statfs_abi.c.
//! This module is also compiled and executed by host tests.

pub(crate) const STATFS_BUFFER_BYTES: usize = 4096;

const BSIZE_OFFSET: usize = 16;
const BLOCKS_OFFSET: usize = 32;
const BAVAIL_OFFSET: usize = 48;

#[repr(C, align(16))]
pub(crate) struct StatfsBuffer {
    bytes: [u8; STATFS_BUFFER_BYTES],
}

impl StatfsBuffer {
    pub(crate) fn new() -> Self {
        Self {
            bytes: [0; STATFS_BUFFER_BYTES],
        }
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut core::ffi::c_void {
        self.bytes.as_mut_ptr().cast()
    }

    fn word(&self, offset: usize) -> [u8; 8] {
        let mut result = [0u8; 8];
        result.copy_from_slice(&self.bytes[offset..offset + 8]);
        result
    }

    pub(crate) fn available_bytes(&self) -> Option<u64> {
        let block_size = u64::from_ne_bytes(self.word(BSIZE_OFFSET));
        let total_blocks = u64::from_ne_bytes(self.word(BLOCKS_OFFSET));
        let available_blocks = i64::from_ne_bytes(self.word(BAVAIL_OFFSET));

        checked_available_bytes(
            block_size,
            total_blocks,
            available_blocks,
        )
    }
}

fn checked_available_bytes(
    block_size: u64,
    total_blocks: u64,
    available_blocks: i64,
) -> Option<u64> {
    if block_size == 0 {
        return None;
    }

    // Negative f_bavail means ordinary allocation space is exhausted.
    let available = available_blocks.max(0) as u64;

    if available > total_blocks {
        return None;
    }

    let bytes = block_size.checked_mul(available)?;

    // CONTROL_SYNC uses this value as its unknown sentinel.
    if bytes == u64::MAX {
        return None;
    }

    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(buffer: &mut StatfsBuffer, offset: usize, bytes: [u8; 8]) {
        buffer.bytes[offset..offset + 8].copy_from_slice(&bytes);
    }

    #[test]
    fn statfs_decodes_real_available_blocks() {
        let mut buffer = StatfsBuffer::new();

        put(&mut buffer, BSIZE_OFFSET, 16384u64.to_ne_bytes());
        put(&mut buffer, BLOCKS_OFFSET, 200000u64.to_ne_bytes());
        put(&mut buffer, BAVAIL_OFFSET, 65536i64.to_ne_bytes());

        assert_eq!(
            buffer.available_bytes(),
            Some(1024 * 1024 * 1024)
        );

        assert_eq!(buffer.as_mut_ptr() as usize % 16, 0);
        assert_eq!(core::mem::size_of::<StatfsBuffer>(), 4096);
    }

    #[test]
    fn statfs_reports_exhausted_space_as_zero() {
        assert_eq!(checked_available_bytes(4096, 100, 0), Some(0));
        assert_eq!(checked_available_bytes(4096, 100, -1), Some(0));
    }

    #[test]
    fn statfs_rejects_missing_or_inconsistent_measurements() {
        assert_eq!(StatfsBuffer::new().available_bytes(), None);
        assert_eq!(checked_available_bytes(0, 100, 10), None);
        assert_eq!(checked_available_bytes(4096, 100, 101), None);
    }

    #[test]
    fn statfs_rejects_overflow_and_unknown_sentinel() {
        assert_eq!(
            checked_available_bytes(u64::MAX, 10, 2),
            None
        );
        assert_eq!(
            checked_available_bytes(u64::MAX, 10, 1),
            None
        );
    }
}
