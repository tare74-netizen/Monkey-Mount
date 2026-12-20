"""Exercise the actual Forge owner rule and check both runtime paths."""
from pathlib import Path
import tempfile
import subprocess

root = Path(__file__).resolve().parents[1]
src = root / 'vendor/kraken-runtime/src'
launch = (src / 'network_launch.rs').read_text()
assert 'if mode==1 {3} else {mode}' in launch
assert 'replicas[14..16].copy_from_slice(&[1,1])' in launch
assert 'dual.map' not in launch and 'fixed_map(' not in launch
assert 'dual_available(state,&staged,tid)' in (src / 'web.rs').read_text()
ui = (src / 'ui.html').read_text()
assert 'Check USB compatibility' not in ui and 'Dual Mode' in ui
assert 'read_mode:rc3ReadMode(e)' in ui

with tempfile.TemporaryDirectory() as tmp:
    for folder in ('ampr-053','ampr-network-runtime','ampr-network-runtime-050',
                   'ampr-network-runtime-051','ampr-network-runtime-054'):
        rt = root / folder / 'crates/ampr-sys/src/rt'
        b = (rt/'banana_network/mod.rs').read_text()
        z = (rt/'pack/zstd.rs').read_text()
        v = (rt/'pack/virtual_read.rs').read_text()
        assert 'dual.map' not in b and 'load_fixed_map' not in b
        assert 'fixed_bytes' not in z and 'mount.fixed' not in z
        assert 'cfg.mode==3' in b and 'cfg.mode==2' in b
        assert 'src:if net {1} else {0}' in b and 'fixed==Some(0)' in b
        assert 'task.chunk_index, error_out' in v
        assert '.take(if fixed.is_some() { 0 } else { usize::MAX })' in v
        start = v.index('fn fixed_owner(')
        code = v[start:v.index('\n}',start)+2] + """
fn main() {
    for chunk in (0..8_388_608u32).rev().chain([3,0,3,7,2,u32::MAX]) {
        assert_eq!(fixed_owner(false,chunk), None);
        let owner = fixed_owner(true,chunk).unwrap();
        assert_eq!(owner, if chunk % 2 == 0 {2} else {0});
    }
}
"""
        exe = Path(tmp)/'ownercheck'
        subprocess.run(['rustc','--edition=2021','-','-o',str(exe)],input=code,text=True,check=True)
        subprocess.run([str(exe)],check=True)
        print(folder,'Forge owner rule PASS')
