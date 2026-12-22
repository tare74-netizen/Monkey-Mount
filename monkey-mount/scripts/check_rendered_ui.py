#!/usr/bin/env python3
"""Verify the embedded UI is exactly the reviewed, ready-made Banana Drive UI."""
from pathlib import Path
import hashlib, sys
if len(sys.argv)!=3:raise SystemExit('usage: check_rendered_ui.py compiled-ui.html expected-preview.html')
actual,expected=(Path(p).read_bytes() for p in sys.argv[1:])
if actual!=expected:
    print('ERROR: generated UI differs from the packaged inspected version.',file=sys.stderr)
    print('Actual :',hashlib.sha256(actual).hexdigest(),file=sys.stderr)
    print('Preview:',hashlib.sha256(expected).hexdigest(),file=sys.stderr)
    raise SystemExit(2)
print('OWNEDCACHE_BRANDUI_PREVIEW_MATCH',hashlib.sha256(actual).hexdigest())
