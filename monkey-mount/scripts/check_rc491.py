#!/usr/bin/env python3
"""Check all five LAN+USB1+USB2 FREE readers before building RC49.1."""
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
check('workers,0]' in launch and 'flags | 0x40' in launch and 'banana-replicas.bin' in launch, 'Split BNET layout')
check('Single LAN' in ui and 'Dual ON' in ui and 'r49on' not in ui, 'Unexpected UI')
for i, folder in enumerate(["ampr-network-runtime-050","ampr-network-runtime-051","ampr-network-runtime","ampr-053","ampr-network-runtime-054"]):
    rt = Path(folder) / 'crates/ampr-sys/src/rt'
    net = rt / 'banana_network'
    version = f'0.5.{i}'
    reader = (net / 'mod.rs').read_bytes().replace((version + ' Network').encode(), b'0.5.2 Network')
    check(b'fn read_dual(' in reader and b'fn read_zstd(' in reader and b'BREP0001' in reader, folder+' split')
    check(b'route_read(' not in reader and b'best_local(' not in reader, folder+' unexpected scheduling')
    virtual = (rt / 'pack/virtual_read.rs').read_text()
    check('split_window(split, chunk_index,' in virtual and '&chunk, task.chunk_index, error_out' in virtual, folder+' bad chunk bounds')
    win = (rt / 'pack/window_aio.rs').read_text()
    if 'pipeline.dual_claim = 1;' in win:
        check('PipelineStep::YieldIo' in win, folder+' no Dual Free branch')
    else:
        check('banana_network::read_dual(' in win, folder+' no USB branch')
    check(blob((net / 'conn.rs').read_bytes()) == '9a2634f06a118df9919fcdbc337b0106c725ef71', folder + ' transport mismatch')
    check('banana_network::read_zstd(' in (rt / 'pack/window_aio.rs').read_text(), folder + ' indirect window')
    check(not (net / 'lanes.rs').exists() and not (net / 'meter.rs').exists(), folder + ' stale modules')
    check(f'Some("{version}") => "{version}"' in launch and f'"{version}" => SPRX_05{i}' in launch, folder + ' selection')
    fd = (rt / 'pack/fd_read.rs').read_text()
    workers = (rt / 'pack/worker.rs').read_text()
    schedule = (rt / 'pack/schedule.rs').read_text()
    ssd = (net / 'ssd.rs').read_text()
    direct = reader.split(b'fn read_dual(', 1)[1].split(b'\n}', 1)[0]
    check(b'ssd::read(' not in direct and b'read_zstd(' in direct and b'usb_read' not in direct,
          folder+' LAN-only recovery')
    check('fn dual_drain_one_lan(' in fd and 'read_lan_vectored' in fd
          and 'dual_drain_one_ssd(state,' not in workers and 'dual_drain_one_usb' in workers
          and 'fn dual_drain_one_usb(' in fd and 'usb_reader_enabled' in workers,
          folder+' FREE reader workers')
    check('claim_dual_batch_locked' in schedule and 'claim_dual_usb_locked' in schedule
          and 'read_usb_vectored_source' in fd and 'banana-replicas-2.bin' in launch
          and b'banana-replicas-2.bin' in reader and b'c.ssd=false; c.telemetry=0;' in reader
          and 'ensure_ssd_copy_worker' not in workers and 'ampr_ssd_copy' not in workers
          and b'fn usb_filler_requested() -> bool { false }' in reader,
          folder+' independent verified USB sources; no SSD worker')
    check(b'ROUTES.take(' not in reader and b'banana-dual.stats' in reader
          and 'FREE_WINDOW_BYTES as u64' in virtual and '(count, split)' in virtual
          and 'fit_windows(room, requested, goal.min(AMPR_EMU_PACK_PIPELINE_SLOTS), window)' in workers
          and 'free32_claim_all_window_limits' in schedule, folder+' FREE shared pool logic')
    check('dual-meter' in ui and 'dual_meter(tid)' in (src/'web.rs').read_text(), 'meter wiring')
    print('Dual reader OK', version)
