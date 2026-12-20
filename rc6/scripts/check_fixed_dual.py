"""Host smoke test for all five RC49 network runtimes. Run from any directory."""
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
src = root / 'vendor/kraken-runtime/src'
launch = (src / 'network_launch.rs').read_text()
assert 'replicas[14..16].copy_from_slice(&[2,0])' in launch
assert 'flags,workers,mode' in launch
assert 'replicas[14..16].copy_from_slice(&[1,1])' in launch
assert 'Some(Some("dynamic"))=>Ok(2)' in launch
assert 'Some(Some("fixed"))=>Ok(1)' in launch
assert 'dual_available(state,&staged,tid)' in (src / 'web.rs').read_text()
assert 'if dual { candidates } else { &[] }' in launch
assert '/mnt/usb{i}' in (src / 'network.rs').read_text()
with tempfile.TemporaryDirectory() as tmp:
    for folder in ('ampr-053','ampr-network-runtime','ampr-network-runtime-050',
                   'ampr-network-runtime-051','ampr-network-runtime-054'):
        rt = root / folder / 'crates/ampr-sys/src/rt'
        code = (rt / 'banana_network/mod.rs').read_text()
        assert 'h[14..16]!=[2,0]' in code and 'mode:h[17]' in code
        assert 'if cfg.mode==2' in code and 'src:if net {1} else {0}' in code
        assert 'plan.map!=[1,1]' in code and 'plan.map!=[2,0]' in code
        assert 'p.replica_pin != 0' in (rt / 'pack/worker.rs').read_text()
        start = code.index('fn mapped_source(')
        helper = code[start:code.index('\n}', start)+2]
        exe = Path(tmp) / 'check'
        subprocess.run(['rustc','--edition=2021','-','-o',str(exe)],check=True,
                       text=True,input=helper+"""
fn main() {
    for i in [0u64,1,2,3,4095,4096,65537, (1<<44)-1] {
        for delta in [0,1,1048575] {
            assert_eq!(mapped_source([2,0],i*1048576+delta),if i%2==0 {2} else {0});
        }
    }
}""")
        subprocess.run([str(exe)],check=True)
        print(folder, 'map OK')
