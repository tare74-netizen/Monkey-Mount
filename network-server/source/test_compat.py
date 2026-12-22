#!/usr/bin/env python3
"""Exercise the real Linux binary over TCP; compare to the unmodified RC2 Python server."""
import json, os, pathlib, random, re, socket, struct, subprocess, sys, tempfile, time, urllib.request, urllib.error, unittest
P=pathlib.Path
BASE=P(__file__).parent
BIN=os.environ.get('MONKEY_BIN','/tmp/monkey-native')
REQ=struct.Struct('!4sIIQII'); RES=struct.Struct('!4sIIQI')
def port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
def exact(s,n):
 b=bytearray()
 while len(b)<n:
  x=s.recv(n-len(b))
  if not x:raise EOFError()
  b.extend(x)
 return bytes(b)
def ask(s,op,path='',off=0,n=0):
 b=path.encode();s.sendall(REQ.pack(b'BNP2',op,123,off,len(b),n)+b);magic,status,rid,size,count=RES.unpack(exact(s,24));assert (magic,rid)==(b'BNP2',123);return status,size,exact(s,count)
def connect(p):return socket.create_connection(('127.0.0.1',p),timeout=10)
def wait(p):
 for _ in range(100):
  try:
   with connect(p):return
  except OSError:time.sleep(.05)
 raise RuntimeError('server did not start')
