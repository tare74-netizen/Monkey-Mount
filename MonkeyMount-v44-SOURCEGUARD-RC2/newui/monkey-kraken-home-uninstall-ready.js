
'use strict';
const $=id=>document.getElementById(id);
const ui={menu:null,metadata:null,modules:[],moduleError:null,global:null,selection:null,view:'library',busy:false,toastTimer:null,last:'Ready.',lastError:false};
const names={library:'BANANA DRIVE',drive:'NETWORK SETTINGS',advanced:'KRAKEN ENGINE SETTINGS',modules:'RUNTIME MODULES',system:'SYSTEM & DIAGNOSTICS',about:'ABOUT & CREDITS'};
const formatLabels={external_home:'Existing Home game',debug_pkg:'PKG / FPKG',lih_delta:'LIH patch',exfat:'exFAT',ufs_image:'UFS image',pfs_image:'PFS image',pfsc_container:'FF / PFSC',folder:'Game folder',unknown:'Unknown'};
const fieldDefs=[['ampr','AMPR'],['fakelib','FakeLib'],['playgo','PlayGo stub'],['dlc','DLC emulation'],['cache','Cache policy']];
const modes=['auto','off','on'],cacheModes=['auto','keep','rebuild'];
function node(tag,cls,txt){const n=document.createElement(tag);if(cls)n.className=cls;if(txt!==undefined)n.textContent=String(txt);return n;}
function icon(name){const x=document.createElementNS('http://www.w3.org/2000/svg','svg'),u=document.createElementNS('http://www.w3.org/2000/svg','use');u.setAttribute('href','#i-'+name);x.appendChild(u);return x;}
function append(parent,...children){children.forEach(child=>parent.appendChild(child));return parent;}
function button(text,kind,fn){const b=node('button','btn '+(kind||''),text);b.type='button';if(fn)b.addEventListener('click',fn);return b;}
function prettyFormat(code){return formatLabels[code]||String(code||'Unknown').replace(/_/g,' ');}
function classFormat(code){if(code==='folder')return 'folder';if(code==='exfat')return 'exfat';if(code==='debug_pkg')return 'pkg';return 'image';}
function formatGroup(code){if(code==='folder')return 'folder';if(code==='exfat')return 'exfat';if(code==='debug_pkg')return 'pkg';if(['ufs_image','pfs_image','pfsc_container'].includes(code))return 'image';return 'other';}
function concise(name){return name&&name.length>52?name.slice(0,49)+'…':name||'Unnamed source';}
function isNative(){return ui.metadata?.native_mount===true;}
function activeSlot(){return ui.menu?.slot||null;}
function ownedBy(src){return activeSlot()?.source===src;}
function canChangeSettings(){return !activeSlot()&&!ui.busy;}
// Kraken v0.4.9 PlayGoSyntaxFix is the actual backend. No alpha12 mock /api endpoint.
// The same Rust runtime owns the catalog, cache, Home registration and launch watcher.
let krakenState=null;
async function krakenRequest(method,path,data){
 const response=await fetch(path,{method,headers:data===undefined?{}:{'Content-Type':'application/json'},body:data===undefined?undefined:JSON.stringify(data),cache:'no-store'});
 if(!response.ok){let text='';try{text=await response.text();}catch(_){}throw Error('Kraken '+method+' '+path+': HTTP '+response.status+(text?' · '+text.slice(0,240):''));}
 if(response.status===204)return null;
 const text=await response.text();if(!text)return null;
 try{return JSON.parse(text);}catch(_){throw Error('Kraken returned invalid JSON from '+path);}
}
function gameForSource(path){return krakenState?.games?.find(g=>g.path===path);}
function validKrakenTitle(id){return /^(PPSA|CUSA)[0-9]{5}$/.test(String(id||''));}
async function api(command){
 switch(command.operation){
  case 'menu': {
   const s=await krakenRequest('GET','/api/state');krakenState=s;
   const items=(s.games||[]).filter(g=>g.kind==='pkg'||g.kind==='folder').map(g=>({
    name:g.title_name||g.title_id||g.path,source:g.path,format:g.kind==='pkg'?'debug_pkg':'folder',ownership:g.monkey_ownership||'unknown',mode:g.monkey_mode||'managed',
    title_hint:g.title_id||null,evidence:g.status==='ready'?'kraken_ready':'kraken_'+(g.status||'pending'),
    status:g.status,packing:g.packing||null,drive:g.drive||null,error:g.error||null,version:g.version||null
   }));
   // A Home install can exist without any accessible PKG/folder source.
   // Never adopt these installations or offer Kraken repair actions for them.
   try{
    const home=await krakenRequest('GET','/api/monkey/existing-home');
    rc3KnownHomeIds=new Set((home.titles||[]).map(e=>e.title_id).filter(validKrakenTitle));
    const known=new Set(items.map(x=>x.title_hint));
    for(const e of home.titles||[]){
     if(!validKrakenTitle(e.title_id)||known.has(e.title_id))continue;
     items.push({name:'Installed Home title · '+e.title_id,source:'existing-home:'+e.title_id,
       format:'external_home',title_hint:e.title_id,evidence:'registered_external',
       status:'external',packing:null,error:null,ownership:'external_home',
       version:null});
     known.add(e.title_id);
    }
   }catch(e){console.warn('Existing Home inventory unavailable',e);}
   return {items,slot:null,generation:s.monkey_version?'Monkey '+s.monkey_version+' / Kraken '+s.version:(s.version||'Kraken 0.3.1'),kraken_busy:!!s.busy};
  }
  case 'refresh': {
   await krakenRequest('POST','/api/rescan');
   return {queued:true,sources:krakenState?.games?.length||0};
  }
  case 'activate': {
   const g=gameForSource(command.source);
   if(!g||!['pkg','folder'].includes(g.kind))throw Error('Selected source is not in Kraken’s library.');
   if(g.status==='ready')return {queued:false,stage:'kraken_ready',title_id:g.title_id};
   await krakenRequest('POST','/api/rescan');
   return {queued:true,stage:'scan_requested',title_id:g.title_id};
  }
  case 'rebuild_cache': {
   const g=gameForSource(command.source);
   if(!g||g.status==='duplicate'||g.title_id!==command.title_id||!validKrakenTitle(g.title_id))throw Error('Title/source mismatch or unsupported ID.');
   await krakenRequest('POST','/api/rebuild/'+encodeURIComponent(g.title_id));
   return {events:['Kraken cache rebuild queued; completion is asynchronous.']};
  }
  case 'emulator_status': {
   const [live,settings]=await Promise.all([krakenRequest('GET','/api/ampr'),krakenRequest('GET','/api/settings')]);
   return {built_in:['ampr-emu-ng','dlc_emu','pgo_stub'],live_status:live,settings};
  }
  case 'advanced_settings': {
   if(command.source!==null){const g=gameForSource(command.source);if(!g||!validKrakenTitle(g.title_id))throw Error('Kraken source ID missing.');const p=await krakenRequest('POST','/api/monkey/source-profile',{action:'get',title_id:g.title_id,path:g.path});return {overrides:p,effective:p};}
   const raw=await krakenRequest('GET','/api/settings');
   krakenSettings=raw;
   return {global:{fakelib:'auto',playgo:raw.add_emulators?'on':'off',
    dlc:raw.add_emulators?'on':'off',cache:'auto',ampr_version:''}};
  }
  case 'set_global_advanced': {
   if(!krakenSettings)throw Error('Load Kraken settings before saving.');
   const s=command.settings||{};
   if(!['auto','on','off'].includes(s.fakelib)||s.fakelib!=='auto'||s.cache!=='auto'||s.playgo!==s.dlc ||
      !['auto','on','off'].includes(s.playgo))
      throw Error('The requested settings are not representable by Kraken 0.4.9; nothing was saved.');
   const updated={...krakenSettings};
   delete updated.ampr_version; // this form does not edit the runtime default
   if(s.playgo!=='auto')updated.add_emulators=s.playgo==='on';
   await krakenRequest('POST','/api/settings',updated);krakenSettings=updated;
   return {saved:true};
  }
  case 'set_source_advanced': {const g=gameForSource(command.source);if(!g||!validKrakenTitle(g.title_id))throw Error('Kraken title ID missing.');return await krakenRequest('POST','/api/monkey/source-profile',{action:'save',title_id:g.title_id,path:g.path,settings:command.settings});}
  case 'launch_existing': case 'launch_active':
   throw Error('Start the registered game from PS5 Home. This Kraken runtime does not provide a direct launch API.');
  case 'deactivate': case 'recover_slot':
   throw Error('Kraken owns per-title mounts. A virtual drive-slot action is not available.');
  default: throw Error('Unsupported Kraken operation: '+String(command.operation));
 }
}
let krakenSettings=null;
async function loadMeta(){try{const s=await krakenRequest('GET','/api/state');krakenState=s;ui.metadata={mode:'ps5',native_mount:true,detail:'Kraken 0.3.1 · automatic PKG/FPKG, manual folders · '+(s.version||'')};}catch(e){ui.metadata={mode:'unverified',native_mount:false,detail:'Kraken runtime not reachable: '+e.message};}}
function report(message,error=false){ui.last=message;ui.lastError=error;const box=$('latest-operation');box.textContent=message;box.className='message-box'+(error?' error':' success');const t=$('toast');t.textContent=message;t.className='toast show '+(error?'error':'success');if(ui.toastTimer)clearTimeout(ui.toastTimer);ui.toastTimer=setTimeout(()=>t.classList.remove('show'),6500);}
function updateStatus(){const native=isNative(),meta=ui.metadata||{};const state=native?'PS5 runtime connected':meta.mode==='host'?'Host browser only':'Runtime not verified';$('engine-state').textContent=state;$('engine-dot').className='dot'+(native?' good':'');$('engine-note').textContent=native?'Kraken handles PKG/FPKG automatically; folder games are detected only until manually requested. No FF/LVD.':'Kraken runtime connection required.';$('platform-badge').replaceChildren(icon('shield'),node('span',null,native?'PS5 connected':'Host / native unavailable'));$('system-env').textContent=meta.mode==='host'?'Linux host':native?'PS5 native':'Not verified';$('system-explain').textContent=meta.detail||'Capability confirmation required';}
function setView(view){if(!names[view]||rc3Saving||rc3Operation)return;if(rc3Dirty&&view!==ui.view&&!confirm('Discard unsaved game settings?'))return;if(view!==ui.view)rc3Dirty=false;if(!names[view])return;ui.view=view;for(const el of document.querySelectorAll('.view'))el.classList.toggle('active',el.id==='view-'+view);for(const el of document.querySelectorAll('[data-view]')){if(el.closest('.nav'))el.setAttribute('aria-current',el.getAttribute('data-view')===view?'page':'false');}$('breadcrumb').textContent=names[view];if(view==='drive'){void bnLoad();if(bnLoaded)bnHomeOptions();}if(view==='library')renderLibrary();if(view==='advanced')void loadKrakenEngineSettings();if(view==='system')void loadMonkeyRuntimeTools();if(view==='modules')void loadModules();window.scrollTo(0,0);}
// Group verified Title IDs; keep unknown IDs and individual source paths distinct.
let rc3Key=null,rc3Group=null,rc3Dirty=false,rc3Saving=false,rc3ProfileToken=0,rc3Config=null,rc3CatalogScope=null;
const rc3Profiles=new Map();
const rc3Home=new Map(),rc3HomePending=new Map(),rc3HomeErrors=new Map();
let rc3KnownHomeIds=new Set(),rc3ProfilePinned=false;
function rc3Scope(v){return JSON.stringify([v?.enabled===true,v?.host??null,v?.port??null,v?.root??'',v?.scan_depth??null]);}
function rc3NetKey(host,port,path){return JSON.stringify(['network',host??null,port??null,path]);}
function rc3GroupSources(local,catalog,installed,cfg){
 const groups=new Map(),seen=new Set();
 const add=(g,key,kind,path,host=null,port=null,installedOnly=false)=>{
  if(seen.has(key))return;seen.add(key);
  const tid=g.title_hint||g.title_id||null;const group=validKrakenTitle(tid)?tid:key;
  const entry={key,kind,path,host,port,installedOnly,tid,game:g};
  if(!groups.has(group))groups.set(group,{key:group,tid:validKrakenTitle(tid)?tid:null,name:g.title_name||g.name||tid||'Unknown source',sources:[]});
  const item=groups.get(group);
  if(item.sources.every(x=>x.kind==='home')&&kind!=='home')item.name=g.title_name||g.name||item.name;
  item.sources.push(entry);
 };
 for(const g of local||[])add(g,JSON.stringify(['local',g.source]),g.format==='external_home'?'home':'local',g.source);
 for(const g of catalog||[])add(g,rc3NetKey(cfg?.host,cfg?.port,g.path),'network',g.path,cfg?.host,cfg?.port);
 for(const g of installed||[])if(typeof g.remote_root==='string')add(g,rc3NetKey(g.host,g.port,g.remote_root),'network',g.remote_root,g.host,g.port,true);
 for(const item of groups.values())if(item.sources.some(x=>x.kind!=='home'))item.sources=item.sources.filter(x=>x.kind!=='home');
 return [...groups.values()].sort((a,b)=>a.name.localeCompare(b.name,undefined,{numeric:true}));
}
function rc3Groups(){return rc3GroupSources(ui.menu?.items||[],rc3CatalogScope===rc3Scope(rc3Config)&&bnCatalogKnown?bnGames:[],bnInstalledGames,rc3Config);}
function rc3SourceLabel(e){
 if(e.kind==='network')return 'Network';
 if(e.kind==='home')return 'Installed Home title';
 const p=String(e.path||''),d=String(e.game.drive||'');
 if(/^\/(mnt\/usb|usb)/i.test(p)||/usb/i.test(d))return 'USB'+(d?' · '+d:'');
 if(/^\/(data|user|mnt\/ext|mnt\/ssd)/i.test(p)||/internal|ssd/i.test(d))return 'Internal SSD'+(d?' · '+d:'');
 return d||'Local storage';
}
function rc3Format(e){return e.kind==='network'?(e.game.format||'Network').toUpperCase():e.game.packing&&String(e.game.packing).toLowerCase()!=='plain'?String(e.game.packing).toUpperCase():prettyFormat(e.game.format);}
function rc3Current(groups=rc3Groups()){
 const group=groups.find(g=>g.key===rc3Group)||groups.find(g=>g.sources.some(e=>e.kind==='local'&&e.path===ui.selection))||groups[0]||null;
 if(!group){rc3Group=null;rc3Key=null;rc3ProfilePinned=false;return null;}
 if(group.key!==rc3Group)rc3ProfilePinned=false;
 const entry=(!rc3ProfilePinned&&rc3ActiveEntry(group,rc3Home.get(group.tid)))||group.sources.find(e=>e.key===rc3Key)||group.sources.find(e=>e.kind==='local'&&e.game.status!=='duplicate')||group.sources[0];
 rc3Group=group.key;rc3Key=entry.key;ui.selection=entry.kind==='local'||entry.kind==='home'?entry.path:null;return {group,entry};
}
function rc3Choose(group,key){
 if(rc3Saving||ui.busy||bnBusy||rc3Operation||group===rc3Group&&key===rc3Key)return;
 if(rc3Dirty&&!confirm('Discard unsaved game settings?'))return;
 if(group!==rc3Group){rc3Home.delete(group);rc3HomeErrors.delete(group);rc3ProfilePinned=false;}else rc3ProfilePinned=true;
 rc3Dirty=false;rc3Group=group;rc3Key=key;renderLibrary();
}
function chooseSource(src){const group=rc3Groups().find(g=>g.sources.some(e=>e.path===src&&e.kind==='local'));if(group)rc3Choose(group.key,JSON.stringify(['local',src]));}
function selectedGame(){const all=ui.menu?.items||[];return all.find(i=>i.source===ui.selection)||null;}
function filteredItems(){
 const query=$('search').value.toLocaleLowerCase().trim(),format=$('format-filter').value;
 return rc3Groups().filter(g=>(!query||[g.name,g.tid,...g.sources.map(e=>e.path)].some(v=>String(v||'').toLowerCase().includes(query)))&&(format==='all'||g.sources.some(e=>format==='network'?e.kind==='network':format==='local'?e.kind==='local':format==='ssd'?e.kind==='local'&&rc3SourceLabel(e).startsWith('Internal SSD'):format==='usb'?e.kind==='local'&&rc3SourceLabel(e).startsWith('USB'):format==='installed'?e.kind==='home'||e.installedOnly:formatGroup(e.game.format)===format)));
}
function makeCard(group){
 const e=group.sources[0],card=node('button','game-card'+(rc3Group===group.key?' selected':''));card.type='button';card.setAttribute('aria-label','Select '+group.name);card.setAttribute('aria-pressed',String(rc3Group===group.key));card.onclick=()=>rc3Choose(group.key,group.key===rc3Group?rc3Key:e.key);
 const art=node('div','game-art fmt-'+classFormat(e.game.format));append(art,node('div','art-grid'),icon(e.game.format==='folder'?'folder':'disc'));
 if(group.tid){const img=node('img','rc3-game-icon');img.alt='';img.loading='lazy';img.decoding='async';img.onerror=()=>img.remove();img.src='/icon/'+encodeURIComponent(group.tid);art.append(img);}
 append(art,node('span','type-flag',group.sources.length+' source'+(group.sources.length===1?'':'s')));
 const body=node('div','game-body');append(body,node('strong',null,concise(group.name)),node('small',null,(group.tid||'Unverified ID')+' · '+[...new Set(group.sources.map(x=>rc3SourceLabel(x).split(' · ')[0]))].join(' / ')));append(card,art,body);return card;
}

