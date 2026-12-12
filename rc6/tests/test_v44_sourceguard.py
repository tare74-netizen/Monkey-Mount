"""Static source wiring checks. These do not replace a PS5 runtime test."""
from pathlib import Path
import unittest, shutil, subprocess
ROOT=Path(__file__).resolve().parents[1]
SRC=ROOT/'vendor/kraken-runtime/src'
class SourceGuardPreview(unittest.TestCase):
    def setUp(self):
        self.guard=(SRC/'source_guard.rs').read_text();self.web=(SRC/'web.rs').read_text();self.ui=(SRC/'ui.html').read_text();self.lib=(SRC/'lib.rs').read_text()
    def test_select_requires_absent_home_and_explicit_confirmation(self):
        f=self.guard.split('pub(crate) fn choose_local',1)[1].split('pub(crate) fn storage_inspect',1)[0]
        for required in ['state.work.try_lock()', 'state.mutation_hold()', 'physical_install_guard_tid(tid)?','network_home_present(tid)?','v["confirm"]','disarm_home(tid)','registration_source_guard(state,&src)?']:
            self.assertIn(required,f)
        for forbidden in ['remove_file(', 'remove_dir', 'home_uninstall_native(', 'register::register(', 'register::mount(']:self.assertNotIn(forbidden,f)
    def test_pin_no_fallback_and_stale_request_guard(self):
        self.assertIn('source_guard::apply_preferences(&mut r)',self.lib)
        self.assertIn('r.duplicates.extend(candidates)',self.guard)
        self.assertIn('preference unreadable',self.guard)
        self.assertGreaterEqual(self.web.count('source_guard::check_selected(&src)'),3)
    def test_shared_source_status_and_catalog(self):
        for name in ['source-guard/','storage-inspect/','select-local-source']:self.assertIn(name,self.web);self.assertIn(name,self.ui)
        self.assertIn('remember_catalog(&cfg,&value)',self.web)
        self.assertIn('invalidate_catalog()',self.web)
        self.assertIn('"live_verified":false',self.guard)
        self.assertIn('SourceGuard / Manage Home',self.ui)
    def test_inspector_read_only(self):
        f=self.guard.split('pub(crate) fn storage_inspect',1)[1].split('pub(crate) fn check_selected',1)[0]
        for forbidden in ['remove_file(', 'remove_dir', 'unmount(', 'write(', 'home_uninstall_native(']:self.assertNotIn(forbidden,f)
        for required in ['symlink_metadata','meta.dev()!=m.dev()','100_000','allocated_bytes_estimate','read_only','possible_unregistered_physical_content']:self.assertIn(required,f)
    def test_network_removal_disarms_local_before_releasing_owner(self):
        f=self.web.split('fn network_uninstall(',1)[1]
        self.assertLess(f.index('disarm_home(tid)'),f.index('finish_uninstall(tid)'))
    def test_ui_preview_and_syntax(self):
        self.assertEqual((SRC/'ui.html').read_bytes(),(ROOT/'newui/monkey-kraken-home-uninstall-ready.html').read_bytes())
        self.assertIn('Force PlayGo Fix',self.ui);self.assertIn('Copy public diagnostic',self.ui)
        if shutil.which('node'):subprocess.run(['node','--check',str(ROOT/'newui/monkey-kraken-home-uninstall-ready.js')],check=True)
