pub use hybrid_mirror_portable::{
    StorageBackend,
    ReadSource,
    read_through,
};

use std::{
    fs::File,
    io,
    os::unix::fs::FileExt,
};

pub struct UnixStorage(pub File);

impl StorageBackend for UnixStorage {
    type Error = io::Error;

    fn read_at(
        &self,
        offset: u64,
        output: &mut [u8],
    ) -> io::Result<()> {
        self.0.read_exact_at(output, offset)
    }

    fn write_at(
        &self,
        offset: u64,
        data: &[u8],
    ) -> io::Result<()> {
        self.0.write_all_at(data, offset)
    }

    fn sync(&self) -> io::Result<()> {
        self.0.sync_data()
    }
}
