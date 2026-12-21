#!/usr/bin/env python3
"""Check all five direct readers before building RC49.1 from rc6/."""
from pathlib import Path
import subprocess

def check(ok, msg):
    if not ok:
        raise SystemExit(msg)

def blob(data):
    return subprocess.check_output(['git', 'hash-object', '--stdin'], input=data).decode().strip()

src = Path('vendor/kraken-runtime/src')
launch = (src / 'network_launch.rs').read_text()
ui = (src / 'ui.html').read_text()
check('workers,0]' in launch and 'banana-replicas.bin' not in launch, 'Unexpected BNET layout')
check('prepare_local_replicas' not in launch and 'usb_candidates' not in launch, 'Replica preparation still active')
check('Single LAN' in ui and all(x not in ui for x in ('r49on', 'Dual Fixed', 'Dual Dynamic', 'DUAL FOUND')), 'Unexpected UI')
for i, folder in enumerate(["ampr-network-runtime-050","ampr-network-runtime-051","ampr-network-runtime","ampr-053","ampr-network-runtime-054"]):
    rt = Path(folder) / 'crates/ampr-sys/src/rt'
    net = rt / 'banana_network'
    version = f'0.5.{i}'
    reader = (net / 'mod.rs').read_bytes().replace((version + ' Network').encode(), b'0.5.2 Network')
    check(blob(reader) == '2c1914a34055834bfd0b45472a3eb27ac213ba64', folder + ' differs from RC3.1.1')
    check(blob((net / 'conn.rs').read_bytes()) == '9a2634f06a118df9919fcdbc337b0106c725ef71', folder + ' transport mismatch')
    check('banana_network::read_zstd(' in (rt / 'pack/window_aio.rs').read_text(), folder + ' indirect window')
    check(not (net / 'lanes.rs').exists() and not (net / 'meter.rs').exists(), folder + ' stale modules')
    check(f'Some("{version}") => "{version}"' in launch and f'"{version}" => SPRX_05{i}' in launch, folder + ' selection')
    print('Direct reader OK', version)
