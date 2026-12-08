#!/usr/bin/env python3
"""Private RC2 review: verify or retrieve the six exact inherited build inputs."""
import argparse
import hashlib
import json
from pathlib import Path
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[1]
PREFIX = 'MonkeyMount-v44-SOURCEGUARD-RC2/vendor/kraken-runtime/vendor/'
KRAKEN = 'https://raw.githubusercontent.com/quer3q/kraken-mount/387e665f6372e1a11ae834c52e6f77ce99b2012b/vendor/'
FORGE = 'https://raw.githubusercontent.com/quer3q/ps5-dump-forge/1ad9c12215e0e11036b4b72cd21f7e2e6c5ca806/vendor/'
INPUTS = {
    'ampr-emu-ng/libSceAmpr.sprx': (KRAKEN + 'ampr-emu-ng/libSceAmpr.sprx', 'c20c5d7cb50e797d8850aeaa09a556274b52c65e'),
    'ampr-emu-ng/libSceAmpr-0.5.1.sprx': (FORGE + 'ampr-emu-ng/libSceAmpr.sprx', 'bdfdee97e8a24da1e19bb453dd33af4a647fe897'),
    'pgo_stub/libScePlayGo.sprx': (KRAKEN + 'pgo_stub/libScePlayGo.sprx', '653bf2499d56234d23c077d5e0d8586e416a614f'),
    'dlc_emu/libSceGameUpdate.sprx': (KRAKEN + 'dlc_emu/libSceGameUpdate.sprx', '16c50143f4aec3301ec0de081929142a62f3b687'),
    'dlc_emu/libSceAppContent.sprx': (KRAKEN + 'dlc_emu/libSceAppContent.sprx', 'c20afa5f569abfdb9163badaf1522b41da966728'),
    'dlc_emu/libSceNpEntitlementAccess.sprx': (KRAKEN + 'dlc_emu/libSceNpEntitlementAccess.sprx', '6f354447f1e8508c1c63ae7abd78f47051dfa874'),
}


def verify(data, item, blob):
    if len(data) != item['bytes'] or hashlib.sha256(data).hexdigest() != item['sha256']:
        raise ValueError('Size or SHA-256 mismatch: ' + item['path'])
    header = ('blob %d\0' % len(data)).encode('ascii')
    if hashlib.sha1(header + data).hexdigest() != blob:
        raise ValueError('Upstream Git blob mismatch: ' + item['path'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fetch', action='store_true', help='Retrieve missing files from pinned upstream commits')
    args = parser.parse_args()
    items = json.loads((ROOT / 'licenses/BUNDLED-INPUTS.json').read_text())['files']
    if len(items) != len(INPUTS) or {i['path'] for i in items} != {PREFIX + p for p in INPUTS}:
        raise ValueError('Unexpected RC2 input inventory')
    pending = []
    for item in items:
        path = ROOT / item['path']
        url, blob = INPUTS[item['path'][len(PREFIX):]]
        if path.resolve() != path:
            raise ValueError('Unexpected symbolic link: ' + item['path'])
        if path.exists():
            verify(path.read_bytes(), item, blob)
            print('Verified existing:', item['path'])
        elif args.fetch:
            print('Fetching:', url, flush=True)
            with urlopen(url, timeout=60) as response:
                if not response.geturl().startswith('https://'):
                    raise ValueError('Non-HTTPS redirect')
                data = response.read(item['bytes'] + 1)
            verify(data, item, blob)
            pending.append((path, data))
        else:
            raise FileNotFoundError('Missing input: ' + item['path'] + ' (use --fetch)')
    # No downloaded files are written until all six inputs have passed validation.
    for path, data in pending:
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open('xb') as f:
            f.write(data)
        print('Verified and saved:', path.relative_to(ROOT))
    print('All six exact RC2 inputs verified. Keep these files out of Git.')


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, KeyError) as error:
        raise SystemExit(str(error)) from error
