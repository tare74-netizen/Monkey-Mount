// Run with Node, no browser or PS5 required. Extracts production UI functions.
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const vm=require('node:vm');
const root=path.resolve(__dirname,'../../../..');
const read=p=>fs.readFileSync(path.join(root,p),'utf8');
const server=read('network-server/5.0.0-dev/rust/ui/index.html');
const client=read('monkey-mount/vendor/kraken-runtime/src/ui.html');
function extract(s,a,b){
 const start=s.indexOf(a),end=s.indexOf(b,start);
 assert(start>=0&&end>start,'missing production function '+a);
 return s.slice(start,end);
}
const serverCode=extract(server,'const MONITOR_WINDOW_MS','// END KABOOM 10G3')+
 '\nconst valid=MonitorHistory.valid.bind(MonitorHistory);\n'+
 extract(server,'function ioValues(','function ioFmt(')+
 '\nglobalThis.testSample=(m,telemetry,now,network=0)=>{const s=monitorHistory.ingest({stats:{uptime_seconds:1,requests:network,network_bytes:network},telemetry,client_io:m},now);return JSON.stringify({values:ioValues(s),sources:s.sources});};';
const srv=vm.createContext({});
vm.runInContext(serverCode,srv);
const row=(bytes,reads,latency)=>({bytes,reads,errors:0,latency_sum_us:latency,latency_peak_us:latency,average_latency_us:reads?latency/reads:null,interval_bytes:bytes,interval_reads:reads,interval_errors:0,interval_latency_us:latency});
const fixture={available:true,age_ms:110,sample_us:2000000,span_us:1200000,session:'1234',active_mode:2,usb_state:2,
 lan:row(84000000,100,30000),usb:row(24000000,10,14000),ssd:row(6000000,4,120)};
const element=new Map();
const get=id=>{if(!element.has(id))element.set(id,{textContent:'',value:'title'});return element.get(id);};
let supplied=fixture;
const local=vm.createContext({$:get,ui:{view:'io'},ioRunning:true,ioEpoch:1,ioTimer:null,setTimeout:()=>0,bnReq:async()=>({io:supplied})});
vm.runInContext(extract(client,'function ioReset()','function ioStop()')+
 extract(client,'async function ioPoll(','$(\'io-refresh\').onclick')+
 '\nglobalThis.poll=()=>ioPoll(1);',local);
const sample=(m,t,now,network)=>JSON.parse(srv.testSample(m,t,now,network));
async function compare(m,t,now,expected,network){
 supplied=m;
 const s=sample(m,t,now,network);
 await local.poll();
 const formatted=expected.map(x=>x===null?'—':x.toFixed(1));
 assert.deepEqual(s.values,expected);
 assert.deepEqual(['lan','usb','ssd','total'].map(k=>get('io-'+k).textContent),formatted);
 for(const k of ['lan','usb','ssd']){
  const n=s.sources[k].intervalLatencyUs;
  assert.equal(get('io-'+k+'-latency').textContent,n===null?'—':(n/1000).toFixed(3));
 }
}
(async()=>{
 // Same 1.2 s source interval regardless of browser poll rate or event learning.
 await compare(fixture,{available:false},100,[70,20,5,95],0);
 await compare(fixture,{available:true,batches:0},1200,[70,20,5,95],40000000);
 await compare(fixture,{available:true,batches:500,lan:row(999999999,42,42)},1237,[70,20,5,95],50000000);
 // Stale readings and absent source values are gaps, not zeros.
 await compare({...fixture,age_ms:3001},{available:true},2400,[null,null,null,null],51000000);
 const stale=sample({...fixture,age_ms:3001},{available:true},2500,51000000);
 for(const k of ['lan','usb','ssd']){
  for(const field of ['bytes','reads','errors','peakLatencyUs','averageLatencyUs'])
   assert.equal(stale.sources[k][field],null);
 }
 await compare({...fixture,usb:null},{available:false},3600,[70,null,5,null],52000000);
 await compare({...fixture,lan:row(0,0,0),usb:row(0,0,0),ssd:row(0,0,0)},{available:false},4800,[0,0,0,0],53000000);
 await compare({available:false},{available:true,batches:900},6000,[null,null,null,null],54000000);
 console.log('Shared PS5/server I/O fixture: all seven scenarios PASS');
})().catch(error=>{console.error(error);process.exitCode=1;});
