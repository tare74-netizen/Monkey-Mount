#!/usr/bin/env python3
"""Restore six hash-pinned local build inputs from the maintainer's existing archive."""
import hashlib,json,sys,zipfile
from pathlib import Path
root=Path(__file__).resolve().parent
if len(sys.argv)!=2: raise SystemExit('Usage: python3 restore-local-inputs.py ORIGINAL_RC2_ALL.zip')
a=Path(sys.argv[1]); spec=json.loads((root/'licenses/BUNDLED-INPUTS.json').read_text())
if hashlib.sha256(a.read_bytes()).hexdigest()!=spec['original_archive_sha256']: raise SystemExit('Original archive SHA-256 mismatch; nothing restored')
with zipfile.ZipFile(a) as z:
    data=[]
    for item in spec['files']:
        b=z.read(item['path']); p=root/item['path']
        if hashlib.sha256(b).hexdigest()!=item['sha256']: raise SystemExit('Input mismatch: '+item['path'])
        if p.exists() and p.read_bytes()!=b: raise SystemExit('Existing different input: '+str(p))
        data.append((p,b))
    for p,b in data:
        p.parent.mkdir(parents=True,exist_ok=True); p.write_bytes(b); print('Verified:',p.relative_to(root))
