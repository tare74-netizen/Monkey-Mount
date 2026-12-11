#![no_std]

pub trait StorageBackend {
    type Error;

    fn read_at(
        &self,
        offset: u64,
        output: &mut [u8],
    ) -> Result<(), Self::Error>;

    fn write_at(
        &self,
        offset: u64,
        data: &[u8],
    ) -> Result<(), Self::Error>;

    fn sync(&self) -> Result<(), Self::Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadSource {
    Local,
    Remote { cache_hint: bool },
}

pub fn read_through<E>(
    output: &mut [u8],
    local: impl FnOnce(&mut [u8]) -> bool,
    remote: impl FnOnce(&mut [u8]) -> Result<bool, E>,
) -> Result<ReadSource, E> {
    if local(output) {
        return Ok(ReadSource::Local);
    }

    let cache_hint = remote(output)?;
    Ok(ReadSource::Remote { cache_hint })
}

pub mod storage;