const monkeyHomeCache=new Map();
async function fetchHomeForSelected(force=false){
 const game=selectedGame();if(!game||!validKrakenTitle(game.title_hint)||!isNative())return;
 const id=game.title_hint, cached=monkeyHomeCache.get(id);
 if(game.format==='external_home')return;
 if(!force&&cached&&Date.now()-cached.at<10000)return;
 try{const result=await krakenRequest('GET','/api/monkey/home/'+id);
  monkeyHomeCache.set(id,{data:result,at:Date.now()});
 }catch(e){monkeyHomeCache.set(id,{error:e.message,at:Date.now()});}
 if(selectedGame()?.title_hint===id){const next=monkeyHomeCache.get(id);if(JSON.stringify([cached?.data,cached?.error])!==JSON.stringify([next?.data,next?.error])){const box=$('source-details');if(!box.contains(document.activeElement)&&!box.querySelector('details[open],textarea,.sg-inspection')){renderDetails();renderSlot();}}}
}
function homeEvidence(game){return monkeyHomeCache.get(game?.title_hint)?.data||null;}
function formatStatus(game){const h=homeEvidence(game);const raw=game.evidence==='kraken_ready'?'Kraken ready':String(game.status||'pending')+(game.error?' · '+game.error:'');return h?.registered&&game.status!=='ready'?raw+' · Home metadata registered':raw;}

function amprChoices(){return [['auto','Auto (folders: Off; PKG: On)'],['on','Enabled — Settings default'],['0.5.0','AMPR 0.5.0'],['0.5.1','AMPR 0.5.1'],['off','Disabled (folders only)']];}
function quickAmprField(game){
 const field=node('div','setting-field');const label=node('label',null,'AMPR Runtime');label.htmlFor='quick-ampr';
 const select=node('select','native-select');select.id='quick-ampr';select.disabled=true;
 for(const [value,text] of amprChoices()){const opt=node('option',null,text);opt.value=value;if(value==='off'&&game.format==='debug_pkg')opt.disabled=true;select.append(opt);}
 const hint=node('small',null,'Reading saved game profile…');append(field,label,select,hint);
 if(ui.busy||!isNative()||game.status==='duplicate'||!validKrakenTitle(game.title_hint)){hint.textContent='Unavailable during operation.';return field;}
 // Fetch the same persisted profile as Advanced for this game, not a second local preference.
 void api({operation:'advanced_settings',source:game.source}).then(data=>{
  if(!select.isConnected)return;
  const saved=data.overrides?.ampr||'auto';select.value=saved;
  if(!select.value)throw Error('Unknown AMPR profile choice');
  if(saved==='off'&&game.format==='debug_pkg')throw Error('PKG requires AMPR. Change in Advanced settings.');
  select.disabled=false;hint.textContent='Saved choice. Apply folder changes on Install / Mount.';
 }).catch(e=>{if(select.isConnected){select.disabled=true;hint.textContent='Profile not loaded: '+e.message;}});
 select.addEventListener('change',()=>{const choice=select.value;
  if(ui.busy)return;
  void action('Saving AMPR runtime',async()=>{
   const r=await api({operation:'set_source_advanced',source:game.source,settings:{ampr:choice}});
   if(!r.saved||r.profile?.ampr!==choice)throw Error('AMPR profile save not confirmed');
   return 'AMPR choice saved. Applies to PKG on a safe scan; folders on next explicit Mount.';
  });
 });
 return field;
}
// SourceGuard RC2: stable shared Home evidence and explicit source management.
let sgRefreshToken=0;
const monkeyVersion='__MONKEY_VERSION__',monkeyBuildId='__MONKEY_BUILD_ID__';
function sgOnOff(v){return v===true?'ON':v===false?'OFF':'Unknown';}
function sgProfileText(p){return ['AMPR '+(p.ampr??'Unknown'),'FakeLib '+(p.fakelib??'Unknown'),'PlayGo '+(typeof p.playgo==='boolean'?sgOnOff(p.playgo):(p.playgo??'Unknown')),'Force '+sgOnOff(p.force_playgo),'Emulators only '+sgOnOff(p.emulators_only)].join(' · ');}
function sgCacheText(p){const a=p.ampr?.pinned??'Not recorded';const e=p.emus||{};return ['AMPR pin '+a,'PlayGo exclusion '+sgOnOff(e.playgo_off),'Force '+sgOnOff(p.monkey_force_playgo),'Emulators only '+sgOnOff(p.monkey_emulators_only)].join(' · ');}
function sgPanelHeld(panel){return !!panel.querySelector('details[open],textarea,.sg-inspection');}
function sgReplace(panel,...children){const active=document.activeElement;const inside=active&&panel.contains(active);const key=inside?active.dataset.sgFocus:null;panel.replaceChildren(...children);return inside?key:null;}
function sgRestoreFocus(panel,key){if(!key)return;const next=[...panel.querySelectorAll('button')].find(b=>b.dataset.sgFocus===key&&!b.disabled);if(next)next.focus({preventScroll:true});else{const h=panel.querySelector('h3');if(h){h.tabIndex=-1;h.focus({preventScroll:true});}}}
function sgPauseReason(state){if(state?.engine_stopped)return 'Engine stopped by user';return (state?.pause_reasons||[]).map(x=>({activity_monitor_not_ready:'Activity monitor not ready',title_running:'A title is running',native_sleep:'NativeGuard hold',native_write_hold:'Native write protection active'})[x]||x).join(' · ')||(state?.paused?'Reason unavailable':'');}
function sgMutationHeld(){return !!(krakenState?.paused||krakenState?.engine_stopped);}

function sgTechnical(v){const d=node('details'),summary=node('summary',null,'Technical snapshot (local only; close to resume refresh)');d.append(summary);d.addEventListener('toggle',()=>{if(d.open&&!d.querySelector('pre'))d.append(node('pre','detail-muted',JSON.stringify(v,null,2)));});return d;}

