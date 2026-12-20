"""Compile the real Fixed writer + bit lookup in isolation. No PS5 SDK needed."""
from pathlib import Path
import tempfile
import subprocess

root = Path(__file__).resolve().parents[1]
src = root / 'vendor/kraken-runtime/src'
launch = (src / 'network_launch.rs').read_text()
assert 'if mode==1 {3} else {mode}' in launch
assert 'replicas[14..16].copy_from_slice(&[3,0])' in launch
assert 'replicas[14..16].copy_from_slice(&[1,1])' in launch
assert 'atomic_bytes(&app0.join("dual.map")' in launch
assert 'dual_available(state,&staged,tid)' in (src / 'web.rs').read_text()

def function(code, name):
    start = code.index('fn '+name+'(')
    return code[start:code.index('\n}',start)+2]

with tempfile.TemporaryDirectory() as tmp:
    for folder in ('ampr-053','ampr-network-runtime','ampr-network-runtime-050',
                   'ampr-network-runtime-051','ampr-network-runtime-054'):
        rt = root / folder / 'crates/ampr-sys/src/rt'
        b = (rt/'banana_network/mod.rs').read_text()
        z = (rt/'pack/zstd.rs').read_text()
        v = (rt/'pack/virtual_read.rs').read_text()
        assert 'mapped_source' not in b and 'matches!(h[17],0|2|3)' in b
        assert 'plan.map!=[3,0]' in b and 'plan.map!=[1,1]' in b
        assert 'src:if net {1} else {0}' in b and 'fixed==Some(0)' in b
        assert 'task.chunk_index, error_out' in v
        assert '.take(if fixed.is_some() { 0 } else { usize::MAX })' in v
        exe = Path(tmp)/'mapcheck'
        code = 'use std::io;\nfn error(s:&str)->io::Error {io::Error::other(s.to_owned())}\n'
        code += function(launch,'fixed_map')+'\n'+function(z,'map_entry')+"""
fn main() {
    let id = [41u8;16];
    assert!(fixed_map(&id,0).is_err());
    assert!(fixed_map(&id[..15],10).is_err());
    assert!(fixed_map(&id,8388609).is_err());
    for n in [1u64,2,3,7,8,9,16,17,4095,4096,4097,1_000_001,8_388_608] {
        let map=fixed_map(&id,n).unwrap();
        assert_eq!(&map[..8], b"DMAP0001");
        assert_eq!(&map[8..24],&id);
        assert_eq!(&map[24..32],&n.to_le_bytes());
        let bits=&map[32..];
        assert_eq!(bits.len(),(n as usize).div_ceil(8));
        let mut lan=0;
        for i in 0..n as u32 {
            let source=map_entry(bits,i).unwrap();
            assert_eq!(source,if i%2==0 {2} else {0});
            lan+=u64::from(source==2);
        }
        assert_eq!(lan,n.div_ceil(2));
        assert_eq!(map_entry(bits,(bits.len()*8) as u32),None);
    }
}"""
        subprocess.run(['rustc','--edition=2021','-O','-','-o',str(exe)],input=code,text=True,check=True)
        subprocess.run([str(exe)],check=True)
        print(folder,'Fixed map writer/reader PASS')
