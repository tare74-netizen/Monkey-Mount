const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const assert=require('node:assert/strict');
const html=fs.readFileSync(path.join(__dirname,'../ui/index.html'),'utf8');
const start=html.indexOf('function ssdExecutionView(');
const end=html.indexOf('// KABOOM 10H2: existing learning counters.',start);
assert(start>=0&&end>start);
const ctx=vm.createContext({});
vm.runInContext(html.slice(start,end)+'\nglobalThis.view=ssdExecutionView;',ctx);
const state={learning:{ssd_planner:{build_execution:{
 available:true,session:'123',state:'idle',reason:'no_begin_request_observed',
 begin_attempts:0,published_blocks:0,reported_done:0,reported_total:0
}}},ssd_inventory:{desired_map:{available:true,fresh:true,session:'123',missing_blocks:9,copy_candidates:3}},
client_io:{available:true,session:'123',age_ms:10,ssd_gate:'copy_worker_not_ready',ssd:{interval_reads:0}}};
let v=ctx.view(state);
assert.equal(v.gate,'copy worker not ready');
assert.equal(v.attempts,'0');
assert.equal(v.execution,'Idle · no begin request observed');
assert.equal(v.missing,'9 / 3');
assert.equal(v.published,'0');
assert.equal(v.reads,'0');
const e=state.learning.ssd_planner.build_execution;
Object.assign(e,{state:'authorized',reason:'authorized',begin_attempts:1,last_begin:{result:'authorized'},reported_done:1,reported_total:3});
v=ctx.view(state);
assert.equal(v.execution,'Authorized (lease active) · authorized');
assert.equal(v.progress,'1 / 3');
assert.equal(v.authorization,'authorized');
Object.assign(e,{state:'copy_worker_owns_usb',published_blocks:1});
assert.match(ctx.view(state).execution,/Copy worker owns USB/);
Object.assign(e,{state:'idle',last_terminal:{result:'published',blocks:3},published_blocks:3});
state.client_io.ssd.interval_reads=7;
v=ctx.view(state);
assert.equal(v.terminal,'published · 3 blocks');
assert.equal(v.reads,'7');
state.client_io.session='other';
state.ssd_inventory.desired_map.session='other';
v=ctx.view(state);
assert.equal(v.gate,'—');
assert.equal(v.missing,'—');
assert.equal(v.reads,'—');
state.client_io.session='123';
state.client_io.age_ms=3001;
assert.equal(ctx.view(state).reads,'—');
e.available=false;
assert.equal(ctx.view(state).published,'—');
assert.equal(ctx.view({}).execution,'—');
console.log('SSD execution diagnostics: 8 scenarios PASS');