function sgOwnerLabel(o){return ({native_or_physical:'Native / physical install — protected',network:'Banana Network (verified mount)',network_unverified:'Network owner — Home or mount unverified',local:'Banana Drive (verified mount)',not_visible:'No visible Home row — not proof of complete removal',unknown_protected:'Unknown / protected'})[o]||'Unknown / protected';}
async function sgSwitch(tid,v,kind,path){
 if(ui.busy||bnBusy)return;
 const c=v.network_candidates||{};const candidate=(kind==='local'?v.local:c.games)?.find(x=>x.path===path);
 const previous=(v.local||[]).find(x=>x.path===v.active_local);const version=candidate?.version;
 const versionWarning=previous?.version&&version&&previous.version!==version?'\nWarning: the selected source has a different title version. Verify save compatibility before launching.':'';
 if(!confirm((v.owner==='not_visible'?'Mount ':'Switch ')+tid+' to '+kind+' source? The old verified Home registration, if any, will be removed only after preflight. Original sources and saves are not requested for deletion. If registration fails, review the recovery status.'+versionWarning))return false;
 await action('Checking and switching Home source',async()=>{
  const labels={source_preflight:'Checking selected source',source_remove_old_home:'Removing previous verified Home registration',source_queue_local:'Queueing selected local source',source_rollback:'Queueing safe restoration of previous local source'};
  let done=false;const timer=setInterval(async()=>{try{const p=await krakenRequest('GET','/api/banana-network/progress');if(!done&&p.active&&p.operation==='source-switch'){const el=$('latest-operation');if(el)el.textContent=(labels[p.phase]||p.phase)+(p.total>0?' · '+Math.floor(100*p.done/p.total)+'%':'');}}catch(_){}},650);
  try{const out=await krakenRequest('POST','/api/monkey/switch-source',{title_id:tid,confirm:tid,kind,path,version:version??null,expected_owner:v.owner,expected_local:v.active_local??null,expected_network:v.network?.source??null,expected_host:v.network?.host??null,expected_port:v.network?.port??null,host:c.host,port:c.port});return out.message||'Switch requested; verify Home status.';}finally{done=true;clearInterval(timer);}
 });
 if(bnLoaded&&(kind==='network'||v.owner==='network'))await bnRun(bnInstalled);
 if(ui.view==='drive'&&bnSelected===tid)void sgRender($('bn-home-sourceguard'),tid,null,true);
 return true;
}
function sgNetworkCount(tid){return bnCatalogKnown?bnGames.filter(g=>g.title_id===tid).length:"not scanned";}
async function sgRender(container,tid,selectedPath=null,force=false){
 if(!validKrakenTitle(tid))return;
 const key=JSON.stringify([tid,selectedPath]);
 if(container.dataset.sgKey!==key){container.dataset.sgKey=key;delete container.dataset.sgSignature;delete container.dataset.sgPending;container.replaceChildren(node('p','detail-muted','Checking Home owner and discovered sources…'));}
 if(container.dataset.sgPending===key&&!force)return;
 const marker=String(++sgRefreshToken);container.dataset.sgRequest=marker;container.dataset.sgPending=key;
 try{
  const v=await krakenRequest('GET','/api/monkey/source-guard/'+encodeURIComponent(tid));
  if(!container.isConnected||container.dataset.sgRequest!==marker)return;
  const signature=JSON.stringify([v,ui.busy,bnBusy,sgMutationHeld(),sgPauseReason(krakenState)]);
  if(container.dataset.sgSignature===signature)return;
  if(container.dataset.sgSignature&&!force&&sgPanelHeld(container))return;
  container.dataset.sgSignature=signature;
  const focusKey=sgReplace(container,node('h3',null,'SourceGuard'),node('p',null,sgOwnerLabel(v.owner)),node('p','detail-muted','Home: '+(v.home_visible===true?'Visible':v.home_visible===false?'Not visible':'Unverified')+(v.running?' · Running':'')),node('p','detail-muted','Local sources: '+v.local_available+' available in last scan · Network: '+(v.network_candidates?.known?v.network_candidates.count+' in last catalog'+(v.network_candidates.last_browse_succeeded?'':' (last browse failed)'):'Not scanned')+'. Network count is not live availability.'));
  if(sgMutationHeld())container.append(node('p','detail-muted','Changes paused: '+sgPauseReason(krakenState)));
  if(v.owner==='network'&&v.network?.source)container.append(node('p','detail-muted','Active network source: '+v.network.source));
  if(v.preferred_local)container.append(node('p','detail-muted','Preferred local source: '+v.preferred_local));
  if(v.preference_error)container.append(node('p','message-box error','Preference unreadable: '+v.preference_error));
  for(const src of v.local||[]){
   const item=node('div','sg-source');item.append(node('b',null,[src.drive,src.format,src.version].filter(Boolean).join(' · ')),node('p','detail-muted',(src.mount_verified&&v.owner==='local'?'Active — verified mount':src.preferred?'Preferred source':src.available?'Detected':'Unavailable')),node('p','detail-muted',src.path));
   if(src.saved_profile)item.append(node('p','detail-muted','Saved: '+sgProfileText(src.saved_profile)));
   if(src.mount_verified&&v.owner==='local')item.append(node('p','detail-muted',src.prepared_cache_settings?'Prepared cache: '+sgCacheText(src.prepared_cache_settings)+' (not proof of loaded modules).':'Mount verified; loaded module settings not independently verified.'));
   if(v.owner!=='local'||v.active_local!==src.path){const b=button('Switch Home to '+src.drive,'secondary',()=>sgSwitch(tid,v,'local',src.path));b.dataset.sgFocus='local:'+src.path;b.disabled=ui.busy||bnBusy||sgMutationHeld()||v.running||!src.available||!['local','network','not_visible'].includes(v.owner);item.append(b);}container.append(item);
  }
  for(const src of v.network_candidates?.games||[]){const item=node('div','sg-source');const active=v.owner==='network'&&v.network?.source===src.path&&v.network?.host===v.network_candidates?.host&&v.network?.port===v.network_candidates?.port;item.append(node('b',null,['Network',src.format,src.version].filter(Boolean).join(' · ')),node('p','detail-muted',active?'Active — verified mount':'Last catalog candidate'),node('p','detail-muted',src.path));if(!active){const b=button('Switch Home to network source','secondary',()=>sgSwitch(tid,v,'network',src.path));b.dataset.sgFocus='network:'+src.path;b.disabled=ui.busy||bnBusy||sgMutationHeld()||v.running||src.format!=='zstd'||!v.network_candidates.last_browse_succeeded||!['local','network','not_visible'].includes(v.owner);item.append(b);}container.append(item);}
  if(v.observed?.state==='home_missing')container.append(node('p','detail-muted','Previously verified Home registration is absent. Automatic registration paused; no files removed.'));
  if(v.network?.prepared_profile)container.append(node('p','detail-muted','Prepared network profile: '+sgProfileText(v.network.prepared_profile)+' (verified mount, not a running-process probe).'));
  if(v.switch)container.append(node('p','detail-muted','Last source switch: '+v.switch.phase+(v.switch.error?' · '+v.switch.error:'')+(v.switch.phase==='needs_review'?' · Inspect Home and previous source before retry.':'')));
  if(v.network?.state&&v.network.state!=='available')container.append(node('p','detail-muted','Network: '+(v.network.detail||v.network.state)));
  if(selectedPath&&v.local?.some(x=>x.path===selectedPath&&x.available)&&v.local.length>1){
   const b=button('Select this local source','secondary',async()=>{
    if(!confirm('Select this source for '+tid+'? Existing Home registration must already be removed. Nothing will be deleted or mounted by this action.'))return;
    await action('Saving local source preference',async()=>{const out=await krakenRequest('POST','/api/monkey/select-local-source',{title_id:tid,path:selectedPath,confirm:tid});return out.message;});
   });b.dataset.sgFocus='prefer:'+selectedPath;b.disabled=sgMutationHeld()||ui.busy||bnBusy||v.running||v.owner!=='not_visible'||v.preferred_local===selectedPath;container.append(b,node('p','detail-muted','Use Switch Home for a guarded source change, or select a local source without mounting after removing the old registration. Native/unknown installs stay protected.'));
  }
  const inspect=button('Inspect installed storage (read-only)','secondary',async()=>{try{const d=await krakenRequest('GET','/api/monkey/storage-inspect/'+encodeURIComponent(tid));if(!container.isConnected)return;const prior=container.querySelector('.sg-inspection');if(prior)prior.remove();const panel=node('div','panel sg-inspection');panel.append(node('h3',null,'Storage inspection — read only'),node('p','detail-muted',d.possible_unregistered_physical_content?'Possible physical installation remaining without a Home database entry. Review in system storage management. No deletion performed.':d.home_db_rows===null?'Database state unavailable; no reclaimable space claim.':'No confirmed unregistered physical installation in checked paths.'));for(const e of d.entries||[]){panel.append(node('p','detail-muted',e.kind+' · '+e.path+' · '+(Number(e.allocated_bytes_estimate||0)/1073741824).toFixed(2)+' GiB allocated estimate'+(e.complete?'':' (partial / skipped)')));}panel.append(sgTechnical(d),button('Close inspection','secondary',()=>panel.remove()));container.append(panel);}catch(e){report('Storage inspection failed: '+e.message,true);}});inspect.dataset.sgFocus='inspect';container.append(inspect);
  const diag=button('Copy public diagnostic','secondary',async()=>{const text=JSON.stringify({version:monkeyVersion,build:monkeyBuildId,owner:v.owner,home_visible:v.home_visible,running:v.running,local_count:v.local_available,local_formats:(v.local||[]).map(x=>x.format),network_count:v.network_candidates?.known?v.network_candidates.count:null,network_state:v.network?.state,network_mount:v.network?.mount},null,2);try{await navigator.clipboard.writeText(text);report('Public diagnostic copied (paths, addresses and raw error text excluded).');}catch(_){const prior=container.querySelector('.sg-public-diagnostic');if(prior)prior.remove();const wrap=node('div','sg-public-diagnostic'),input=node('textarea','native-select');input.value=text;input.readOnly=true;wrap.append(input,button('Close diagnostic','secondary',()=>wrap.remove()));container.append(wrap);input.select();report('Clipboard unavailable; copy the selected diagnostic text manually.');}});diag.dataset.sgFocus='diagnostic';container.append(diag,sgTechnical(v));sgRestoreFocus(container,focusKey);
 }catch(e){if(container.isConnected&&container.dataset.sgRequest===marker){const err='error:'+e.message;if(container.dataset.sgSignature!==err){container.dataset.sgSignature=err;container.replaceChildren(node('h3',null,'SourceGuard'),node('p','message-box error','SourceGuard status unavailable: '+e.message),node('p','detail-muted','No Home operation was requested. Retrying status automatically.'));}}}
 finally{if(container.dataset.sgRequest===marker)delete container.dataset.sgPending;}
}
const sgHelp={mode:'Controls automatic PKG registration; folder mounts remain explicit.',ampr:'Provides on-demand access to supported packed content. Required for PKG; select an explicit runtime for packed folders.',fakelib:'Controls replacement compatibility libraries for supported dependencies.',playgo:'Auto detects a PlayGo dependency; Enabled allows the stub; Disabled suppresses it unless Force PlayGo is set. Does not repair missing files.',force_playgo:'Forces the PlayGo compatibility stub instead of relying on executable detection. May resolve content availability errors or loading freezes. Disable if it causes issues.',emulators_only:'Uses bundled emulator compatibility modules according to the existing runtime policy.',dlc:'Controls the optional bundled DLC compatibility module set.',debug:'Adds diagnostic detail; enable for troubleshooting.',logging:'Persists network runtime logs locally.',reconnect:'Allows the runtime to attempt reconnecting after connection failures.'};
function sgHint(key,network=false){return node('p','detail-muted',network&&key==='playgo'?'Adds the PlayGo compatibility stub, which reports content availability; may help with loading freezes. Force PlayGo overrides OFF. Does not restore missing data.':sgHelp[key]||'');}
function rc3OwnerText(v){return !v?'Home status not checked':sgOwnerLabel(v.owner)+(v.running?' · Running':'');}
function rc3IsActive(e,v){return e.kind==='local'?v?.owner==='local'&&v.active_local===e.path:e.kind==='network'?v?.owner==='network'&&v.network?.source===e.path&&v.network?.host===e.host&&Number(v.network?.port)===Number(e.port):false;}
async function rc3ReadHome(tid){
 if(!validKrakenTitle(tid))throw Error('Verified Title ID required');
 if(rc3HomePending.has(tid))return rc3HomePending.get(tid);
 const task=(async()=>{try{const v=await krakenRequest('GET','/api/monkey/source-guard/'+encodeURIComponent(tid));rc3Home.set(tid,v);rc3HomeErrors.delete(tid);return v;}catch(e){rc3Home.delete(tid);rc3HomeErrors.set(tid,e.message);throw e;}finally{rc3HomePending.delete(tid);}})();
 rc3HomePending.set(tid,task);return task;
}
function rc3CanSelect(e,v){return !!v&&['local','network','not_visible'].includes(v.owner)&&!v.running&&validKrakenTitle(e.tid)&&e.kind!=='home'&&(e.kind==='local'?v.local?.some(x=>x.path===e.path&&x.available):rc3NetworkCurrent(e)&&e.game.format==='zstd');}
function rc3ActiveEntry(group,v){return group?.sources.find(e=>rc3IsActive(e,v))||null;}
async function rc3InitialHome(){
 const ids=new Set([...rc3KnownHomeIds,...bnInstalledGames.map(g=>g.title_id)]);
 const groups=rc3Groups();for(const g of groups){if(!ids.has(g.tid)||rc3Home.has(g.tid)||rc3HomeErrors.has(g.tid))continue;if(ui.busy||bnBusy||rc3Operation||rc3Dirty||rc3Saving)break;try{await rc3ReadHome(g.tid);}catch(_){}}
 if(ui.view==='library'&&!rc3Dirty&&!rc3Saving&&!rc3Operation)renderLibrary();
}
async function rc3CheckSelected(group,force=false){
 if(!group?.tid||rc3Operation||ui.busy||bnBusy||rc3Saving)return;
 if(!force&&(rc3Home.has(group.tid)||rc3HomeErrors.has(group.tid)||rc3HomePending.has(group.tid)))return;
 try{await rc3ReadHome(group.tid);}catch(_){}
 if(rc3Group===group.key&&ui.view==='library'&&!rc3Operation&&!rc3Dirty&&!rc3Saving)renderLibrary();
 else if(rc3Group===group.key)rc3PaintHome(group);
}
function rc3PaintHome(group){
 const box=$('source-details'),v=rc3Home.get(group.tid);
 for(const radio of box.querySelectorAll('input[data-source-key]')){
 const e=group.sources.find(x=>x.key===radio.dataset.sourceKey);radio.checked=!!e&&rc3IsActive(e,v);
 radio.disabled=!!(ui.busy||bnBusy||rc3Saving||rc3Dirty||rc3Operation||!e||!rc3CanSelect(e,v));
 }
 const status=box.querySelector('.rc3-home-status');if(status)status.textContent=rc3HomeErrors.has(group.tid)?'Home check failed: '+rc3HomeErrors.get(group.tid):rc3OwnerText(v);
}

