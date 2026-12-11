// SPDX-License-Identifier: GPL-3.0-or-later
use hybrid_mirror_core::{Mirror,Range,reader::{Reader,Source},transport::Connection};
use std::{net::TcpStream,path::PathBuf,time::Duration};
fn main()->Result<(),Box<dyn std::error::Error>>{
    let mut args=std::env::args().skip(1);
    let addr=args.next().ok_or("missing address")?;
    let dir=PathBuf::from(args.next().ok_or("missing cache dir")?);
    let range=Range{offset:64,len:128};
    let mut conn=Connection::new(TcpStream::connect(addr)?,Duration::from_secs(5))?;
    let mut b=[0;128];
    let expected:[u8;128]=std::array::from_fn(|i|[1,2,3,4][i%4]);
    let read=Reader::new(Mirror::open(&dir,[42;32],4096,vec![range],128)?,true)?;
    for _ in 0..2 {
        assert_eq!(read.read(0,&mut b,|r,o|conn.read("data.pak",4096,r,o,true,true))?,Source::Remote);
        assert_eq!(b,expected);
    }
    assert_eq!(read.finish()?.written_bytes,128);
    let read=Reader::new(Mirror::open(&dir,[42;32],4096,vec![range],128)?,false)?;
    assert_eq!(read.read(0,&mut b,|_,_|panic!("local hit attempted remote read"))?,Source::Local);
    assert_eq!(b,expected);
    println!("BNP2 real-server read-through and reopen: PASS");
    Ok(())
}
