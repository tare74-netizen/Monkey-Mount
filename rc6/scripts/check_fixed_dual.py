"""Host smoke test for all five RC49 network runtimes. Run from any directory."""
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
src = root / 'vendor/kraken-runtime/src'
launch = (src / 'network_launch.rs').read_text()
assert 'replicas[14..16].copy_from_slice(&[2,0])' in launch
assert 'u8::from(dual)' in launch
assert 'if dual { candidates } else { &[] }' in launch
assert '/mnt/usb{i}' in (src / 'network.rs').read_text()
with tempfile.TemporaryDirectory() as tmp:
    for folder in ('ampr-053','ampr-network-runtime','ampr-network-runtime-050',
                   'ampr-network-runtime-051','ampr-network-runtime-054'):
        rt = root / folder / 'crates/ampr-sys/src/rt'
        code = (rt / 'banana_network/mod.rs').read_text()
        assert 'h[14..16]!=[2,0]' in code and 'dual:h[17]==1' in code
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