function rc3NetworkCurrent(e){return e.kind==='network'&&!e.installedOnly&&bnCatalogKnown&&rc3CatalogScope===rc3Scope(rc3Config)&&e.host===rc3Config?.host&&Number(e.port)===Number(rc3Config?.port);}
let rc3Operation=false;
async function rc3Mount(e,fromRadio=false){
 if(ui.busy||bnBusy||rc3Dirty||rc3Saving||rc3Operation)return;
 const group=rc3Groups().find(g=>g.key===rc3Group);if(!group||!group.sources.some(x=>x.key===e.key))return;
 rc3Operation=true;rc3PaintHome(group);
 let attempted=false;
 try{
  const v=await rc3ReadHome(e.tid);
  if(rc3Group!==group.key||rc3Dirty||rc3Saving||ui.view!=='library')return;
  if(!rc3CanSelect(e,v))throw Error('Source unavailable, title running, or existing Home installation is protected. No changes made.');
  const active=rc3IsActive(e,v);
  if(fromRadio&&active)return;
  if(!active&&(v.owner!=='not_visible'||(e.kind==='local'&&e.game.status==='duplicate'))){
   attempted=await sgSwitch(e.tid,v,e.kind,e.path);return;
  }
  if(!active&&!confirm('Mount '+group.name+' from '+rc3SourceLabel(e)+'? Original sources and saves are kept.'))return;
  attempted=true;
  if(e.kind==='local'){
   const primary=await krakenRequest('GET','/api/state');krakenState=primary;
   const target=primary.games?.find(g=>g.title_id===e.tid&&g.status!=='duplicate');
   if(target?.path!==e.path)throw Error('Local primary source changed; refresh library.');
   await monkeyMountToHome(e.game);return;
  }
  await bnRun(async()=>{const result=await bnReq('install',{path:e.path,force:false});bnStatus(result);report(result.message||'Network Home operation completed.');await bnInstalled();},true);
 }catch(err){report(err.message,true);}
 finally{
  if(attempted){rc3Home.delete(e.tid);try{const after=await rc3ReadHome(e.tid);const active=rc3ActiveEntry(group,after);if(active){rc3Key=active.key;rc3ProfilePinned=false;}else if(after.owner==='not_visible'){rc3Key=e.key;report('No verified Home source yet. A local mount may still be queued; use Check Home status when ready.');}}catch(err){report('Home verification failed: '+err.message,true);}}
  rc3Operation=false;if(rc3Group===group.key&&!rc3Dirty)renderLibrary();
 }
}
async function rc3Remove(e){
 if(ui.busy||bnBusy||rc3Dirty||rc3Saving||rc3Operation)return;
 const group=rc3Groups().find(g=>g.key===rc3Group);if(!group)return;rc3Operation=true;rc3PaintHome(group);
 let attempted=false;
 try{const v=await rc3ReadHome(e.tid);if(rc3Group!==group.key||rc3Dirty||ui.view!=='library')return;if(!rc3IsActive(e,v)||v.running)throw Error('Select the verified active source and close the title first. No Home changes made.');
 if(e.kind==='local'){attempted=true;await monkeyUninstallHome(e.game);return;}
 if(!confirm('Remove network Home registration '+e.tid+'? Source files and saves are kept.'))return;
 attempted=true;await bnRun(async()=>{const result=await bnReq('uninstall',{title_id:e.tid,confirm:e.tid});bnStatus(result);report(result.message||'Network Home removal completed.');await bnInstalled();},true);
 }catch(err){report(err.message,true);}finally{if(attempted){rc3Home.delete(e.tid);try{await rc3ReadHome(e.tid);}catch(err){report('Home verification failed: '+err.message,true);}}rc3Operation=false;if(rc3Group===group.key&&!rc3Dirty)renderLibrary();}
}

async function rc3Rebuild(e){
 if(ui.busy||bnBusy||rc3Dirty||rc3Saving||rc3Operation)return;
 if(e.kind==='local'){await rebuild(e.game);return;}
 if(!rc3NetworkCurrent(e))return report('Browse network library first.',true);
 await bnRun(async()=>{const v=await bnReq('stage',{path:e.path,force:true});bnStatus(v);report(v.message||'Network cache operation completed.');},true);
}
function rc3ProfileSpec(e){
 const tri=[['auto','Auto'],['on','Enabled'],['off','Disabled']];
 return e.kind==='network'?{selects:[['ampr','Network AMPR',[['auto','Auto (0.5.2)'],['0.5.1','0.5.1 Network'],['0.5.2','0.5.2 Network']]],['fakelib','FakeLib',[['auto','Auto (RC1 behavior)'],['full','Full (Kraken filters)'],['off','No game FakeLib overlay']]],['dlc','Bundled DLC modules',[['auto','Preserve RC1 behavior'],['on','Add bundled set if absent'],['off','Do not add']]]],checks:[['playgo','PlayGo Fix'],['force_playgo','Force PlayGo (overrides PlayGo OFF)'],['emulators_only','Emulators only (no game FakeLib overlay)'],['debug','Debug'],['logging','Persistent runtime log'],['reconnect','Reconnect']]}:{selects:[['ampr','AMPR Runtime',amprChoices()],['playgo','PlayGo Stub',tri],['fakelib','DLC / PlayGo emulators in FakeLib',tri],['mode','Management mode',[['preserve','Pause automatic Home registration'],['manual','Manual — Mount to Home when requested'],['managed','Automatic — PKG/FPKG only']]]],checks:[['force_playgo','Force PlayGo Fix'],['emulators_only','Emulators Only (preserve game/backport fakelib)']]};
}
async function rc3RenderProfile(root,e,controls){
 const token=++rc3ProfileToken;root.replaceChildren(node('p','detail-muted','Reading saved source profile…'));
 if(!validKrakenTitle(e.tid)||e.kind==='home'||(e.kind==='network'&&!rc3NetworkCurrent(e))){root.replaceChildren(node('p','detail-muted','Profile unavailable until this source is scanned and verified.'));return;}
 try{
 const net=e.kind==='network';const p=net?(rc3Profiles.get(e.key)||await bnReq('profile',{path:e.path,action:'get'})):(await api({operation:'advanced_settings',source:e.path})).overrides;
 if(net)rc3Profiles.set(e.key,p);
 if(!root.isConnected||token!==rc3ProfileToken||rc3Key!==e.key)return;
 const spec=rc3ProfileSpec(e),form=node('form','rc3-profile'),grid=node('div','setting-grid'),initial={},fields={},help=node('details','rc3-profile-help');help.append(node('summary',null,'About these options'));
 const note=node('p','detail-muted rc3-profile-note','Saved source profile. Changes apply on the next Install / Mount or safe PKG scan.');
 const save=button('Save game settings','primary');save.type='submit';save.disabled=true;
 const setDirty=()=>{rc3Dirty=Object.keys(fields).some(k=>(fields[k].type==='checkbox'?fields[k].checked:fields[k].value)!==initial[k]);save.disabled=!rc3Dirty||rc3Saving;controls(rc3Dirty||rc3Saving);note.textContent=rc3Dirty?'Unsaved changes — save before mounting.':'Saved source profile.';};
 for(const [key,label,opts] of spec.selects){const field=node('div','setting-field'),lab=node('label',null,label),select=node('select','native-select');select.name=key;select.id=lab.htmlFor='rc3-profile-'+key;
 for(const [value,title] of opts){const o=node('option',null,title);o.value=value;if(key==='ampr'&&!net&&e.game.format==='debug_pkg'&&value==='off')o.disabled=true;select.append(o);}
 select.value=p[key]??(key==='mode'?'managed':'auto');if(!select.value)throw Error('Unknown saved '+key+' option');
 if(key==='mode'&&e.game.status==='duplicate')select.disabled=true;
 if(key==='ampr'&&!net&&e.game.format==='debug_pkg'&&select.value==='off')throw Error('PKG requires AMPR; review its saved profile in diagnostics.');
 initial[key]=select.value;fields[key]=select;field.append(lab,select);const hint=sgHint(key,net);hint.textContent=label+': '+hint.textContent;help.append(hint);grid.append(field);}
 for(const [key,label] of spec.checks){const field=node('label','setting-field rc3-check'),input=node('input');input.type='checkbox';input.name=key;input.checked=p[key]===true;initial[key]=input.checked;fields[key]=input;field.append(input,node('span',null,label));const hint=sgHint(key,net);hint.textContent=label+': '+hint.textContent;help.append(hint);grid.append(field);}
 if(!net&&fields.playgo)fields.playgo.addEventListener('change',()=>{if(fields.playgo.value==='off')fields.force_playgo.checked=false;});
 form.addEventListener('change',setDirty);form.append(grid,note,save,help);root.replaceChildren(form);controls(false);
 form.addEventListener('submit',async ev=>{
 ev.preventDefault();if(!rc3Dirty||rc3Saving||ui.busy||bnBusy||rc3Operation||rc3Key!==e.key)return;
 rc3Saving=true;save.disabled=true;controls(true);
 try{const changes={};for(const [k,f] of Object.entries(fields)){if(f.disabled)continue;const val=f.type==='checkbox'?f.checked:f.value;if(val!==initial[k])changes[k]=val;}
 if(!net&&changes.playgo==='off')changes.force_playgo=false;
 const out=net?await bnReq('profile',{path:e.path,action:'save',...changes}):await api({operation:'set_source_advanced',source:e.path,settings:changes});
 if(!net&&out?.saved!==true)throw Error('Profile save not confirmed');
 const saved=net?out:out.profile;if(net)rc3Profiles.delete(e.key);if(!saved||Object.keys(changes).some(k=>saved[k]!==changes[k]))throw Error('Saved profile differs from requested values; review settings');if(net)rc3Profiles.set(e.key,saved);
 for(const [k,f] of Object.entries(fields)){if(f.disabled)continue;const val=saved[k];if(val!==undefined){if(f.type==='checkbox')f.checked=val===true;else f.value=val;}initial[k]=f.type==='checkbox'?f.checked:f.value;}
 report('Source profile saved.');
 }catch(err){report(err.message,true);}finally{rc3Saving=false;setDirty();}
 });
 }catch(err){if(root.isConnected&&token===rc3ProfileToken){root.replaceChildren(node('p','message-box error','Profile unavailable: '+err.message));}}
}
function renderDetails(){
 const box=$('source-details'),sel=rc3Current();
 if((rc3Dirty||rc3Saving)&&box.dataset.sourceKey===rc3Key)return;
 box.replaceChildren();box.dataset.sourceKey=rc3Key||'';
 if(!sel){box.append(node('h3','detail-title','Choose a title'));return;}
 const {group,entry:e}=sel;
 box.append(node('h3','detail-title',group.name),node('p','detail-muted',group.tid||'Title ID not verified'));
 const sources=node('div','rc3-source-group');sources.append(node('h3',null,'Active Home source'),node('p','detail-muted','Select a source to mount it after confirmation. Only a verified Home registration is marked.'));
 for(const item of group.sources){const label=node('label','rc3-source'),radio=node('input');radio.type='radio';radio.name='rc3-source';radio.checked=rc3IsActive(item,rc3Home.get(group.tid));radio.dataset.sourceKey=item.key;radio.disabled=!!(ui.busy||bnBusy||rc3Saving||rc3Dirty||rc3Operation||!rc3CanSelect(item,rc3Home.get(group.tid)));radio.addEventListener('change',()=>{rc3PaintHome(group);void rc3Mount(item,true);});const desc=node('span');desc.append(node('b',null,rc3SourceLabel(item)+' · '+rc3Format(item)),node('small',null,[item.game.version?'Version '+item.game.version:'',item.installedOnly?'Installed record — browse to edit profile':'',rc3IsActive(item,rc3Home.get(group.tid))?'Verified Home source':''].filter(Boolean).join(' · ')||'Available in last catalog'),node('small',null,item.path));label.append(radio,desc);sources.append(label);}box.append(sources);
 const status=node('p','rc3-home-status detail-muted',rc3HomeErrors.has(group.tid)?'Home check failed: '+rc3HomeErrors.get(group.tid):rc3OwnerText(rc3Home.get(e.tid)));box.append(status);
 const profile=node('div'),profileSelect=node('select','native-select'),profileLabel=node('label','detail-muted','Settings for source');profileSelect.id=profileLabel.htmlFor='rc3-settings-source';
 for(const item of group.sources){const o=node('option',null,rc3SourceLabel(item)+' · '+rc3Format(item)+' · '+item.path);o.value=item.key;profileSelect.append(o);}profileSelect.value=e.key;profileSelect.disabled=group.sources.length<2||ui.busy||bnBusy||rc3Operation;profileSelect.onchange=()=>{rc3Choose(group.key,profileSelect.value);if(profileSelect.isConnected)profileSelect.value=rc3Key;};box.append(node('h3',null,'Game settings'),profileLabel,profileSelect,profile);
 const actions=node('div','action-stack'),mount=button(e.kind==='network'?'Mount from Network':'Mount to Home','primary',()=>void rc3Mount(e)),cache=button('Rebuild cache','secondary',()=>void rc3Rebuild(e)),remove=button('Uninstall from Home','secondary',()=>void rc3Remove(e));
 const controls=blocked=>{const busy=blocked||ui.busy||bnBusy||rc3Operation||!isNative()||!validKrakenTitle(e.tid);mount.disabled=busy||!rc3CanSelect(e,rc3Home.get(e.tid));cache.disabled=busy||e.kind==='home'||(e.kind==='local'&&e.game.status==='duplicate')||(e.kind==='network'&&!rc3NetworkCurrent(e));remove.disabled=busy||!rc3IsActive(e,rc3Home.get(e.tid));rc3PaintHome(group);};
 controls(true);actions.append(mount,cache,remove);
 const check=button('Check Home status','secondary',()=>{if(!rc3Dirty&&!rc3Saving)void rc3CheckSelected(group,true);else report('Save game settings first.',true);});
 check.disabled=!validKrakenTitle(e.tid);
 const diagnostics=node('details'),diag=node('div','sg-panel');diagnostics.append(node('summary',null,'Advanced Home diagnostics'),button('Inspect sources / storage','secondary',()=>{if(!rc3Dirty&&!rc3Saving)void sgRender(diag,e.tid,e.kind==='local'?e.path:null,true);}),diag);
 box.append(actions,check,diagnostics);
 if(e.kind==='home'||e.installedOnly){controls(false);profile.append(node('p','detail-muted','No scanned editable source. Browse or rescan to locate its files.'));}
 else void rc3RenderProfile(profile,e,controls);
 if(ui.view==='library'&&!rc3Operation&&!ui.busy&&!bnBusy&&!rc3Dirty)void rc3CheckSelected(group);
}
function renderLibrary(keepDetails=false){
 const all=rc3Groups();rc3Current(all);const grid=$('game-grid'),items=filteredItems();$('game-count').textContent='('+all.length+')';$('filter-count').textContent='Showing '+items.length+' of '+all.length+' titles';grid.replaceChildren();
 if(!items.length){grid.append(node('div','empty',all.length?'No matches':'No titles found. Rescan local storage or browse network.'));}
 else for(const item of items)grid.append(makeCard(item));
 if(keepDetails!==true||$('source-details').dataset.sourceKey!==rc3Key)renderDetails();
}

