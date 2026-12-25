#!/usr/bin/env python3
"""Linux GTK GUI smoke test; requires Xvfb, libXtst, Python and compiled desktop binary."""
import ctypes as C, ctypes.util, json, os, pathlib, socket, struct, subprocess, tempfile, time
P=pathlib.Path
BIN=os.environ.get('MONKEY_GUI_BIN','/tmp/monkey-network-desktop')
def wait(pred):
 for _ in range(100):
  if pred():return
  time.sleep(.05)
 raise AssertionError('timeout')
def listen(p):
 try:
  with socket.create_connection(('127.0.0.1',p),timeout=.2):return True
 except OSError:return False
def freeport():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
with tempfile.TemporaryDirectory() as t:
 base=P(t); game=base/'library/Game';(game/'sce_sys').mkdir(parents=True)
 (game/'eboot.bin').write_bytes(b'boot');(game/'sce_sys/param.json').write_text('{}');(game/'ampr_zstd.index').write_bytes(b'AMPRZPK1');(game/'ampr_zstd-000.pak').write_bytes(b'testdata')
 port=freeport();cfg=base/'config.json';cfg.write_text(json.dumps(dict(roots=[dict(path=str(game.parent),alias='')],bind='127.0.0.1',port=port,allowed=['127.0.0.1'],cache_mib=128,prefetch_mib=8,adaptive=True,connections=4,depth=5,memory_guard=True,reserve_mib=512)))
 # GTK smoke requires a 1280x900 Xvfb screen, default GTK theme, no WM.
 env=dict(os.environ,DISPLAY=os.environ.get('MONKEY_TEST_DISPLAY',':92'))
 app=subprocess.Popen([BIN,'--config',str(cfg),'--autostart'],env=env)
 try:
  wait(lambda:listen(port));time.sleep(1)
  with socket.create_connection(('127.0.0.1',port),timeout=3) as s:
   f=s.makefile('rb');p=b'Game/ampr_zstd-000.pak';s.sendall(struct.pack('!4sIIQII',b'BNP2',3,1,0,len(p),8)+p);h=f.read(24);magic,status,i,size,n=struct.unpack('!4sIIQI',h);assert (magic,status,size,f.read(n))==(b'BNP2',0,8,b'testdata');f.close()
  print('PASS native GTK real BNP2 read')
  assert not listen(18774),'unexpected HTTP listener (test requires port 18774 unused)';print('PASS no HTTP dashboard')
  x=C.CDLL(ctypes.util.find_library('X11'));xt=C.CDLL(ctypes.util.find_library('Xtst'));x.XOpenDisplay.argtypes=[C.c_char_p];x.XOpenDisplay.restype=C.c_void_p;x.XFlush.argtypes=[C.c_void_p];x.XCloseDisplay.argtypes=[C.c_void_p];xt.XTestFakeMotionEvent.argtypes=[C.c_void_p,C.c_int,C.c_int,C.c_int,C.c_ulong];xt.XTestFakeButtonEvent.argtypes=[C.c_void_p,C.c_uint,C.c_int,C.c_ulong];d=x.XOpenDisplay(env['DISPLAY'].encode());assert d
  def click(px,py):
   xt.XTestFakeMotionEvent(d,0,px,py,0);xt.XTestFakeButtonEvent(d,1,1,0);xt.XTestFakeButtonEvent(d,1,0,0);x.XFlush(d);time.sleep(.4)
  click(232,538);wait(lambda:not listen(port));print('PASS native Stop button')
  click(165,538);wait(lambda:listen(port));print('PASS native Start button and saved configuration')
  click(403,538);print('PASS native Clear RAM button invoked')
  click(232,538);wait(lambda:not listen(port));click(486,538);assert app.wait(timeout=5)==0;print('PASS native Exit button')
  x.XCloseDisplay(d)
 finally:
  if app.poll() is None:app.terminate();app.wait(timeout=5)
