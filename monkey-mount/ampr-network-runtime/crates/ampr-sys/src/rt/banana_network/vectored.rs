//! Resume logic of one vectored read.
use crate::rt::pack::SceKernelIovec;
use ampr_format::{Error, Result};

/// Fills every segment from one contiguous file range. `read` is one vectored
/// call; a short result continues where it stopped.
pub(super) fn fill_vectored(iov:&mut[SceKernelIovec],mut offset:u64,mut read:impl FnMut(&[SceKernelIovec],u64)->isize)->Result<()> {
    let mut first=0;
    while first<iov.len() {
        let n=read(&iov[first..],offset);
        if n<=0 {return Err(Error::Io)}
        let mut n=n as usize;
        offset+=n as u64;
        while n!=0 {
            let Some(v)=iov.get_mut(first) else {return Err(Error::Io)};
            let used=n.min(v.iov_len);
            v.iov_base=v.iov_base.cast::<u8>().wrapping_add(used).cast();
            v.iov_len-=used;
            n-=used;
            if v.iov_len==0 {first+=1;}
        }
    }
    Ok(())
}

#[cfg(test)]
mod vectored_tests {
    use super::*;

    fn run(results:&[isize])->(Result<()>,[u8;12]) {
        let data:[u8;12]=core::array::from_fn(|i|i as u8+1);
        let (mut a,mut b,mut c)=([0u8;4],[0u8;4],[0u8;4]);
        let mut iov=[&mut a,&mut b,&mut c].map(|s|SceKernelIovec{iov_base:s.as_mut_ptr().cast(),iov_len:4});
        let mut i=0;
        let r=fill_vectored(&mut iov,0,|v,at|{
            let n=results[i];i+=1;
            let (mut at,mut left)=(at as usize,n.max(0)as usize);
            for s in v {let k=left.min(s.iov_len);unsafe{core::ptr::copy(data[at..].as_ptr(),s.iov_base.cast(),k)};at+=k;left-=k;}
            n
        });
        let mut all=[0u8;12];all[..4].copy_from_slice(&a);all[4..8].copy_from_slice(&b);all[8..].copy_from_slice(&c);
        (r,all)
    }

    #[test]
    fn full_and_short_vectored_reads_fill_every_segment() {
        for plan in [&[12][..],&[3,6,3],&[4,8]] {
            let (r,all)=run(plan);
            assert!(r.is_ok());
            assert_eq!(all,core::array::from_fn(|i|i as u8+1));
        }
    }

    #[test]
    fn failed_vectored_read_is_an_error() {
        assert!(run(&[-1]).0.is_err());
        assert!(run(&[5,0]).0.is_err());
    }
}