function renderSlot(){const card=$('slot-card'),slot=activeSlot();card.replaceChildren();const symbol=append(node('div','slot-icon'),icon('disc')),body=node('div');if(!slot){append(body,node('h2',null,'Automatic Home registration'),node('p',null,'PKG/FPKG register automatically unless paused. Folder games are manual only. Actual installed files are protected.'));}else{append(body,node('h2',null,slot.title_id||'Unverified title'),node('p',null,'Stage: '+String(slot.stage||'unknown').replace(/_/g,' ')+(slot.running?' · game running':'')));if(slot.problem)body.appendChild(node('p',null,'Attention: '+slot.problem));}append(card,symbol,body);$('launch-active').disabled=ui.busy||!isNative()||!slot||slot.stage!=='home_registered';$('unmount').disabled=ui.busy||!isNative()||!slot||slot.stage==='needs_recovery'||slot.running;$('recover').disabled=ui.busy||!isNative()||!slot||slot.stage!=='needs_recovery';$('home-metric').textContent=slot?.stage==='home_registered'?'Yes':slot?'No':homeEvidence(selectedGame())?.registered?'Registered':'—';$('active-metric').textContent=slot?.title_id||'None';$('hero-title').textContent=slot?'Your virtual drive is in use.':'One library. Kraken powered.';$('hero-description').textContent=slot?`${slot.title_id} · ${String(slot.stage).replace(/_/g,' ')}. Choose another title to switch safely.`:'Kraken automatically registers PKG/FPKG; folders are detected only. Install to Home is manual for folders.';}
function submitForm(form){if(typeof form.requestSubmit==='function')form.requestSubmit();else form.dispatchEvent(new Event('submit',{cancelable:true}));}
function settingsForm(values,overrides){const form=node('form');form.noValidate=true;const fields=node('div','setting-grid');for(const [key,label] of fieldDefs.filter(([key])=>overrides||key!=='ampr')){const wrap=node('div','setting-field');const title=node('label',null,label);const id='setting-'+(overrides?'source-':'global-')+key;title.htmlFor=id;const select=node('select');select.id=id;select.name=key;if(overrides){const option=node('option',null,'Inherit global');option.value='';select.append(option);}for(const value of key==='cache'?cacheModes:modes){const option=node('option',null,value==='auto'?'Auto':value==='keep'?'Keep existing':value==='rebuild'?'Rebuild':value[0].toUpperCase()+value.slice(1));option.value=value;select.append(option);}select.value=values[key]??(overrides?'':'auto');append(wrap,title,select);fields.append(wrap);}
form.append(fields);const notes=node('p','disclaimer','AMPR activation is per game. Its default runtime version is set in Kraken engine settings.');form.append(notes);const read=()=>{const data={};for(const [key] of fieldDefs.filter(([key])=>overrides||key!=='ampr')){const v=form.elements.namedItem(key).value;data[key]=v||null;}return data;};return {form,read,disable:disabled=>{for(const field of form.querySelectorAll('select,input'))field.disabled=disabled;}};}
async function loadSettings(){const root=$('global-form');try{const result=await api({operation:'advanced_settings',source:null});ui.global=result.global;root.replaceChildren();const group=settingsForm(result.global,false),submit=button('Save global defaults','primary');submit.disabled=!canChangeSettings();group.disable(!canChangeSettings());const bar=node('div','form-actions');bar.append(submit);group.form.append(bar);group.form.addEventListener('submit',async e=>{e.preventDefault();if(!canChangeSettings())return;await action('Saving global settings',async()=>{await api({operation:'set_global_advanced',settings:group.read()});await loadSettings();return 'Global defaults saved.';});});submit.addEventListener('click',()=>submitForm(group.form));root.append(group.form);if(activeSlot())root.append(node('p','disclaimer','Settings are locked while the virtual slot is occupied.'));}catch(e){root.replaceChildren(node('div','message-box error',e.message));}}
function openDialog(title,caption){$('dialog-title').textContent=title;$('dialog-caption').textContent=caption;$('dialog-content').replaceChildren();$('dialog-layer').classList.add('open');$('dialog-layer').setAttribute('aria-hidden','false');$('dialog-close').focus();}
function closeDialog(){$('dialog-layer').classList.remove('open');$('dialog-layer').setAttribute('aria-hidden','true');}
async function showGameSettings(game){
 openDialog(game.name,'KRAKEN / MONKEY GAME POLICY');const root=$('dialog-content');
 if(!validKrakenTitle(game.title_hint)){root.append(node('div','message-box error','Valid Title ID required.'));return;}
 root.append(node('p','disclaimer','PKG/FPKG are automatic by default. Folders are always manual, regardless of saved management mode. Actual installed files remain protected.'));
 try{
  const data=await api({operation:'advanced_settings',source:game.source});
  if(!$('dialog-layer').classList.contains('open'))return;
  const p=data.overrides||{};const form=node('form');const grid=node('div','setting-grid');
  const entries=[
   ['mode','Management mode',[['preserve','Pause automatic Home registration'],['manual','Manual — Mount to Home when requested'],['managed','Automatic — PKG/FPKG only']]],
   ['ampr','AMPR Runtime',amprChoices()],
   ['fakelib','DLC / PlayGo emulators in FakeLib',[['auto','Auto'],['on','Enabled'],['off','Disabled']]],
   ['playgo','PlayGo stub',[['auto','Auto'],['on','Enabled'],['off','Disabled']]],
  ];
  for(const [name,label,options] of entries){
   const field=node('div','setting-field');const lab=node('label',null,label);lab.htmlFor='monkey-'+name;
   const select=node('select');select.id=lab.htmlFor;select.name=name;select.className='native-select';
   for(const [value,text] of options){const opt=node('option',null,text);opt.value=value;select.append(opt);}
   select.value=p[name]||'auto';if(name==='playgo')select.addEventListener('change',()=>{if(select.value==='off'){const f=form.elements.namedItem('force_playgo');if(f)f.checked=false;}});if(name==='mode'&&game.status==='duplicate')select.disabled=true;if(name==='ampr'&&game.format==='debug_pkg'){select.querySelector('option[value="off"]').disabled=true;if(select.value==='off')select.value='auto';}
   append(field,lab,select,sgHint(name));grid.append(field);
  }
  for(const [name,label] of [['emulators_only','Emulators Only (preserve game/backport fakelib)'],['force_playgo','Force PlayGo Fix']]){
   const field=node('label','setting-field');field.style.display='flex';field.style.gap='12px';
   const input=node('input');input.type='checkbox';input.name=name;input.checked=!!p[name];append(field,input,node('span',null,label),sgHint(name));grid.append(field);
  }
  form.append(grid);form.append(node('p','disclaimer','Home status: '+(p.ownership||'unknown')+'. Compatibility options are saved per source. Home management mode is shared by Title ID. Saved settings are not proof of the active runtime. PKG settings apply on a safe scan pass; folder settings apply on the next manual request. PKG requires AMPR.'));
  const bar=node('div','form-actions');const save=button('Save game settings','primary');save.type='submit';
  const cancel=button('Cancel','secondary',closeDialog);bar.append(save,cancel);form.append(bar);root.append(form);
  form.addEventListener('submit',async e=>{e.preventDefault();if(save.disabled)return;save.disabled=true;
   try{
    const fields={};for(const [name] of entries)fields[name]=form.elements.namedItem(name).value;
    for(const name of ['emulators_only','force_playgo'])fields[name]=form.elements.namedItem(name).checked;
    // Send only edits; never overwrite a mode changed since the dialog opened.
    for(const key of Object.keys(fields)){if(fields[key]===p[key])delete fields[key];
    if(fields.playgo==='off')fields.force_playgo=false;}
    const r=await api({operation:'set_source_advanced',source:game.source,settings:fields});
    if(!r.saved)throw Error('Profile save not confirmed');
    closeDialog();if(typeof renderDetails==='function')renderDetails();report('Profile saved. No forced cache rebuild; folder settings apply on the next explicit Install or Rebuild.');
   }catch(e){report(e.message||String(e),true);root.append(node('div','message-box error',e.message||String(e)));}
   finally{save.disabled=false;}
  });
 }catch(e){root.append(node('div','message-box error',e.message));}
}

// MONKEY_RUNTIME_MODULES_BRAND_V3: live Kraken modules. Not a dynamic plugin manager.
async function loadModules(){
 const area=$('module-list');if(!area)return;
 area.replaceChildren(node('p','detail-muted','Reading live Kraken AMPR and module policy…'));
 try{
  const [ampr,settings,state]=await Promise.all([
   krakenRequest('GET','/api/ampr'),
   krakenRequest('GET','/api/settings'),
   krakenRequest('GET','/api/state')
  ]);
  const kind=(ampr&&typeof ampr.kind==='string')?ampr.kind:'unreported';
  const version=(ampr&&typeof ampr.version==='string'&&ampr.version)?(' · '+ampr.version):'';
  const amprReady=kind!=='missing'&&kind!=='unreported';
  const canConfigure=!!settings&&typeof settings==='object';
  const running=Array.isArray(state.running)?state.running:[];
  ui.modules=[{kind:'ampr'},{kind:'dlc_emu'},{kind:'pgo_stub'}];
  ui.moduleError=null;
  $('module-count').textContent='3 built-in';
  $('ampr-count').textContent=amprReady?'Available':'Check status';
  $('inject-count').textContent='Not measured';
  $('system-modules').textContent='Built-in · live API';
  area.replaceChildren();
  function row(title,subtitle,tag){
   const wrap=node('div','module');
   const body=node('div','module-body');
   append(body,node('b',null,title),node('small',null,subtitle));
   append(wrap,node('div','module-avatar',title==='AMPR'?'AM':title==='PlayGo'?'PG':'DL'),body,node('span','module-tag',tag));
   area.append(wrap);
  }
  row('AMPR','AUTO slot: '+kind+version+'. Embedded pins: 0.5.0 / 0.5.1. Settings default: '+(settings.ampr_version||'auto')+'. Game pins override it. PKG requires AMPR.',amprReady?'REPORTED':'CHECK');
  row('PlayGo','pgo_stub is bundled with Kraken; global emulator policy: '+(settings.add_emulators?'Enabled':'Disabled')+'. Per-game exclusions: '+(Array.isArray(settings.playgo_off)?settings.playgo_off.length:0)+'. Runtime injection is not verified here.','BUILT-IN');
  row('DLC emulation','dlc_emu is bundled with Kraken; global emulator policy: '+(settings.add_emulators?'Enabled':'Disabled')+'. Game-specific requirements decide usage; no plugin installation endpoint.','BUILT-IN');
  const desc=node('div','panel');desc.append(node('h2',null,'Runtime module controls'));
  desc.append(node('p',null,'This page shows compiled-in emulator components and live Kraken settings. It is not a plugin installer. Whether a library was loaded into a particular game process cannot be confirmed from this API.'));
  const btns=node('div','form-actions');
  const settingsBtn=button('Open Kraken engine settings','primary',()=>setView('advanced'));
  const refreshBtn=button('Refresh status','secondary',()=>void loadModules());
  const updateBtn=button('Update AMPR now','secondary',()=>{
   if(!confirm('Check for newer AMPR now? This uses Kraken’s original updater.'))return;
   void action('Updating AMPR',async()=>{const message=await monkeyRawRequest('POST','/api/ampr/update');await loadModules();return message||'AMPR updater completed';});
  });
  updateBtn.disabled=!canConfigure||running.length>0;
  append(btns,settingsBtn,refreshBtn,updateBtn);desc.append(btns);area.append(desc);
 }catch(e){
  ui.modules=[];ui.moduleError=e.message;
  area.replaceChildren(node('div','message-box error','Live Kraken module status unavailable: '+e.message));
  $('module-count').textContent='Unknown';$('ampr-count').textContent='Unknown';
  $('inject-count').textContent='Not measured';$('system-modules').textContent='Status unavailable';
 }
}

