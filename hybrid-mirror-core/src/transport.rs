
use std::{
    io::{self, Read, Write},
    net::TcpStream,
    time::Duration,
};

use super::Range;
use ampr_format::{
    banana_wire::{self, Transport},
    Error,
};

struct SocketTransport<'a>(&'a mut TcpStream);

impl Transport for SocketTransport<'_> {
    fn write_all(
        &mut self,
        data: &[u8],
    ) -> ampr_format::Result<()> {
        self.0.write_all(data).map_err(|_| Error::Io)
    }

    fn read_exact(
        &mut self,
        data: &mut [u8],
    ) -> ampr_format::Result<()> {
        self.0.read_exact(data).map_err(|_| Error::Io)
    }
}

pub struct Connection {
    stream: TcpStream,
    next: u32,
    failed: bool,
}

impl Connection {
    pub fn new(
        stream: TcpStream,
        timeout: Duration,
    ) -> io::Result<Self> {
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_nodelay(true)?;

        Ok(Self {
            stream,
            next: 1,
            failed: false,
        })
    }

    pub fn read(
        &mut self,
        path: &str,
        file_size: u64,
        range: Range,
        out: &mut [u8],
        advice_supported: bool,
        pressure: bool,
    ) -> io::Result<bool> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Reconnect required"
            ));
        }

        if out.len() != range.len as usize
            || out.is_empty()
            || out.len() > 256 * 1024
            || range.offset.checked_add(
                range.len as u64
            ).is_none_or(|end| end > file_size)
        {
            return Err(io::Error::other(
                "Invalid range"
            ));
        }

        let id = self.next;
        self.next = self.next.wrapping_add(1);

        let result = banana_wire::request_with_advice(
            &mut SocketTransport(&mut self.stream),
            id,
            path.as_bytes(),
            range.offset,
            out,
            advice_supported,
            pressure,
        );

        match result {
            Ok(reply) if reply.size == file_size => {
                Ok(reply.mirror_hint)
            }
            _ => {
                self.failed = true;
                Err(io::Error::other(
                    "Invalid BNP2 response"
                ))
            }
        }
    }
}