class Compat(unittest.TestCase):
 def setUp(self):
  self.tmp=tempfile.TemporaryDirectory();self.base=P(self.tmp.name);self.root=self.base/'library';self.game=self.root/'Sample Homebrew Title'/'ZSTD-MAX22';(self.game/'sce_sys').mkdir(parents=True);self.prefix=self.game.relative_to(self.root).as_posix()+'/'
  (self.game/'eboot.bin').write_bytes(b'boot');(self.game/'sce_sys/param.json').write_text('{"titleId":"PPSA12345"}');(self.game/'ampr_zstd.index').write_bytes(b'AMPRZPK1'+bytes(120));self.data=random.Random(42).randbytes(6*1024*1024+53);(self.game/'ampr_zstd-000.pak').write_bytes(self.data)
  with (self.game/'ampr_zstd-001.pak').open('wb') as f:f.seek((5<<30)+9);f.write(b'BIG')
  (self.root/'Saves').mkdir();(self.root/'Saves/secret').write_bytes(b'secret');(self.game/'saves').mkdir();(self.game/'saves/secret').write_bytes(b'secret');(self.game/'escape').symlink_to(self.root/'Saves/secret');(self.root/'linked').symlink_to(self.game,target_is_directory=True)
  self.p,self.u,self.py=port(),port(),port();self.conf=self.base/'config.json';self.cfg=dict(roots=[dict(path=str(self.root),alias='')],bind='127.0.0.1',port=self.p,allowed=['127.0.0.1'],cache_mib=8,prefetch_mib=2,adaptive=True,connections=4,depth=5,memory_guard=False,reserve_mib=512);self.conf.write_text(json.dumps(self.cfg));self.procs=[];self.start([BIN,'--config',str(self.conf),'--ui-port',str(self.u)],self.p);self.start([sys.executable,str(BASE/'reference/library_server.py'),'--root',str(self.root),'--bind','127.0.0.1','--port',str(self.py),'--allow','127.0.0.1','--cache-mib','8','--prefetch-mib','2'],self.py)
 def start(self,args,p):
  proc=subprocess.Popen(args,env=dict(os.environ,MONKEY_LEARNING='active',MONKEY_LEARNING_DIR=str(self.base/'learning')),stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL);self.procs.append(proc);wait(p);return proc
 def tearDown(self):
  for p in self.procs:p.terminate()
  for p in self.procs:p.wait(timeout=10)
  self.tmp.cleanup()
 def test_mirror_advice(self):
  with connect(self.p) as a:
   path=self.prefix+'ampr_zstd-000.pak';hint=1<<63
   expected=(0,len(self.data),self.data[64:192])
   self.assertEqual(ask(a,5,path,64,128),expected)
   self.assertEqual(ask(a,5,path,64,128),(0,len(self.data)|hint,expected[2]))
   self.assertEqual(ask(a,3,path,64,128),expected)
   for p,off,n in [(path,len(self.data)-4,128),(path,0,262145),(path,len(self.data)+1,128),(self.prefix+'eboot.bin',0,4)]:
    ordinary=ask(a,3,p,off,n)
    for _ in range(2):self.assertEqual(ask(a,5,p,off,n),ordinary)
   stats=json.loads(ask(a,4)[2])
   self.assertTrue(stats['mirror_active']);self.assertEqual(stats['mirror_hints'],1)
 def test_wire_and_cache(self):
  with connect(self.p) as a, connect(self.py) as b:
   ga,gb=[json.loads(ask(x,1)[2]) for x in (a,b)];self.assertEqual(sorted(ga,key=lambda x:x['path']),sorted(gb,key=lambda x:x['path']));self.assertEqual(len(ga),5)
   p=self.prefix+'ampr_zstd-000.pak';large=self.prefix+'ampr_zstd-001.pak'
   for op,path,off,n in [(2,p,0,0),(3,p,0,1),(3,p,250000,750000),(3,p,1000000,1048576),(3,p,2048576,1048576),(3,p,0,4194304),(3,p,len(self.data)-10,100),(3,p,len(self.data),100),(3,p,len(self.data)+1,1),(3,large,(5<<30)+9,3),(3,large,(5<<30)+8,100),(3,large,1<<32,4096),(99,'',0,0)]:self.assertEqual(ask(a,op,path,off,n),ask(b,op,path,off,n),(op,path,off,n))
   for p in ['Saves/secret',self.prefix+'escape',self.prefix+'saves/secret','../secret','linked/eboot.bin',self.prefix+'../eboot.bin','C:/secret']:
    self.assertNotEqual(ask(a,3,p,0,1)[0],0)
   s=json.loads(ask(a,4)[2]);self.assertGreater(s['hits'],0);self.assertGreater(s['misses'],0);self.assertLessEqual(s['cache_bytes'],s['budget_bytes']);self.assertGreater(s['network_bytes'],0);self.assertGreater(s['disk_bytes'],0)
   p=self.prefix+'eboot.bin';(self.game/'eboot.bin').write_bytes(b'BOOT');self.assertNotEqual(ask(a,3,p,0,4)[0],0);self.assertEqual(ask(a,1)[0],0);self.assertEqual(ask(a,3,p,0,4),(0,4,b'BOOT'))
   # Replacing a catalogued file with a symlink after the scan must never expose target.
   (self.game/'eboot.bin').unlink();(self.game/'eboot.bin').symlink_to(self.root/'Saves/secret');self.assertNotEqual(ask(a,3,p,0,4)[0],0)
 def test_dashboard_and_multi_root(self):
  url=f'http://127.0.0.1:{self.u}';html=urllib.request.urlopen(url).read().decode();token=re.search("const token='([0-9a-f]+)'",html).group(1)
  def api(path,obj,auth=True):
   r=urllib.request.Request(url+path,json.dumps(obj).encode(),headers={'X-Monkey-Token':token if auth else ''});return json.load(urllib.request.urlopen(r))
  with self.assertRaises(urllib.error.HTTPError) as e:api('/api/settings',self.cfg,False)
  self.assertEqual(e.exception.code,403)
  req=urllib.request.Request(url+'/api/folders?path='+str(self.root),headers={'X-Monkey-Token':token});self.assertIn(str(self.game.parent),json.load(urllib.request.urlopen(req))['dirs'])
  r2=self.base/'other';g=r2/'Game';(g/'sce_sys').mkdir(parents=True);(g/'eboot.bin').write_bytes(b'boot2');(g/'ampr_zstd.index').write_bytes(b'AMPRZPK1');(g/'sce_sys/param.json').write_text('{}');self.cfg['roots'].append({'path':str(r2),'alias':'SSD2'});self.cfg['cache_mib']=16
  self.assertTrue(api('/api/settings',self.cfg)['restart_required']);state=json.load(urllib.request.urlopen(url+'/api/state'));self.assertEqual(state['running']['cache_mib'],16);self.assertEqual(state['settings']['cache_mib'],16);self.assertEqual(json.loads(self.conf.read_text()),self.cfg)
  old=self.procs.pop(0);old.terminate();old.wait(timeout=5);self.start([BIN,'--config',str(self.conf),'--ui-port',str(self.u)],self.p)
  with connect(self.p) as s:
   rows=json.loads(ask(s,1)[2]);paths={r['path'] for r in rows};self.assertIn(self.prefix+'eboot.bin',paths);self.assertIn('SSD2/Game/eboot.bin',paths);self.assertEqual(ask(s,3,'SSD2/Game/eboot.bin',0,9),(0,5,b'boot2'));self.assertEqual(json.loads(ask(s,4)[2])['budget_bytes'],16<<20)
 def test_live_performance_and_clear(self):
  url=f'http://127.0.0.1:{self.u}';html=urllib.request.urlopen(url).read().decode();token=re.search("const token='([0-9a-f]+)'",html).group(1)
  def api(path,obj):
   return json.load(urllib.request.urlopen(urllib.request.Request(url+path,json.dumps(obj).encode(),headers={'X-Monkey-Token':token})))
  p=self.prefix+'ampr_zstd-000.pak'
  with connect(self.p) as a:
   self.assertEqual(ask(a,3,p,0,4194304)[2],self.data[:4194304]);self.assertGreater(json.loads(ask(a,4)[2])['cache_bytes'],0)
   self.cfg['cache_mib']=1;self.cfg['prefetch_mib']=0
   self.assertFalse(api('/api/settings',self.cfg)['restart_required']);st=json.loads(ask(a,4)[2]);self.assertEqual(st['budget_bytes'],1<<20);self.assertLessEqual(st['cache_bytes'],1<<20)
   self.assertGreater(api('/api/clear-cache',{})['cleared_bytes'],0);self.assertEqual(json.loads(ask(a,4)[2])['cache_bytes'],0)
   self.assertEqual(ask(a,3,p,0,100)[2],self.data[:100]);self.cfg['cache_mib']=0;api('/api/settings',self.cfg);self.assertEqual(ask(a,3,p,0,100)[2],self.data[:100]);self.assertEqual(json.loads(ask(a,4)[2])['cache_bytes'],0)
 def test_memory_guard_live(self):
  url=f'http://127.0.0.1:{self.u}';token=re.search("const token='([0-9a-f]+)'",urllib.request.urlopen(url).read().decode()).group(1)
  self.cfg.update(memory_guard=True,cache_mib=65536,reserve_mib=512)
  req=urllib.request.Request(url+'/api/settings',json.dumps(self.cfg).encode(),headers={'X-Monkey-Token':token});self.assertFalse(json.load(urllib.request.urlopen(req))['restart_required'])
  with connect(self.p) as a:
   st=json.loads(ask(a,4)[2]);self.assertTrue(st['memory_guard']);self.assertTrue(st['memory_known']);self.assertGreater(st['memory_total'],0);self.assertLessEqual(st['budget_bytes'],min(st['configured_cache_bytes'],st['memory_available']));self.assertEqual(ask(a,3,self.prefix+'eboot.bin',0,4),(0,4,b'boot'))
 def test_connections_and_allowlist(self):
  clients=[connect(self.p) for _ in range(4)]
  try:
   for c in clients:self.assertEqual(ask(c,4)[0],0)
   with connect(self.p) as extra:
    with self.assertRaises((EOFError,ConnectionError,OSError)):ask(extra,4)
  finally:
   for c in clients:c.close()
  old=self.procs.pop(0);old.terminate();old.wait(timeout=5);self.cfg['allowed']=['127.0.0.2'];self.conf.write_text(json.dumps(self.cfg));self.start([BIN,'--config',str(self.conf),'--ui-port',str(self.u)],self.p)
  with connect(self.p) as c:
   with self.assertRaises((EOFError,ConnectionError,OSError)):ask(c,4)
if __name__=='__main__':unittest.main(verbosity=2)