async function loadMenu(){const menu=await api({operation:'menu'});monkeyLastSignature=JSON.stringify(menu.items);ui.menu=menu;rc3Current();$('system-generation').textContent=String(menu.generation??'—');$('system-sources').textContent=String(menu.items.length);renderLibrary();renderSlot();}
async function action(label,fn){if(ui.busy)return;ui.busy=true;document.body.setAttribute('aria-busy','true');report(label+'…');renderDetails();renderSlot();try{const message=await fn();report(message||'Operation completed.');}catch(e){report((e&&e.message)||'Unknown operation failure.',true);}finally{ui.busy=false;document.body.removeAttribute('aria-busy');try{await loadMenu();}catch(e){report('Could not refresh after operation: '+e.message,true);}renderDetails();renderSlot();}}
async function activate(game){if(!isNative())return report('Native PS5 runtime is not connected. Mount disabled.',true);if(activeSlot()?.running)return report('Cannot switch while game is running.',true);if(activeSlot()?.stage==='needs_recovery')return report('Recover the uncertain virtual slot before switching.',true);if(activeSlot()&&!ownedBy(game.source)){openDialog('Switch virtual game?','CONFIRM GAME CHANGE');const p=node('p',null,'The existing Monkey-managed virtual game will be safely released before selecting '+game.name+'. Original files, installed games and saves are not deleted.');const bar=node('div','form-actions');append(bar,button('Switch game','primary',async()=>{closeDialog();await doActivate(game);}),button('Cancel','secondary',closeDialog));$('dialog-content').append(p,bar);return;}await doActivate(game);}
async function doActivate(game){await action('Kraken scan for '+game.name,async()=>{const next=await api({operation:'activate',source:game.source});return next.queued?'Kraken rescan queued for '+next.title_id+'; check status until ready.':'Kraken reports '+next.title_id+' ready; launch from PS5 Home.';});}
async function launchExisting(game){if(!isNative()||!game.title_hint||activeSlot())return report('An existing registered Title ID and an empty Monkey slot are required.',true);openDialog('Launch registered game?','NO MOUNT · SYSTEM LAUNCH');const root=$('dialog-content');root.append(node('p',null,'PS5 will attempt to launch its EXISTING registered title '+game.title_hint+'. This does not mount '+game.name+' from the selected source and does not register a new game.'));const bar=node('div','form-actions');bar.append(button('Request launch','primary',async()=>{closeDialog();await action('Requesting PS5 launch',async()=>{const r=await api({operation:'launch_existing',source:game.source});if(!r.request_accepted)throw Error('PS5 did not accept launch request.');return 'PS5 accepted launch request for '+r.title_id+' (code '+r.system_code+'). Game process not yet verified.';});}),button('Cancel','secondary',closeDialog));root.append(bar);}
async function rebuild(game){if(!isNative()||!game.title_hint||activeSlot())return report('Native runtime, verified Title ID and an empty slot are required.',true);await action('Rebuilding '+game.name+' cache',async()=>{const result=await api({operation:'rebuild_cache',source:game.source,title_id:game.title_hint});return 'Cache: '+JSON.stringify(result.events||[]);});}
async function rescan(){if(rc3Dirty||rc3Saving)return report('Save game settings first.',true);await action('Rescanning library',async()=>{await api({operation:'refresh',roots:[]});return 'Kraken rescan queued. Use Refresh library to check results.';});await rc3RefreshNetwork();rc3Home.clear();rc3HomeErrors.clear();await rc3InitialHome();}
$('rescan').onclick=rescan;const refreshLibrary=button('Refresh library','secondary',async()=>{if(rc3Dirty||rc3Saving||ui.busy||bnBusy)return report('Finish the current operation or save game settings first.',true);try{rc3Home.clear();rc3HomeErrors.clear();await loadMenu();await rc3RefreshNetwork();await rc3InitialHome();}catch(e){report(e.message,true);}});$('rescan').before(refreshLibrary);
$('launch-active').onclick=async()=>{if(!isNative()||activeSlot()?.stage!=='home_registered')return;
 await action('Requesting launch of Monkey-managed game',async()=>{
  const r=await api({operation:'launch_active'});
  if(!r.request_accepted)throw Error('PS5 did not accept the launch request.');
  return 'Launch request accepted for '+r.title_id+' (0x'+(r.system_code>>>0).toString(16)+'). Verify the game actually starts on the console.';
 });};
$('unmount').onclick=async()=>{if(!isNative()||!activeSlot())return;await action('Unmounting virtual game',async()=>{await api({operation:'deactivate'});return 'Virtual game released.';});};
$('recover').onclick=async()=>{if(!isNative()||!activeSlot())return;await action('Recovering virtual slot',async()=>{await api({operation:'recover_slot'});return 'Virtual slot safely recovered.';});};
$('check-home-journal').onclick=async()=>{
 const box=$('home-journal-result');box.textContent='Checking PS5 Home journal (read-only)…';
 try{const data=await krakenRequest('GET','/api/state');
 box.textContent=JSON.stringify({running:data.running,waiting:data.waiting,busy:data.busy,games:data.games?.map(g=>({title_id:g.title_id,status:g.status,error:g.error,path:g.path})),log:data.log},null,2);}
 catch(e){box.textContent='Home status UNKNOWN: '+e.message+'; no registration should be attempted.';}
};
$('search').oninput=renderLibrary;$('format-filter').onchange=renderLibrary;
document.querySelectorAll('[data-view]').forEach(btn=>btn.addEventListener('click',()=>setView(btn.dataset.view)));
$('dialog-close').onclick=closeDialog;$('dialog-layer').addEventListener('click',e=>{if(e.target===$('dialog-layer'))closeDialog();});document.addEventListener('keydown',e=>{if(e.key==='Escape')closeDialog();});
// Controller-friendly navigation. D-pad moves between visible controls; Cross activates;
// Circle closes a dialog; R1/L1 switch screens. Does not require PS5-specific APIs.
const padOld=new Map();let lastPadTick=0;
function moveFocus(dir){const controls=[...document.querySelectorAll('button:not(:disabled),input:not(:disabled),select:not(:disabled)')].filter(el=>{const r=el.getBoundingClientRect();return r.width>0&&r.height>0&&getComputedStyle(el).visibility!=='hidden'});if(!controls.length)return;const current=document.activeElement;let index=controls.indexOf(current);if(index<0)index=0;else index=(index+(dir>0?1:-1)+controls.length)%controls.length;controls[index].focus({preventScroll:false});}
function pollGamepad(t){if(t-lastPadTick>95){lastPadTick=t;try{const list=navigator.getGamepads?.()||[];for(let p=0;p<list.length;p++){const pad=list[p];if(!pad)continue;const prior=padOld.get(p)||[];const down=i=>!!pad.buttons[i]?.pressed;for(const i of [0,1,4,5,12,13,14,15]){if(down(i)&&!prior[i]){if(i===0){if(document.activeElement?.click)document.activeElement.click();}else if(i===1)closeDialog();else if(i===12||i===14)moveFocus(-1);else if(i===13||i===15)moveFocus(1);else if(i===4||i===5){const keys=Object.keys(names);setView(keys[(keys.indexOf(ui.view)+(i===5?1:keys.length-1))%keys.length]);}}}padOld.set(p,pad.buttons.map(b=>!!b.pressed));}}catch(_){}}requestAnimationFrame(pollGamepad);}if(typeof navigator.getGamepads==='function')requestAnimationFrame(pollGamepad);
(async()=>{await loadMeta();updateStatus();try{await loadMenu();}catch(e){report('Library unavailable: '+e.message,true);$('game-grid').replaceChildren(node('div','empty','Library could not be loaded.'));}await loadModules();await rc3RefreshNetwork(true);await rc3InitialHome();})().catch(e=>report(e.message,true));

// MONKEY_031_LIVE_STATUS: passive polling of the same Kraken runtime.
let monkeyStatusRequest=false;
let monkeyLastSignature='';
async function monkeyRefreshStatus(){
 if(monkeyStatusRequest || ui.busy || document.hidden)return;
 monkeyStatusRequest=true;
 try{
  const menu=await api({operation:'menu'});
  const signature=JSON.stringify(menu.items);
  if(signature!==monkeyLastSignature){
   monkeyLastSignature=signature;
   const focused=!!document.activeElement?.closest?.('#game-grid');
   const oldSelected=selectedGame();
   ui.menu=menu;
   if(!menu.items.some(item=>item.source===ui.selection))ui.selection=menu.items[0]?.source||null;
   $('system-sources').textContent=String(menu.items.length);
   renderLibrary(!!oldSelected&&JSON.stringify(oldSelected)===JSON.stringify(selectedGame()));renderSlot();
   if(focused){const item=document.querySelector('#game-grid .game-card.selected');if(item)item.focus({preventScroll:true});}
   void fetchHomeForSelected(true);
  }
  const state=krakenState||{};
  if(state.monkey_version&&state.monkey_version!==monkeyVersion){$('monkey-version').textContent='UI v'+monkeyVersion+' / runtime v'+state.monkey_version;$('monkey-version').title='Reload page to update cached UI';}
  // Home source status is queried only by explicit actions.
  // No per-title SourceGuard polling.
  let text='Kraken scan idle. Check the PS5 Home registration evidence for a selected game.';
  if(state.waiting)text='Kraken WAITING: '+state.waiting+'. Home operations have not started.'+((state.paused||state.engine_stopped)?' '+sgPauseReason(state)+'.':'');
  else if(state.engine_stopped)text='Engine stopped by user. Read-only inspection remains available.';
  else if(state.paused)text='Scan and registration paused: '+sgPauseReason(state);
  else if(state.busy)text='Kraken is scanning, caching or registering games.';
  else {
   const fail=menu.items.filter(g=>g.status==='error');
   if(fail.length)text=fail.length+' title(s) report an error. See System diagnostics for Kraken log.';
  }
  $('system-explain').textContent=text;
 }catch(e){$('system-explain').textContent='Kraken live status unavailable: '+e.message;}
 finally{monkeyStatusRequest=false;}
}
// RC3: no recurring library or SourceGuard status polling.

