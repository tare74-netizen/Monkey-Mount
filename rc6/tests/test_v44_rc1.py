"""RC1 source wiring + real JS switch request tests; not a PS5 runtime test."""
from pathlib import Path
import unittest, subprocess, shutil
ROOT=Path(__file__).resolve().parents[1]
SRC=ROOT/'vendor/kraken-runtime/src'
class SourceGuardRC1(unittest.TestCase):
 def setUp(self):
  self.web=(SRC/'web.rs').read_text();self.guard=(SRC/'source_guard.rs').read_text();self.policy=(SRC/'monkey_policy.rs').read_text();self.ui=(SRC/'ui.html').read_text();self.network=(SRC/'network_launch.rs').read_text()
 def test_transaction_order(self):
  f=self.web.split('fn switch_source(',1)[1]
  self.assertLess(f.index('state.work.try_lock()'),f.index('physical_install_guard_tid(tid)?'))
  self.assertLess(f.index('inspect_game(&cfg,path)'),f.index('monkey_uninstall_home_locked(state,tid'))
  self.assertLess(f.index('source_preflight'),f.index('source_remove_old_home'))
  self.assertLess(f.index('network_home_present(tid)?||crate::network_launch::owned(tid)'),f.index('select_and_queue_locked(state,src)'))
  self.assertIn('expected_host',f);self.assertIn('expected_port',f);self.assertIn('Selected source version changed',f)
  self.assertIn('preserve_old_cache',f);self.assertNotIn('remove_dir_all(',f);self.assertNotIn('home_uninstall_native(',f)
 def test_local_rollback_only_when_empty(self):
  f=self.web.split('fn switch_source(',1)[1]
  self.assertIn('journal["phase"]=="old_home_removed"',f)
  self.assertIn('!crate::network_launch::owned(tid)&&network_home_present(tid).is_ok_and(|b|!b)',f)
  self.assertIn('rollback_queued',f);self.assertIn('needs_review',f)
  self.assertIn('rollback_verified',self.guard);self.assertIn('report_queue_result',self.guard)
 def test_source_profiles_full_identity_and_common_intent(self):
  self.assertIn('source-profiles',self.policy);self.assertIn('Source profile identity mismatch',self.policy)
  self.assertIn('v["source"].as_str()!=src.path.to_str()',self.policy)
  self.assertIn('source_defaults_v44',self.policy);self.assertIn('Kind::Folder(Packing::Plain)',self.policy)
  self.assertIn('read_source(src).force_playgo',(SRC/'cache.rs').read_text())
  self.assertIn('if v["playgo"]=="off"',self.policy)
  self.assertIn('Home management mode is shared; edit on primary source only',self.web)
 def test_home_deletion_never_deletes_sources(self):
  f=self.guard.split('pub(crate) fn observe_home',1)[1].split('pub(crate) fn report_queue_result',1)[0]
  self.assertIn('!rows&&!visible',f);self.assertIn('disarm_home(tid)',f)
  self.assertNotIn('remove_dir_all',f);self.assertNotIn('home_uninstall_native',f)
  n=self.network.split('pub(crate) fn reconcile_deleted',1)[1]
  self.assertIn('network_home_present(tid).is_ok_and(|present|!present)',n)
  self.assertLess(n.index('disarm_home'),n.index('finish_uninstall'));self.assertNotIn('remove_dir_all',n)
 def test_shared_prepared_profile_evidence(self):
  for key in ['saved_profile','prepared_cache_settings','prepared_profile','observed','switch']:
   self.assertIn(key,self.guard+self.network);self.assertIn(key,self.ui)
  self.assertIn('home_db_rows',self.guard);self.assertIn('read only',self.ui)
 def test_actual_switch_ui_confirmation_and_identity(self):
  if not shutil.which('node'):self.skipTest('node required')
  f=self.ui[self.ui.index('async function sgSwitch('):self.ui.index('function sgNetworkCount')]
  js='''const assert=require('node:assert/strict');let ui={busy:false},bnBusy=false,bnLoaded=false,allowed=false,calls=[],message='';const confirm=()=>allowed;const $=()=>null;const report=()=>{};const action=async(_,fn)=>{message=await fn()};const krakenRequest=async(m,p,b)=>{calls.push({m,p,b});return {message:'Queued, verify Home'}};'''+f+'''
  (async()=>{const v={owner:'network',active_local:null,network:{source:'old',host:'192.0.2.1',port:18773},local:[{path:'/data/demo',version:'1.0'}],network_candidates:{host:'192.0.2.2',port:18773}};await sgSwitch('PPSA12345',v,'local','/data/demo');assert.equal(calls.length,0);allowed=true;await sgSwitch('PPSA12345',v,'local','/data/demo');assert.equal(calls.length,1);const b=calls[0].b;assert.equal(b.expected_host,'192.0.2.1');assert.equal(b.expected_network,'old');assert.equal(b.version,'1.0');assert.equal(b.confirm,'PPSA12345');assert.equal(message,'Queued, verify Home');bnBusy=true;await sgSwitch('PPSA12345',v,'local','/data/demo');assert.equal(calls.length,1)})().catch(e=>{console.error(e);process.exitCode=1});'''
  subprocess.run(['node','-e',js],check=True)
if __name__=='__main__':unittest.main()
