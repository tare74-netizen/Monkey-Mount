"""RC2 DOM/request simulation and source wiring; no physical PS5 test."""
from pathlib import Path
import re, subprocess, shutil, unittest
ROOT=Path(__file__).resolve().parents[1]
SRC=ROOT/'vendor/kraken-runtime/src'
class SourceGuardRC2(unittest.TestCase):
 def setUp(self):
  self.ui=(SRC/'ui.html').read_text();self.web=(SRC/'web.rs').read_text()
 def test_single_version_source(self):
  self.assertEqual((SRC/'monkey_version.txt').read_text(),'4.4-sourceguard-rc3.1.1')
  self.assertIn('include_str!("monkey_version.txt")',self.web)
  self.assertEqual(self.web.count('"monkey_version": MONKEY_VERSION'),2)
  self.assertIn('option_env!("MONKEY_BUILD_ID")',self.web)
  self.assertIn('.replace("__MONKEY_VERSION__", MONKEY_VERSION)',self.web)
  self.assertIn('id="monkey-version"',self.ui)
  self.assertNotIn('Monkey Mount v3.9',self.ui)
  self.assertIn('web::MONKEY_VERSION',(SRC/'lib.rs').read_text())
  self.assertIn('MONKEY_VERSION="$(cat', (ROOT/'scripts/build_network_in_docker.sh').read_text())
 def test_settings_typography_rc311(self):
  self.assertIn("#kraken-engine-settings textarea{font:12px/1.5",self.ui)
  self.assertIn("#kraken-engine-settings .scan-path-field{grid-column:1/-1}",self.ui)
  self.assertIn("roots.classList.add('scan-path-field')",self.ui)
  self.assertIn("#kraken-engine-settings .scan-root-actions input{min-width:0;",self.ui)
  direct=(SRC/'kraken_settings.html').read_text()
  self.assertIn("#settings .row .lbl{font-size:14px;",direct)
  self.assertIn("#settings .row textarea{font-size:13px;",direct)
 def test_pause_reason_matches_original_policy(self):
  body=self.web.split('fn pause_reasons(&self)',1)[1].split('/// Manual Stop',1)[0]
  for token in ['activity_monitor_ready','self.running.lock()','native_sleeping()','native_snd0_held()']:
   self.assertIn(token,body)
  self.assertEqual(self.web.count('"pause_reasons": state.pause_reasons()'),2)
  self.assertIn('Changes paused: ',self.ui)
 def test_network_home_management_always_visible(self):
  self.assertIn('id="bn-home-management"',self.ui);self.assertIn('id="bn-home-title"',self.ui)
  self.assertEqual(self.ui.count("bnButton('SourceGuard / Manage Home'"),2)
  self.assertIn('for(const g of [...bnInstalledGames,...bnGames])',self.ui)
  self.assertIn('bnInstalledGames=data.games||[]',self.ui)
  self.assertNotIn('setInterval(monkeyRefreshStatus,4000)',self.ui)
  self.assertIn('explicit Home status request only',self.ui)
  self.assertIn('Last selected · ',self.ui)
 def test_real_js_sourceguard_render_request_stability(self):
  if not shutil.which('node'):self.skipTest('Node required')
  f=self.ui[self.ui.index('let sgRefreshToken=0;'):self.ui.index('const sgHelp=')]
  js=r'''
const assert=require('node:assert/strict');let ui={busy:false},bnBusy=false,krakenState={},calls=[],pending=[];const document={activeElement:null};
function node(tag,cls,txt){return {tag,cls:cls||'',textContent:txt===undefined?'':String(txt),children:[],dataset:{},isConnected:true,open:false,replaces:0,handlers:{},append(...a){this.children.push(...a)},replaceChildren(...a){this.replaces++;this.children=a},querySelector(q){return q==='h3'?this.children.find(x=>x.tag==='h3')||null:null},querySelectorAll(q){return this.children.flatMap(x=>[...(x.tag===q?[x]:[]),...x.querySelectorAll(q)])},contains(n){return !!n&&(n===this||this.children.some(c=>c.contains(n)))},addEventListener(k,f){this.handlers[k]=f},focus(){document.activeElement=this}}}
function button(text,kind,fn){const n=node('button',kind,text);n.fn=fn;return n}
const validKrakenTitle=id=>/^PPSA[0-9]{5}$/.test(id);const krakenRequest=(method,path)=>{calls.push(path);return new Promise((resolve,reject)=>pending.push({resolve,reject}))};
function flatten(n){return n.textContent+' '+n.children.map(flatten).join(' ')}
const data={owner:'local',title_id:'PPSA12345',local_available:1,home_visible:true,running:false,local:[{drive:'/data',format:'PKG/FPKG',version:'01.00',path:'/data/demo.pkg',available:true,mount_verified:true,saved_profile:{ampr:'0.5.1',fakelib:'on',playgo:'on',force_playgo:true},prepared_cache_settings:{ampr:{pinned:'0.5.1',sha256:'SECRET_RAW_HASH'},emus:{playgo_off:false},monkey_force_playgo:true}}],active_local:'/data/demo.pkg',network_candidates:{known:false}};
'''+f+r'''
(async()=>{const p=node('div');let a=sgRender(p,'PPSA12345');assert.equal(p.replaces,1);pending.shift().resolve(data);await a;assert.equal(p.replaces,2);assert.match(flatten(p),/Prepared cache: AMPR pin 0.5.1/);assert.doesNotMatch(flatten(p),/SECRET_RAW_HASH/);
const before=p.children;let b=sgRender(p,'PPSA12345');assert.equal(p.children,before);await sgRender(p,'PPSA12345');assert.equal(calls.length,2);pending.shift().resolve(data);await b;assert.equal(p.replaces,2);assert.equal(p.children,before);
let c=sgRender(p,'PPSA12345');let d=sgRender(p,'PPSA54321');let old=pending.shift(),fresh=pending.shift();fresh.resolve({...data,title_id:'PPSA54321',owner:'not_visible',home_visible:false,local:[],local_available:0});await d;const latest=p.children;old.resolve(data);await c;assert.equal(p.children,latest);assert.match(flatten(p),/Home: Not visible/);
let e=sgRender(p,'PPSA54321');pending.shift().reject(new Error('offline'));await e;assert.match(flatten(p),/SourceGuard status unavailable: offline/);const count=p.replaces;let z=sgRender(p,'PPSA54321');pending.shift().reject(new Error('offline'));await z;assert.equal(p.replaces,count);
krakenState={paused:true,pause_reasons:['title_running']};let q=sgRender(p,'PPSA54321');pending.shift().resolve({...data,title_id:'PPSA54321',owner:'not_visible',home_visible:false,local:[],local_available:0});await q;assert.match(flatten(p),/Changes paused: A title is running/);console.log('SG RC2 render simulation OK');})().catch(e=>{console.error(e);process.exitCode=1});'''
  subprocess.run(['node','-e',js],check=True)
 def test_network_selector_uses_both_lists_and_keeps_selection(self):
  if not shutil.which('node'):self.skipTest('Node required')
  f=self.ui[self.ui.index('function bnHomeOptions(){'):self.ui.index('function bnStatus(v)')]
  js=r"""const assert=require('node:assert/strict');let bnSelected=null,bnInstalledGames=[{title_id:'PPSA12345',title_name:'Installed title'}],bnGames=[{title_id:'PPSA12345',name:'Duplicate'},{title_id:'PPSA54321',name:'Catalog title'}],ui={view:'drive'},calls=[];function node(tag,cls,txt){return {tag,textContent:txt,value:'',dataset:{},children:[],append(x){this.children.push(x)},after(x){this.nextSibling=x},replaceChildren(...a){this.children=a},scrollIntoView(){}}};function button(text,kind,fn){const n=node('button',kind,text);n.fn=fn;return n}const elements={'bn-home-title':node('select'),'bn-home-sourceguard':node('div'),'bn-home-management':node('div')},$=id=>elements[id];const validKrakenTitle=id=>/^PPSA[0-9]{5}$/.test(id),sgPanelHeld=()=>false,sgRender=async(p,id,path,force)=>{calls.push(id);p.dataset.sgKey=JSON.stringify([id,path??null])};"""+f+r"""bnHomeOptions();assert.equal(bnSelected,'PPSA12345');assert.equal($('bn-home-title').children.length,2);assert.equal(calls.length,0);assert.equal($('bn-home-title').nextSibling.textContent,'Check selected Home status');$('bn-home-title').nextSibling.fn();assert.equal(calls.at(-1),'PPSA12345');bnFocusHome('PPSA54321',false);assert.equal(calls.at(-1),'PPSA54321');bnGames=[];bnInstalledGames=[];bnHomeOptions();assert.equal(bnSelected,'PPSA54321');assert.equal($('bn-home-title').children.length,1);assert.match($('bn-home-title').children[0].textContent,/Last selected/);console.log('Network selector simulation OK');"""
  subprocess.run(['node','-e',js],check=True)
 def test_ui_preview_and_actual_script_identical(self):
  self.assertEqual((SRC/'ui.html').read_bytes(),(ROOT/'newui/monkey-kraken-home-uninstall-ready.html').read_bytes())
  js='\n'.join(re.findall(r'<script(?:\s[^>]*)?>(.*?)</script>',self.ui,re.S))
  self.assertEqual(js,(ROOT/'newui/monkey-kraken-home-uninstall-ready.js').read_text())
  if shutil.which('node'):subprocess.run(['node','--check',str(ROOT/'newui/monkey-kraken-home-uninstall-ready.js')],check=True)
 def test_rc3_shared_sources_and_connection(self):
  self.assertIn("void bnRun(rc3Connect)",self.ui)
  self.assertNotIn("setInterval(monkeyRefreshStatus,4000)",self.ui)
  if not shutil.which('node'):self.skipTest('Node required')
  f=self.ui[self.ui.index('function rc3NetKey'):self.ui.index('function rc3Groups')]
  js="const assert=require('node:assert/strict');const validKrakenTitle=id=>/^(PPSA|CUSA)[0-9]{5}$/.test(id);"+f+"""
const rows=rc3GroupSources([{title_hint:'PPSA12345',source:'/data/a.pkg'},{title_hint:'PPSA12345',source:'/mnt/usb0/a'}],[{title_id:'PPSA12345',path:'a'}],[{title_id:'PPSA12345',remote_root:'a',host:'server',port:18773},{title_id:'PPSA12345',remote_root:'a',host:'other',port:18773}],{host:'server',port:18773});
assert.equal(rows.length,1);assert.equal(rows[0].sources.length,4);
assert.equal(rc3GroupSources([{source:'/data/unknown'},{source:'/mnt/usb0/unknown'}],[],[],{}).length,2);
"""
  subprocess.run(['node','-e',js],check=True)
if __name__=='__main__':unittest.main()