// MONKEY_OWNED_CACHE_V2: real Kraken settings, owner-only maintenance.
const krakenFields=[
 ['add_emulators','DLC and PlayGo emulators','bool','Bundle only when the game needs them.'],
 ['ampr_version','Default AMPR runtime','ampr-version','Only selects the version when AMPR is enabled. Explicit game choices win.'],
 ['ampr_auto_update','Check AMPR updates automatically','bool','Updates AUTO only. Pinned versions remain unchanged.'],
 ['backports','Enable backport detection','bool','Use sidecar backports for selected games.'],
 ['scan_interval_seconds','Scan interval (seconds)','num','1–3600 seconds.'],
 ['stability_wait_seconds','Wait for file copies (seconds)','num','0–3600; do not index incomplete transfers.'],
 ['low_space_gb','Low-space warning (GiB)','num','Warning threshold, not a deletion limit.'],
 ['auto_remove_delay_seconds','Missing source delay (seconds)','num','Automatic removals are forcibly disabled by Monkey.'],
 ['notify','PS5 notifications','bool','Show system messages.'],
 ['log','Write Kraken log','bool','Useful for launch diagnostics.'],
 ['debug','Extra kernel diagnostics','bool','May generate larger log files.'],
];
function labeledInput(title,id,kind,desc,value){
 const field=node('div','setting-field');const lab=node('label',null,title);lab.htmlFor=id;
 const input=kind==='ampr-version'?node('select','native-select'):kind==='textarea'?node('textarea'):node('input');input.id=id;input.name=id;
 if(kind==='bool'){input.type='checkbox';input.checked=!!value;input.style.width='20px';input.style.height='20px';}
 else if(kind==='ampr-version'){for(const [v,t] of [['auto','AUTO — existing updater'],['0.5.0','AMPR 0.5.0'],['0.5.1','AMPR 0.5.1']]){const opt=node('option',null,t);opt.value=v;input.append(opt);}input.value=value||'auto';}
 else if(kind==='num'){input.type='number';input.min='0';input.step='1';input.value=String(value??0);}
 else {input.rows=kind==='textarea'?4:2;input.value=String(value||'');}
 input.style.background='#0c1626';input.style.color='#f2f5ff';input.style.border='1px solid #364868';input.style.borderRadius='10px';input.style.padding='10px';input.style.width=kind==='bool'?'20px':'100%';
 append(field,lab,input,node('small',null,desc));return field;
}
function monkeyFolderRootEditor(rootsField){
 const input=rootsField.querySelector('textarea');
 if(!input)throw Error('Scan roots form missing');
 const holder=node('div','scan-root-editor');const title=node('b',null,'Scan folders · quick editor');
 const intro=node('p','detail-muted','Add an absolute PS5 path, then press Save Kraken settings. When the list is empty, Kraken uses default scan roots.');
 const list=node('div','scan-root-list');const row=node('div','scan-root-actions');
 const entry=node('input');entry.type='text';entry.placeholder='/data/PlayStation/PS5';entry.setAttribute('aria-label','New scan folder path');
 const add=button('Add folder','secondary',()=>{
  const path=entry.value.trim();
  if(!path.startsWith('/')||path.includes('..'))return report('Enter a valid absolute PS5 path.',true);
  const paths=input.value.split(/\r?\n/).map(p=>p.trim()).filter(Boolean);
  if(!paths.includes(path))paths.push(path);
  input.value=paths.join('\n');entry.value='';renderRoots();
 });add.type='button';row.append(entry,add);
 function renderRoots(){list.replaceChildren();const paths=input.value.split(/\r?\n/).map(p=>p.trim()).filter(Boolean);
  if(!paths.length)list.append(node('p','detail-muted','Kraken default roots active.'));
  paths.forEach(path=>{const r=node('div','scan-root-line');r.append(node('code',null,path));
   const remove=button('Remove','ghost',()=>{const current=input.value.split(/\r?\n/).map(s=>s.trim()).filter(s=>s&&s!==path);input.value=current.join('\n');renderRoots();});
   remove.type='button';r.append(remove);list.append(r);});
 }
 input.addEventListener('input',renderRoots);
 holder.append(title,intro,row,list);
 const presets=node('div','scan-root-actions');
 ['/data/homebrew','/data/etaHEN/games','/mnt/usb0'].forEach(path=>{
  const b=button('＋ '+path,'ghost',()=>{entry.value=path;add.click();});b.type='button';presets.append(b);
 });holder.append(presets);
 rootsField.append(holder);renderRoots();
}
async function loadKrakenEngineSettings(){
 const area=$('kraken-engine-settings');if(!area)return;
 area.replaceChildren(node('p','detail-muted','Reading live Kraken v0.3.1 configuration…'));
 try{
  const [original,depthResp]=await Promise.all([
    krakenRequest('GET','/api/settings'),krakenRequest('GET','/api/monkey/scan-depth')
  ]);krakenSettings=original;
  const form=node('form');form.dataset.initialScanDepth=String(depthResp.depth);const grid=node('div','setting-grid');
  grid.append(labeledInput('Folder scan depth (1–5)','k-monkey-depth','num',
    'Default 3. Scans PKG/FPKG and complete game folders; maximum 12,000 entries per pass.',depthResp.depth));
  const roots=labeledInput('Scan paths (one absolute path per line)','k-scanpath','textarea',
    'Empty = Kraken defaults. Explicit paths replace the defaults; include /data and other desired folders.',(original.scanpath||[]).join('\n'));
  roots.classList.add('scan-path-field');grid.append(roots);monkeyFolderRootEditor(roots);
  for(const [key,title,type,help] of krakenFields){
    const value=original[key];const field=labeledInput(title,'k-'+key,type,help,value);
    if(key==='auto_remove_delay_seconds')field.querySelector('input').disabled=true;
    grid.append(field);
  }
  const playgo=labeledInput('PlayGo off: title IDs (one per line)','k-playgo_off','textarea',
    'Kraken native per-title PlayGo suppression; preserved as real config.toml setting.',(original.playgo_off||[]).join('\n'));
  grid.append(playgo);form.append(grid);
  form.append(node('p','disclaimer','Safety: auto_remove_missing is permanently OFF in Monkey mode. Saving settings does not adopt or modify PS5Upload titles.'));
  const bar=node('div','form-actions');const submit=button('Save Kraken settings','primary');submit.type='submit';
  const reload=button('Reload from PS5','secondary',()=>void loadKrakenEngineSettings());bar.append(submit,reload);form.append(bar);
  form.addEventListener('submit',async e=>{
   e.preventDefault();if(ui.busy)return;
   await action('Saving native Kraken settings',async()=>{
    const settings={...original};
    settings.scanpath=form.elements.namedItem('k-scanpath').value.split(/\r?\n/).map(s=>s.trim()).filter(Boolean);
    if(settings.scanpath.some(s=>!s.startsWith('/')))throw Error('Scan paths must be absolute.');
    settings.playgo_off=form.elements.namedItem('k-playgo_off').value.split(/\r?\n/).map(s=>s.trim()).filter(Boolean);
    for(const [key,,type] of krakenFields){
     const el=form.elements.namedItem('k-'+key);
     settings[key]=type==='bool'?el.checked:type==='ampr-version'?el.value:Number(el.value);
     if(type==='num'&&(!Number.isSafeInteger(settings[key])||settings[key]<0))throw Error(key+': invalid integer');
    }
    settings.auto_remove_missing=false;
    const scanDepth=Number(form.elements.namedItem('k-monkey-depth').value);
    if(!Number.isSafeInteger(scanDepth)||scanDepth<1||scanDepth>5)throw Error('Scan depth must be 1–5.');
    const depthChanged=scanDepth!==Number(form.dataset.initialScanDepth);
    // A settings form that did not edit the version must not reset a newer selection.
    if(settings.ampr_version===(original.ampr_version||'auto'))delete settings.ampr_version;
    await krakenRequest('POST','/api/settings',settings);
    const confirmed=await krakenRequest('GET','/api/settings');
    krakenSettings=confirmed;original.ampr_version=confirmed.ampr_version||'auto';
    form.elements.namedItem('k-ampr_version').value=original.ampr_version;
    if(depthChanged){
     let depthSaved=false;
     for(let attempt=0;attempt<6;attempt++){
      try{await krakenRequest('POST','/api/monkey/scan-depth',{depth:scanDepth});depthSaved=true;break;}
      catch(err){
       if(!String(err.message||err).includes('409'))throw err;
       if(attempt<5)await new Promise(resolve=>setTimeout(resolve,750*(attempt+1)));
      }
     }
     if(!depthSaved)throw Error('Scan folders and other settings saved. Depth was NOT changed because the scanner stayed busy; retry only the depth later.');
     form.dataset.initialScanDepth=String(scanDepth);
    }
    return 'Kraken v0.3.1 settings saved. Original library sources remain protected.';
   });
  });
  const maintenance=node('div','form-actions');
  maintenance.style.marginTop='18px';
  const rebuildAll=button('Rebuild all PKG/FPKG caches','secondary',()=>void action('Queueing cache rebuild',async()=>{
   await krakenRequest('POST','/api/rebuild-all');
   return 'Rebuild queued for PKG/FPKG games.';
  }));
  rebuildAll.type='button';
  const purgeOwned=button('Purge generated PKG/FPKG caches','ghost',()=>{
   if(!confirm('Purge generated cache files? Cache-generated files may be deleted. Games and savedata are not intentionally removed. Continue?'))return;
   void action('Queueing protected Kraken cache purge',async()=>{
    await krakenRequest('POST','/api/purge');
    return 'PKG/FPKG cache purge queued.';
   });
  });
  purgeOwned.type='button';
  maintenance.append(rebuildAll,purgeOwned);
  form.append(maintenance,node('p','disclaimer','Home ownership is not required. Purge is limited to generated cache files.'));
  area.replaceChildren(form);
 }catch(e){area.replaceChildren(node('div','message-box error','Kraken settings unavailable: '+e.message));}
}
async function monkeyUninstallHome(game){
 if(!game||game.status==='duplicate'||!validKrakenTitle(game.title_hint)||!isNative()||ui.busy)return;
 if(!confirm('Uninstall '+game.name+' ('+game.title_hint+') from PS5 Home? Console-installed packages are protected by a preflight check. Original library sources and saves are not explicitly deleted. Close the game first. Continue?'))return;
 await action('Uninstalling Home registration',async()=>{
  const id=game.title_hint;
  const r=await krakenRequest('POST','/api/monkey/uninstall-home/'+encodeURIComponent(id),{confirm:id,source:game.source});
  if(!r||r.removed!==true||r.residual_hidden_db_rows)throw Error('Home removal not verified');
  monkeyHomeCache.delete(id);
  return 'Home removal verified for '+id+'. Use Mount to Home to register it again.';
 });
}
async function monkeyMountToHome(game){
 if(!game||game.status==='duplicate'||!validKrakenTitle(game.title_hint)||!isNative())return report('Valid PS5 title ID required.',true);
 await action('Queueing Mount to Home',async()=>{
  const r=await krakenRequest('POST','/api/monkey/mount-home/'+encodeURIComponent(game.title_hint));
  return r.queued?'Kraken registration queued for '+game.title_hint+'. Check Home evidence; this is not confirmed yet.':'Unexpected response: '+JSON.stringify(r);
 });
}


// MONKEY_BANANA_BRAND_V3: original Kraken functions, new Banana Drive presentation.
async function monkeyRawRequest(method,path,body){
 const r=await fetch(path,{method:method,body:body,cache:'no-store'});
 const text=await r.text();
 if(!r.ok)throw Error('HTTP '+r.status+' · '+text.slice(0,250));
 return text;
}
async function loadMonkeyRuntimeTools(){
 const area=$('monkey-system-tools');if(!area)return;
 area.replaceChildren(node('p','detail-muted','Reading Kraken runtime, AMPR and attached drives…'));
 try{
  const [runtime,ampr]=await Promise.all([krakenRequest('GET','/api/state'),krakenRequest('GET','/api/ampr')]);
  const buttons=node('div','runtime-buttons');
  const rescanButton=button('Rescan now','secondary',()=>void rescan());
  const refresh=button('Refresh diagnostics','secondary',()=>void loadMonkeyRuntimeTools());
  const amprButton=button('Update AMPR now','secondary',()=>{
   if(!confirm('Check for a newer AMPR build online now? Existing games are not adopted.'))return;
   void action('Updating AMPR',async()=>{const message=await monkeyRawRequest('POST','/api/ampr/update');return message||'AMPR update request completed';});
  });
  const engine=runtime.engine_stopped?(runtime.busy?'Stopping after active operation':'Stopped'):(runtime.busy?'Busy':'Running');
  const controls=node('div','runtime-buttons');
  const command=(label,path)=>button(label,'secondary',()=>void (async()=>{try{const msg=await monkeyRawRequest('POST',path);report(msg);await loadMonkeyRuntimeTools();}catch(e){report(e.message,true);}})());
  const start=command('Start Engine','/api/engine/start');start.disabled=!runtime.engine_stopped;
  const stop=command('Stop Engine','/api/engine/stop');stop.disabled=!!runtime.engine_stopped;
  const cancel=command('Cancel queued operations','/api/engine/cancel-queued');
  controls.append(start,stop,cancel);
  buttons.append(rescanButton,refresh,amprButton);
  const quit=button('Shut down Monkey Mount','danger',()=>{
   if(!confirm('Stop the Monkey Mount payload? The web page will become unavailable. No games or saves are deleted.'))return;
   void action('Shutting down Monkey Mount',async()=>{await monkeyRawRequest('POST','/api/quit','shutdown');return 'Shutdown accepted. Reload after starting Monkey again.';});
  });
  if((runtime.running||[]).length)quit.disabled=true;
  buttons.append(quit);area.replaceChildren(node('h3',null,'Engine: '+engine),controls,node('p','detail-muted','Stop finishes the active operation safely. Cancel clears queued requests only.'),buttons);
  area.append(node('h3',null,'AMPR AUTO slot status (not a per-game version)'));
  const a=node('pre','runtime-report',JSON.stringify(ampr,null,2));area.append(a);
  const drives=(runtime.drives||[]).filter(d=>d.ejectable===true);
  area.append(node('h3',null,'Removable storage'));
  if(!drives.length)area.append(node('p','detail-muted','No ejectable PS5 drives reported.'));
  for(const drive of drives){
   const p=node('div','scan-root-line');p.append(node('code',null,(drive.label||'Drive')+' · '+drive.mount));
   const b=button('Eject safely','secondary',()=>{
    if(!confirm('Eject '+drive.mount+'? Running games must be stopped first.'))return;
    void action('Ejecting removable drive',async()=>{await monkeyRawRequest('POST','/api/eject',drive.mount);return 'Eject requested for '+drive.mount;});
   });b.disabled=(runtime.running||[]).length>0;p.append(b);area.append(p);
  }
  area.append(node('h3',null,'Latest Kraken log'));
  area.append(node('pre','runtime-report',Array.isArray(runtime.log)?runtime.log.join('\n'):String(runtime.log||'No log lines available.')));
 }catch(e){area.replaceChildren(node('div','message-box error','Live Kraken diagnostics unavailable: '+e.message));}
}
// Keep the old /kraken-settings deep link functional without a duplicate UI.
if(window.location.pathname==='/kraken-settings'||window.location.pathname==='/monkey-settings')setView('advanced');



