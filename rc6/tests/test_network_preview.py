"""Exercise the actual BNP2 library server; source checks for the unbuilt PS5 client."""
import json, os, re, socket, struct, subprocess, sys, tempfile, threading, unittest
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'network-server'))
from bnp2 import Server,REQ,RES,exact
from library_server import Library
class Network(unittest.TestCase):
 def test_actual_library_wire(self):
  with tempfile.TemporaryDirectory() as tmp:
   root=Path(tmp); game=root/'Sample Homebrew Title/ZSTD-MAX22';(game/'sce_sys').mkdir(parents=True)
   (game/'eboot.bin').write_bytes(b'boot');(game/'sce_sys/param.json').write_text('{"titleId":"PPSA12345"}')
   (game/'ampr_zstd.index').write_bytes(b'AMPRZPK1'+bytes(120));(game/'ampr_zstd-000.pak').write_bytes(b'12345678')
   with (game/'ampr_zstd-001.pak').open('wb') as f:f.seek((5<<30)+9);f.write(b'BIG')
   (root/'Saves').mkdir();(root/'Saves/secret').write_bytes(b'secret');(game/'saves').mkdir();(game/'saves/secret').write_bytes(b'secret')
   (game/'escape').symlink_to(root/'Saves/secret');(root/'linked').symlink_to(game,target_is_directory=True)
   storage=Library(str(root),8<<20,0,5)
   with Server(('127.0.0.1',0),storage,{'127.0.0.1'}) as srv:
    thread=threading.Thread(target=srv.serve_forever,daemon=True);thread.start()
    try:
     with socket.create_connection(srv.server_address,timeout=5) as conn:
      def ask(op,path='',off=0,n=0):
       p=path.encode();conn.sendall(REQ.pack(b'BNP2',op,123,off,len(p),n)+p);magic,status,rid,size,count=RES.unpack(exact(conn,RES.size));self.assertEqual((magic,rid),(b'BNP2',123));return status,size,exact(conn,count)
      status,_,data=ask(1);self.assertEqual(status,0);rows=json.loads(data);prefix=game.relative_to(root).as_posix()+'/';paths={r['path'] for r in rows}
      self.assertTrue(all(r.get("revision") for r in rows));self.assertEqual(paths,{prefix+x for x in ('eboot.bin','sce_sys/param.json','ampr_zstd.index','ampr_zstd-000.pak','ampr_zstd-001.pak')})
      self.assertEqual(ask(3,prefix+'ampr_zstd-001.pak',(5<<30)+9,3),(0,(5<<30)+12,b'BIG'))
      self.assertEqual(ask(3,prefix+'ampr_zstd-000.pak',1,5),(0,8,b'23456'))
      for p in ['Saves/secret',prefix+'escape',prefix+'saves/secret','../secret','linked/eboot.bin']:
       self.assertNotEqual(ask(3,p,0,1)[0],0)
      self.assertEqual(ask(4)[0],0)
      before={r['path']:r['revision'] for r in rows};(game/'eboot.bin').write_bytes(b'BOOT');_,_,data=ask(1);after={r['path']:r['revision'] for r in json.loads(data)};self.assertNotEqual(before[prefix+'eboot.bin'],after[prefix+'eboot.bin'])
      self.assertNotEqual(ask(99)[0],0)
    finally:srv.shutdown();thread.join();storage.close()
 def test_isolation_contract(self):
  src=ROOT/'vendor/kraken-runtime/src';n=(src/'network.rs').read_text();w=(src/'web.rs').read_text();s=(src/'scan.rs').read_text();ui=(src/'ui.html').read_text()
  self.assertIn('"/data/MonkeyNetwork"',n);self.assertIn('network_cache_path(root)',s);self.assertIn('path.starts_with("/data/MonkeyNetwork")',s)
  self.assertIn('state.work.try_lock()',w);self.assertIn('||state.mutation_hold()',w)
  self.assertIn('Use Install to Home in the full manager',n);self.assertNotIn('crate::register::',n);self.assertNotIn('crate::launch::',n)
  self.assertIn('bnGameSettings(game)',ui);self.assertIn('0.5.1 Network',ui);self.assertIn('Force PlayGo',ui);self.assertIn('"playgo":true',n)
  self.assertIn('flag(v,"logging")',n);self.assertIn('flag(&v,"debug")',n);self.assertIn('op=="logs"',n)
  self.assertIn('rel.to_ascii_lowercase().ends_with(".pak")',n);self.assertIn('create_new(true)',n);self.assertIn('is_source_ampr(rel)',n);self.assertIn('validate_zstd',n);self.assertIn('cache_match',n);self.assertIn('cache_verified',n);self.assertIn('runtime_installed',n);self.assertIn('fakelib/libSceAmpr.sprx',n)
  self.assertNotRegex(n,r'(?<!\d)192\.168\.\d{1,3}\.\d{1,3}(?!\d)');self.assertIn('"host":""',n)
if __name__=='__main__':unittest.main()