// Banana Network RC2 UI — all displayed states come from the manager.
const bnKeys=['enabled','host','port','root','scan_depth','timeout_sec','cache_limit_mib','debug','logging','notifications','playgo','workers','ram_mib','prefetch','reconnect'];
const bnProfileKeys=['playgo','debug','logging','reconnect','emulators_only','force_playgo'];let bnLoaded=false,bnBusy=false,bnSelected=null,bnGames=[],bnInstalledGames=[],bnCatalogKnown=false;
function bnHomeOptions(){
 const select=$('bn-home-title'),panel=$('bn-home-sourceguard'),choices=new Map();
 for(const g of [...bnInstalledGames,...bnGames])if(validKrakenTitle(g.title_id)&&!choices.has(g.title_id))choices.set(g.title_id,(g.title_name||g.name||g.title_id)+' · '+g.title_id);
 if(validKrakenTitle(bnSelected)&&!choices.has(bnSelected))choices.set(bnSelected,'Last selected · '+bnSelected+' (not in current lists)');
 const signature=JSON.stringify([...choices]);
 if(select.dataset.options!==signature){select.dataset.options=signature;select.replaceChildren();if(!choices.size){const o=node('option',null,'Browse or refresh installed titles');o.value='';select.append(o);}for(const [id,label] of choices){const o=node('option',null,label);o.value=id;select.append(o);}}
 if(!choices.has(bnSelected))bnSelected=choices.keys().next().value||null;
 select.disabled=!choices.size;select.value=bnSelected||'';
 if(bnSelected){/* explicit Home status request only */}else{delete panel.dataset.sgKey;delete panel.dataset.sgSignature;delete panel.dataset.sgRequest;delete panel.dataset.sgPending;panel.replaceChildren(node('p','detail-muted','No network title selected.'));}
}
function bnFocusHome(tid,scroll=true){if(!validKrakenTitle(tid))return;bnSelected=tid;$('bn-home-title').value=tid;void sgRender($('bn-home-sourceguard'),tid,null,true);if(scroll)$('bn-home-management').scrollIntoView({block:'start'});}
$('bn-home-title').onchange=()=>bnFocusHome($('bn-home-title').value,false);$('bn-home-title').after(button('Check selected Home status','secondary',()=>bnFocusHome($('bn-home-title').value,false)));
function bnStatus(v){$('bn-result').textContent=typeof v==='string'?v:JSON.stringify(v,null,2);}
function bnApply(v){if(rc3Scope(v)!==rc3Scope(rc3Config)){bnCatalogKnown=false;bnGames=[];rc3CatalogScope=null;rc3Profiles.clear();}rc3Config=v;for(const k of bnKeys){const e=$('bn-'+k);if(e.type==='checkbox')e.checked=v[k]===true;else e.value=v[k]??'';}}
function bnRead(){const v={};for(const k of bnKeys){const e=$('bn-'+k);v[k]=e.type==='checkbox'?e.checked:e.type==='number'?Number(e.value):e.value.trim();}return v;}
async function bnReq(op,data){return krakenRequest(data===undefined?'GET':'POST','/api/banana-network/'+op,data);}
function bnProgress(v){const labels={idle:'Ready',starting:'Starting',ownership_check:'Checking Title ID and Home ownership',catalog:'Reading server catalog',verify_cache:'Checking local SSD cache',cache_reused:'Existing cache verified',copy:'Copying startup files to SSD',validate_archives:'Verifying remote archive headers and index',publish_cache:'Saving verified cache',runtime_overlay:'Preparing isolated network AMPR',home_registration:'Mounting and registering in Home',verify_home:'Checking Home entry',clear_old_cache:'Clearing unused cache generations',complete:'Operation completed',failed:'Operation failed'};const bar=$('bn-progress');$('bn-progress-title').textContent=labels[v.phase]||v.phase||'Working';const total=Number(v.total)||0,done=Number(v.done)||0;if(v.active&&!total){bar.removeAttribute('value');}else{bar.value=v.phase==='complete'?100:total?Math.min(100,done/total*100):0;}const mib=n=>(n/1048576).toFixed(1)+' MiB';$('bn-progress-file').textContent=[v.file,total?mib(done)+' / '+mib(total):'',v.phase==='copy'&&done&&v.started_ms?((done/1048576)/Math.max(0.001,(Date.now()-v.started_ms)/1000)).toFixed(1)+' MiB/s (operation average)':'',v.message].filter(Boolean).join(' · ')||' ';}
async function bnRun(fn,track=false){if(bnBusy||ui.busy)return;bnBusy=true;let timer=null,finished=false;try{bnStatus('Working…');if(track){bnProgress({active:true,phase:'starting'});const tick=async()=>{try{const p=await bnReq('progress');if(!finished&&p.active)bnProgress(p);}catch(_){}};timer=setInterval(tick,600);}await fn();if(track){finished=true;bnProgress(await bnReq('progress'));}}catch(e){bnStatus(e.message);if(ui.view==='library')report(e.message,true);if(track){finished=true;bnProgress({phase:'failed',message:e.message});}}finally{finished=true;if(timer!==null)clearInterval(timer);bnBusy=false;if(ui.view==='library'&&!rc3Dirty&&!rc3Saving)renderLibrary();}}
async function bnLoad(){if(bnLoaded)return;await bnRun(async()=>{bnApply(await bnReq('settings'));bnLoaded=true;await bnInstalled();bnStatus('Settings loaded.');});}
async function rc3RefreshNetwork(automatic=false){if(rc3Dirty||rc3Saving||ui.busy||bnBusy)return;await bnRun(async()=>{bnApply(await bnReq('settings'));bnLoaded=true;if(!rc3Config?.enabled){rc3NetworkStatus('Network disabled. Local library available.');return;}if(automatic&&(krakenState?.running||[]).length){rc3NetworkStatus('Network refresh deferred while a title is running. Use Rescan when ready.');return;}await bnInstalled();await bnScan(false);});}
async function bnSave(){const v=await bnReq('settings',bnRead());bnApply(v);rc3Profiles.clear();return v;}
function rc3NetworkStatus(message,error=false){$('bn-connection').textContent=message;const el=$('rc3-network-summary');el.textContent=message;el.className='rc3-network-status'+(error?' error':message.startsWith('Network connected')?' connected':'');}
async function rc3Connect(){await bnSave();bnLoaded=true;if(!rc3Config?.enabled){rc3NetworkStatus('Network disabled. Local library available.');bnStatus('Settings saved.');return;}await bnInstalled();await bnScan(true);}
const bnLabels={available:'Available',network:'Network Home owner',native:'Console install protected',local_or_foreign:'Local / other Home entry',other_network:'Other network source',pending:'Pending network operation',unknown:'Ownership not verified'};
function bnOwnership(game){const o=game.ownership||{state:'unknown'};const el=document.createElement('span');el.title='Ownership at last catalog or installed-list refresh; open SourceGuard for current shared Home evidence.';el.className='bn-state '+(o.state==='available'||(o.state==='network'&&o.mount==='mounted')?'good':'warn');el.textContent='Last list: '+(bnLabels[o.state]||o.state)+(o.running?' · Running':'')+(o.mount?' · Mount: '+o.mount:'');return el;}
function bnText(tag,text){const e=document.createElement(tag);e.textContent=text;return e;}
function bnButton(text,fn,primary=false){const b=document.createElement('button');b.type='button';b.className='btn '+(primary?'primary':'secondary');b.textContent=text;b.onclick=fn;return b;}
async function bnInstalled(){const data=await bnReq('installed');bnInstalledGames=data.games||[];const d=$('bn-installed');d.replaceChildren();$('bn-installed-count').textContent=(data.games||[]).length;for(const game of data.games||[]){const row=document.createElement('article');row.className='bn-card';const o=game.ownership||{};row.append(bnText('h3',game.title_name||game.title_id),bnOwnership(game),bnText('p',game.title_id+' · '+game.remote_root+' · Home: '+(o.home===true?'visible':o.home===false?'not visible':'unverified')),bnText('p',(o.detail||game.status)+' · AMPR '+(game.ampr||'0.5.2')+' Network'));const a=document.createElement('div');a.className='bn-actions';a.append(bnButton('Runtime log',()=>bnRun(async()=>{bnStatus(await bnReq('runtime-log',{title_id:game.title_id}));})),bnButton('Remove Home registration',()=>bnRun(async()=>{if(!confirm('Remove network Home tile '+game.title_id+'? Server data and saves are kept.'))return;bnStatus(await bnReq('uninstall',{title_id:game.title_id,confirm:game.title_id}));await bnInstalled();},true)));a.append(bnButton('SourceGuard / Manage Home',()=>bnFocusHome(game.title_id)));row.append(a);d.append(row);}if(!(data.games||[]).length)d.textContent='No installed network games.';bnHomeOptions();}
$('bn-preview-cache').onclick=()=>bnRun(async()=>{const v=await bnReq('clear-old-cache',{confirm:'clear-old-cache',preview:true});bnStatus({...v,eligible_mib:(Number(v.eligible_bytes||0)/1048576).toFixed(2)});},true);
$('bn-clear-old-cache').onclick=()=>{if(!confirm('Delete unused Banana Network cache generations and old runtime overlays? Current and registered caches, original games and saves are kept.'))return;bnRun(async()=>{const v=await bnReq('clear-old-cache',{confirm:'clear-old-cache'});bnStatus({...v,freed_mib:(Number(v.freed_bytes||0)/1048576).toFixed(2)});},true);};
$('bn-installed-refresh').onclick=()=>bnRun(bnInstalled);$('bn-repair').onclick=()=>bnRun(async()=>{bnStatus(await bnReq('repair',{}));await bnInstalled();},true);
function bnRenderGames(){const g=$('bn-games');g.replaceChildren();const q=$('bn-search').value.toLowerCase();for(const game of bnGames){if(![game.name,game.title_id,game.title_name,game.path].join(' ').toLowerCase().includes(q))continue;const d=document.createElement('article');d.className='bn-card';const o=game.ownership||{state:'unknown'};d.append(bnText('h3',game.title_name||game.name),bnOwnership(game),bnText('p',[game.title_id||'Unverified ID',game.version,game.format.toUpperCase(),(game.packed_bytes/1073741824).toFixed(2)+' GiB packed'].filter(Boolean).join(' · ')),bnText('p',game.path),bnText('p',o.detail||game.identity_error||''),bnText('p','Local candidates: '+(krakenState?.games||[]).filter(x=>x.title_id===game.title_id).length+' · Network candidates in last browse: '+sgNetworkCount(game.title_id)));const a=document.createElement('div');a.className='bn-actions';const install=bnButton(o.state==='network'?'Refresh Home mount':'Install to Home',()=>bnRun(async()=>{bnStatus(await bnReq('install',{path:game.path,force:false}));await bnInstalled();await bnScan(false);},true),true);install.disabled=game.format!=='zstd'||!['available','network','pending'].includes(o.state)||o.running===true||['foreign','uncertain','unknown','unreadable'].includes(o.mount);a.append(install,bnButton('Verify cache',()=>bnRun(async()=>{bnStatus(await bnReq('stage',{path:game.path,force:false}));},true)),bnButton('Rebuild cache',()=>bnRun(async()=>{bnStatus(await bnReq('stage',{path:game.path,force:true}));},true)),bnButton('Game settings',()=>bnRun(()=>bnGameSettings(game))),bnButton('SourceGuard / Manage Home',()=>bnFocusHome(game.title_id)));d.append(a);g.append(d);}if(!g.children.length)g.textContent='No matching network games.';}
$('bn-search').oninput=bnRenderGames;
async function bnScan(show=true){let data;rc3NetworkStatus('Reading server catalog…');try{data=await bnReq('browse',{});bnCatalogKnown=true;rc3CatalogScope=rc3Scope(rc3Config);rc3Profiles.clear();}catch(e){bnCatalogKnown=false;rc3CatalogScope=null;bnGames=[];rc3Profiles.clear();$('bn-count').textContent='—';$('bn-folders').replaceChildren(node('p',null,'No current server catalog.'));bnRenderGames();rc3NetworkStatus('Network unavailable — '+e.message+'. Local games remain available.',true);throw e;}const f=$('bn-folders');f.replaceChildren();f.append(bnButton('All advertised sources',()=>bnRun(async()=>{$('bn-root').value='';await bnBrowse();})));for(const path of data.folders||[]){f.append(bnButton(path,()=>bnRun(async()=>{$('bn-root').value=path;await bnBrowse();})));}bnGames=data.games||[];$('bn-count').textContent=bnGames.length;rc3NetworkStatus('Network connected · '+bnGames.length+' source(s)'+(bnGames.length?'':' · No compatible games found'));bnRenderGames();bnHomeOptions();if(ui.view==='library'&&!bnBusy)renderLibrary();if(show)bnStatus({root:data.root,games:bnGames.length,folders:data.folders?.length||0,debug:data.debug});}
async function bnBrowse(){await rc3Connect();}
$('bn-logs').onclick=()=>bnRun(async()=>bnStatus(await bnReq('logs')));
$('bn-form').onsubmit=e=>{e.preventDefault();void bnRun(rc3Connect);};$('bn-test').onclick=()=>void bnRun(rc3Connect);$('bn-browse').onclick=()=>bnRun(bnBrowse);$('bn-up').onclick=()=>bnRun(async()=>{$('bn-root').value=$('bn-root').value.split('/').slice(0,-1).join('/');await bnBrowse();});
async function bnGameSettings(game){
 const p=await bnReq('profile',{path:game.path,action:'get'});openDialog(game.title_name||game.name,'BANANA NETWORK / GAME PROFILE');
 const root=$('dialog-content'),form=node('form'),grid=node('div','setting-grid');
 const choices=[['ampr','Network AMPR',[['auto','Auto (0.5.2)'],['0.5.1','0.5.1 Network'],['0.5.2','0.5.2 Network']]],['fakelib','FakeLib',[['auto','Auto (RC1 behavior)'],['full','Full (Kraken filters)'],['off','No game FakeLib overlay']]],['dlc','Bundled DLC modules',[['auto','Preserve RC1 behavior'],['on','Add bundled set if absent'],['off','Do not add']]]];
 for(const [key,label,opts] of choices){const field=node('div','setting-field'),lab=node('label',null,label),select=node('select');select.name=key;select.className='native-select';select.id=lab.htmlFor='bn-dialog-'+key;for(const [v,t] of opts){const o=node('option',null,t);o.value=v;select.append(o);}select.value=p[key]||'auto';field.append(lab,select,sgHint(key,true));grid.append(field);}
 const labels={playgo:'PlayGo Fix',debug:'Debug',logging:'Persistent runtime log',reconnect:'Reconnect',emulators_only:'Emulators only (no game FakeLib overlay)',force_playgo:'Force PlayGo (overrides PlayGo OFF)'};
 for(const key of bnProfileKeys){const field=node('label','setting-field'),input=node('input');input.type='checkbox';input.name=key;input.checked=p[key]===true;field.append(input,node('span',null,labels[key]),sgHint(key,true));grid.append(field);}
 form.append(grid,node('p','disclaimer','Network AMPR is always present. Close the game and use Refresh Home mount / Install to Home to apply changes. Existing source modules are preserved unless the game overlay is disabled.'));
 const bar=node('div','form-actions'),save=button('Save network profile','primary');save.type='submit';bar.append(save,button('Cancel','secondary',closeDialog));form.append(bar);root.append(form);
 form.addEventListener('submit',e=>{e.preventDefault();bnRun(async()=>{const v={path:game.path,action:'save'};for(const k of bnProfileKeys)v[k]=form.elements.namedItem(k).checked;for(const [k] of choices)v[k]=form.elements.namedItem(k).value;const saved=await bnReq('profile',v);bnStatus(saved);closeDialog();});});
}


