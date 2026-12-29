//! Banana Network: read-only BNP2 catalog and isolated local staging.
//! Home registration and runtime publication are handled by network_launch.
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::{collections::{BTreeMap,BTreeSet}, fs, io::{self, Read, Write}, net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs}, path::{Path,PathBuf}, sync::Mutex, time::{Duration,SystemTime,UNIX_EPOCH}};
const ROOT:&str="/data/MonkeyNetwork";
fn root()->PathBuf {
    #[cfg(test)]
    if let Some(p)=std::env::var_os("MONKEY_NETWORK_TEST_ROOT"){return PathBuf::from(p)}
    PathBuf::from(ROOT)
}
const MAX:usize=4*1024*1024;
static LOCK:Mutex<()>=Mutex::new(());
// Separate from the operation lock: status stays readable during cache copying.
static PROGRESS:Mutex<Option<Value>>=Mutex::new(None);
pub(crate) fn progress_begin(op:&str){*PROGRESS.lock().unwrap()=Some(json!({"active":true,"operation":op,"phase":"starting","file":"","done":0,"total":0,"started_ms":now()}));}
pub(crate) fn progress_phase(phase:&str,file:&str,done:u64,total:u64){if let Some(v)=PROGRESS.lock().unwrap().as_mut(){if v["active"]==true{v["phase"]=json!(phase);v["file"]=json!(file);v["done"]=json!(done);v["total"]=json!(total);}}}
pub(crate) fn progress_finish(ok:bool,message:&str){if let Some(v)=PROGRESS.lock().unwrap().as_mut(){v["active"]=json!(false);v["phase"]=json!(if ok{"complete"}else{"failed"});v["message"]=json!(message);v["finished_ms"]=json!(now());}}
pub(crate) fn progress_snapshot()->Value{PROGRESS.lock().unwrap().clone().unwrap_or_else(||json!({"active":false,"phase":"idle"}))}
fn err(s:impl Into<String>)->io::Error {io::Error::other(s.into())}
pub(crate) fn now()->u64 {SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis().min(u64::MAX as u128) as u64}
fn hash(s:&str)->u64{s.bytes().fold(0xcbf29ce484222325,|h,b|(h^u64::from(b)).wrapping_mul(0x100000001b3))}
fn defaults()->Value {json!({"module_override":{"enabled":false},"enabled":false,"host":"","port":18773,"root":"","scan_depth":5,"timeout_sec":10,"cache_limit_mib":1024,"debug":false,"logging":false,"notifications":true,"playgo":true,"workers":4,"ram_mib":128,"prefetch":true,"reconnect":true})}
fn safe_rel(s:&str)->bool {s.len()<=4096 && !s.is_empty() && s.split('/').all(|c| !c.is_empty() && c!="." && c!=".." && c.len()<=255 && !c.contains('\\') && !c.contains(':') && !c.chars().any(|x|x.is_control()))}
pub(crate) fn local_dir(p:&Path)->io::Result<()> { // Reject symlinked descendants; /data is the trusted base.
    let mut cur=PathBuf::new();
    for c in p.components(){cur.push(c);match fs::symlink_metadata(&cur){Ok(m) if m.is_dir()&&!m.file_type().is_symlink()=>{},Ok(_)=>return Err(err("unsafe cache directory")),Err(e) if e.kind()==io::ErrorKind::NotFound=>fs::create_dir(&cur)?,Err(e)=>return Err(e)}} Ok(())
}
fn write_new(p:&Path,v:&Value)->io::Result<()> {let mut f=fs::OpenOptions::new().write(true).create_new(true).open(p)?;f.write_all(v.to_string().as_bytes())?;f.sync_all()}
pub(crate) fn atomic_json(p:&Path,v:&Value)->io::Result<()> {let dir=p.parent().ok_or_else(||err("no parent"))?;local_dir(dir)?;let tmp=dir.join(format!(".network-{}.tmp",now()));write_new(&tmp,v)?;if let Err(e)=fs::rename(&tmp,p){let _=fs::remove_file(&tmp);return Err(e)} Ok(())}
pub(crate) fn load()->io::Result<Value>{let p=root().join("config/settings.json");match fs::symlink_metadata(&p){Ok(m) if m.is_file()&&!m.file_type().is_symlink()&&m.len()<65536=>{let mut v:Value=serde_json::from_slice(&fs::read(p)?).map_err(|e|err(e.to_string()))?;if v.get("module_override").is_none(){v["module_override"]=json!({"enabled":false});}if v.get("notifications").is_none(){v["notifications"]=json!(true);}validate(&v)?;Ok(v)},Ok(_)=>Err(err("unsafe settings file")),Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(defaults()),Err(e)=>Err(e)}}
pub(crate) fn num(v:&Value,k:&str)->io::Result<u64>{v[k].as_u64().ok_or_else(||err(format!("invalid {k}")))}
pub(crate) fn string<'a>(v:&'a Value,k:&str)->io::Result<&'a str>{v[k].as_str().ok_or_else(||err(format!("invalid {k}")))}
pub(crate) fn flag(v:&Value,k:&str)->bool{v[k].as_bool()==Some(true)}

// RC49_VERSION_OVERRIDES
fn validate_version_overrides(value:&Value)->io::Result<()>{
    let versions=value.as_object()
        .ok_or_else(||err("invalid AMPR version settings"))?;

    for(version,settings)in versions{
        if !matches!(
            version.as_str(),
            "0.5.0"|"0.5.1"|"0.5.2"|"0.5.3"|"0.5.4"
        ){
            return Err(err("unsupported AMPR version"))
        }

        let fields=settings.as_object()
            .ok_or_else(||err("invalid AMPR settings"))?;

        for(k,x)in fields{
            match k.as_str(){
                "balance" if x.is_null()||matches!(x.as_str(),Some("adaptive"|"local"|"network"|"off"|"dual"))=>{},
                "workers" if x.is_null()||
                    x.as_u64().is_some_and(|v|(1..=8).contains(&v))=>{},
                "timeout_sec" if x.is_null()||
                    x.as_u64().is_some_and(|v|(1..=60).contains(&v))=>{},
                "debug"|"logging"|"reconnect"
                    if x.is_null()||x.is_boolean()=>{},
                _=>return Err(err("invalid AMPR version override")),
            }
        }
    }
    Ok(())
}

fn validate(v:&Value)->io::Result<()> {
    if let Some(o)=v.get("module_override"){
        let fields=o.as_object()
            .ok_or_else(||err("invalid override"))?;
        if !o["enabled"].is_boolean(){
            return Err(err("invalid override switch"))
        }
        for(k,x)in fields{
            match k.as_str(){
                "enabled"=>{},
                "balance" if x.is_null()||matches!(x.as_str(),Some("adaptive"|"local"|"network"|"off"|"dual"))=>{},
                "workers" if x.is_null()||
                    x.as_u64().is_some_and(|x|(1..=8).contains(&x))=>{},
                "timeout_sec" if x.is_null()||
                    x.as_u64().is_some_and(|x|(1..=60).contains(&x))=>{},
                "debug"|"logging"|"reconnect"
                    if x.is_null()||x.is_boolean()=>{},
                "versions"=>validate_version_overrides(x)?,
                _=>return Err(err("invalid override setting")),
            }
        }
    }

    for k in ["enabled","debug","logging","notifications","playgo","prefetch","reconnect"]{if !v[k].is_boolean(){return Err(err(format!("invalid {k}")))}}
    for (k,min,max) in [("port",1,65535),("scan_depth",1,10),("timeout_sec",1,60),("cache_limit_mib",32,4096),("workers",1,8),("ram_mib",32,512)]{if !(min..=max).contains(&num(v,k)?){return Err(err(format!("out of range {k}")))}}
    let h=string(v,"host")?;if h.len()>253||!h.bytes().all(|c|c.is_ascii_alphanumeric()||b".-".contains(&c))||flag(v,"enabled")&&h.is_empty(){return Err(err("invalid server host"))}
    let r=string(v,"root")?;if !r.is_empty()&&!safe_rel(r){return Err(err("invalid library root"))} Ok(())
}
pub(crate) fn log_event(v:&Value,op:&str,message:&str){if flag(v,"logging"){let d=root().join("logs");if local_dir(&d).is_err(){return}let p=d.join("network.jsonl");if let Ok(m)=fs::symlink_metadata(&p){if !m.is_file()||m.file_type().is_symlink()||m.len()>2*1024*1024{return}}if let Ok(mut f)=fs::OpenOptions::new().append(true).create(true).open(p){let _=writeln!(f,"{}",json!({"ms":now(),"op":op,"message":message}));}}}
struct Conn{io:TcpStream,id:u32}
impl Conn {
    fn open(v:&Value)->io::Result<Self>{if !flag(v,"enabled"){return Err(err("Banana Network disabled"))}let host=string(v,"host")?;let port=num(v,"port")? as u16;let t=Duration::from_secs(num(v,"timeout_sec")?);let addrs=(host,port).to_socket_addrs()?;let mut last=err("no private IPv4 address");for a in addrs{if let SocketAddr::V4(x)=a{let ip:Ipv4Addr=*x.ip();if !ip.is_private()&&!ip.is_link_local()&&!(cfg!(test)&&ip.is_loopback()){continue}match TcpStream::connect_timeout(&a,t){Ok(io)=>{io.set_read_timeout(Some(t))?;io.set_write_timeout(Some(t))?;io.set_nodelay(true)?;return Ok(Self{io,id:0})},Err(e)=>last=e}}}Err(last)}
    fn request(&mut self,op:u32,path:&str,off:u64,n:usize)->io::Result<(u64,Vec<u8>)>{if n>MAX||path.len()>4096||(!path.is_empty()&&!safe_rel(path)){return Err(err("invalid BNP2 request"))}self.id=self.id.wrapping_add(1);let mut h=Vec::with_capacity(28+path.len());h.extend(b"BNP2");h.extend(op.to_be_bytes());h.extend(self.id.to_be_bytes());h.extend(off.to_be_bytes());h.extend((path.len() as u32).to_be_bytes());h.extend((n as u32).to_be_bytes());h.extend(path.as_bytes());self.io.write_all(&h)?;let mut r=[0u8;24];self.io.read_exact(&mut r)?;let u32at=|i:usize|u32::from_be_bytes([r[i],r[i+1],r[i+2],r[i+3]]);let value=u64::from_be_bytes(r[12..20].try_into().unwrap());let size=u32at(20) as usize;if &r[..4]!=b"BNP2"||u32at(8)!=self.id||size>MAX{return Err(err("invalid BNP2 response"))}if u32at(4)!=0{return Err(err(format!("BNP2 status {}",u32at(4))))}if op==3&&size>n{return Err(err("oversize response"))}let mut b=vec![0;size];self.io.read_exact(&mut b)?;Ok((value,b))}
}
pub(crate) fn runtime_endpoint(cfg:&Value)->io::Result<std::net::SocketAddrV4>{
    let mut v=defaults();v["enabled"]=json!(true);v["host"]=cfg["host"].clone();v["port"]=cfg["port"].clone();v["timeout_sec"]=cfg["options"]["timeout_sec"].clone();validate(&v)?;
    match Conn::open(&v)?.io.peer_addr()?{SocketAddr::V4(a)=>Ok(a),_=>Err(err("network runtime requires IPv4"))}
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct RemoteFile {size:u64, revision:Option<String>}
type Catalog=BTreeMap<String,RemoteFile>;
fn catalog(c:&mut Conn)->io::Result<Catalog> {
    let (_,b)=c.request(1,"",0,0)?;let v:Value=serde_json::from_slice(&b).map_err(|e|err(e.to_string()))?;
    let mut out=BTreeMap::new();for row in v.as_array().ok_or_else(||err("bad catalog"))? {
        let p=string(row,"path")?;let n=num(row,"size")?;
        let revision=row["revision"].as_str().filter(|x|!x.is_empty()&&x.len()<=256).map(str::to_owned);
        if !safe_rel(p)||out.insert(p.to_owned(),RemoteFile{size:n,revision}).is_some(){return Err(err("invalid or duplicate catalog path"))}
    }Ok(out)
}
fn join(root:&str,p:&str)->String{if root.is_empty(){p.to_owned()}else{format!("{root}/{p}")}}
fn relative<'a>(p:&'a str,r:&str)->Option<&'a str>{if r.is_empty(){Some(p)}else{p.strip_prefix(r)?.strip_prefix('/')}}
fn games(v:&Value,cat:&Catalog)->Vec<Value>{let scope=v["root"].as_str().unwrap_or("");let depth=v["scan_depth"].as_u64().unwrap_or(5) as usize;let mut out=Vec::new();for p in cat.keys(){let Some(rel)=relative(p,scope) else{continue};let (r,fmt)=if let Some(r)=rel.strip_suffix("/ampr_zstd.index"){(r,"zstd")}else if rel=="ampr_zstd.index"{("","zstd")}else if let Some(r)=rel.strip_suffix("/ampr_assets.index"){(r,"lz4")}else if rel=="ampr_assets.index"{("","lz4")}else{continue};if !r.is_empty()&&r.split('/').count()>depth{continue}let root=if r.is_empty(){scope.to_string()}else{join(scope,r)};if !cat.contains_key(&join(&root,"eboot.bin"))||!cat.contains_key(&join(&root,"sce_sys/param.json")){continue}let mut name=root.rsplit('/').next().unwrap_or("");if name.to_ascii_uppercase().starts_with("ZSTD")||name.to_ascii_uppercase().starts_with("LZ4"){name=root.rsplit('/').nth(1).unwrap_or(name)}if name.is_empty(){name="Server root game"}let mut packed=0u64;for (q,n) in cat{if let Some(q)=relative(q,&root){if q.ends_with(".pak"){packed=packed.saturating_add(n.size)}}}out.push(json!({"path":root,"name":name,"format":fmt,"packed_bytes":packed,"launch_ready":false}));}out}
fn game_identity(c:&mut Conn,cat:&Catalog,p:&str)->io::Result<(String,String,String)> {
    let path=join(p,"sce_sys/param.json");let n=cat.get(&path).ok_or_else(||err("missing param.json"))?.size;
    if n==0||n>1024*1024{return Err(err("invalid param.json size"))}
    let (size,b)=c.request(3,&path,0,n as usize)?;if size!=n||b.len()!=n as usize{return Err(err("param.json changed"))}
    crate::scan::parse_param(&b)
}
pub(crate) fn inspect_game(v:&Value,p:&str)->io::Result<(String,String,String)> {
    let mut c=Conn::open(v)?;let cat=catalog(&mut c)?;
    if !games(v,&cat).iter().any(|g|g["path"].as_str()==Some(p)){return Err(err("game not in catalog"))}
    game_identity(&mut c,&cat,p)
}
fn key(v:&Value,p:&str,name:&str)->String{let label:String=name.chars().filter(|c|c.is_ascii_alphanumeric()||*c=='-'||*c=='_').take(50).collect();format!("{}--{:016x}",if label.is_empty(){"game"}else{&label},hash(&format!("{}:{}:{p}",v["host"],v["port"])))}
// A small streaming CRC implementation (IEEE). No new host or PS5 dependencies.
struct Crc {value:u32, table:[u32;256]}
impl Crc {
    fn new()->Self{let mut table=[0;256];for(i,t)in table.iter_mut().enumerate(){let mut v=i as u32;for _ in 0..8{v=(v>>1)^(0xedb88320 & 0u32.wrapping_sub(v&1));}*t=v;}Self{value:!0,table}}
    fn update(&mut self,bytes:&[u8]){for &b in bytes{self.value=self.table[((self.value^u32::from(b))&255)as usize]^(self.value>>8);}}
    fn finish(&self)->u32{!self.value}
}
fn crc(bytes:&[u8])->u32{let mut c=Crc::new();c.update(bytes);c.finish()}
fn u32le(b:&[u8],at:usize)->io::Result<u32>{Ok(u32::from_le_bytes(b.get(at..at+4).ok_or_else(||err("truncated index"))?.try_into().unwrap()))}
fn u64le(b:&[u8],at:usize)->io::Result<u64>{Ok(u64::from_le_bytes(b.get(at..at+8).ok_or_else(||err("truncated index"))?.try_into().unwrap()))}
fn local_crc(p:&Path,n:u64)->io::Result<u32>{let m=fs::symlink_metadata(p)?;if !m.is_file()||m.file_type().is_symlink()||m.len()!=n{return Err(err("local cache file changed"))}let mut f=fs::File::open(p)?;let mut c=Crc::new();let mut b=vec![0;256*1024];loop{let k=f.read(&mut b)?;if k==0{break}c.update(&b[..k]);}Ok(c.finish())}
pub(crate) fn read_json_file(p:&Path,max:u64)->io::Result<Value>{let m=fs::symlink_metadata(p)?;if !m.is_file()||m.file_type().is_symlink()||m.len()>max{return Err(err("unsafe cache metadata"))}serde_json::from_slice(&fs::read(p)?).map_err(|e|err(e.to_string()))}
fn profile_defaults(v:&Value)->Value{json!({"playgo":v["playgo"],"debug":v["debug"],"logging":v["logging"],"reconnect":v["reconnect"],"ampr":"auto","fakelib":"auto","emulators_only":false,"force_playgo":false,"dlc":"auto"})}
fn normalized_profile(v:&Value,p:&Value)->io::Result<Value>{
    let mut out=profile_defaults(v);
    for k in ["playgo","debug","logging","reconnect","emulators_only","force_playgo"]{if let Some(x)=p.get(k){out[k]=json!(x.as_bool().ok_or_else(||err(format!("invalid game profile {k}")))?);}}
    for (k,allowed) in [("ampr",&["auto","0.5.0","0.5.1","0.5.2","0.5.3","0.5.4"][..]),("fakelib",&["auto","full","off"][..]),("dlc",&["auto","on","off"][..])]{if let Some(x)=p.get(k){let s=x.as_str().ok_or_else(||err(format!("invalid game profile {k}")))?;if !allowed.contains(&s){return Err(err(format!("invalid game profile {k}")))}out[k]=json!(s);}}
    Ok(out)
}
fn profile_for(v:&Value,d:&Path)->io::Result<Value>{match read_json_file(&d.join("profile.json"),65536){Ok(p)=>normalized_profile(v,&p),Err(e)if e.kind()==io::ErrorKind::NotFound=>Ok(profile_defaults(v)),Err(e)=>Err(e)}}
fn is_source_ampr(p:&str)->bool{p.rsplit('/').next().is_some_and(|x|x.eq_ignore_ascii_case("libSceAmpr.sprx"))}
fn is_executable(p:&str)->bool{let p=p.to_ascii_lowercase();p.ends_with(".sprx")||p.ends_with(".prx")||p.ends_with(".self")||p.ends_with("/eboot.bin")||p=="eboot.bin"}
fn snapshot(cat:&Catalog,root:&str)->Value{json!(cat.iter().filter_map(|(p,f)|relative(p,root).map(|r|json!({"path":r,"size":f.size,"revision":f.revision}))).collect::<Vec<_>>())}
// Validate the full ZSTD index CRC, table geometry and all stored chunk ranges;
// validate each remote volume header (not its complete contents). No archive copy.
fn validate_zstd(c:&mut Conn,cat:&Catalog,p:&str,index:&Path,blocked:&impl Fn()->bool)->io::Result<Value>{
    let n=fs::metadata(index)?.len();if !(128..=64*1024*1024).contains(&n){return Err(err("ZSTD index outside 128B..64MiB limit"))}let b=fs::read(index)?;
    if &b[..8]!=b"AMPRZPK1"||u32le(&b,8)?!=1||u32le(&b,12)?!=128||b[16]!=18||!(1..=22).contains(&b[17])||b[18..20]!=[0;2]||u64le(&b,104)?!=0||u64le(&b,120)?!=0{return Err(err("ZSTD index header"))}
    let mut h=b[..128].to_vec();h[112..120].fill(0);if crc(&h)!=u32le(&b,116)?||crc(&b[128..])!=u32le(&b,112)?{return Err(err("ZSTD index CRC mismatch"))}
    let vols=u32le(&b,20)? as usize;let files=u64le(&b,40)?;let chunks=u64le(&b,48)?;let fo=u64le(&b,56)?;let co=u64le(&b,64)?;let vo=u64le(&b,72)?;let so=u64le(&b,80)?;let sl=u64le(&b,88)?;
    if vols==0||vols>4096||files==0||chunks==0||chunks>u32::MAX as u64||fo!=128||files.checked_mul(32).and_then(|x|fo.checked_add(x))!=Some(co)||chunks.checked_mul(8).and_then(|x|co.checked_add(x))!=Some(vo)||vo.checked_add(vols as u64*8)!=Some(so)||so.checked_add(sl)!=Some(n){return Err(err("ZSTD index table geometry"))}
    let mut sizes=Vec::with_capacity(vols);let mut remote=Vec::with_capacity(vols);
    for i in 0..vols {if blocked(){return Err(err("engine hold during archive validation"))}let size=u64le(&b,vo as usize+i*8)?;if !(65..=4294901760u64).contains(&size){return Err(err("ZSTD volume size out of range"))}let name=format!("ampr_zstd-{i:03}.pak");let path=join(p,&name);if cat.get(&path).map(|r|r.size)!=Some(size){return Err(err(format!("missing or mismatched volume {name}")))}let (got,mut vh)=c.request(3,&path,0,64)?;
        if got!=size||vh.len()!=64||&vh[..8]!=b"AMPRZDT1"||u32le(&vh,8)?!=1||u32le(&vh,12)?!=64||u32le(&vh,16)?!=i as u32||u32le(&vh,20)?!=vols as u32||vh[24..40]!=b[24..40]||u64le(&vh,40)?.checked_add(64)!=Some(size)||vh[48..60]!=[0;12]{return Err(err(format!("wrong archive header {name}")))}let hcrc=u32le(&vh,60)?;vh[60..64].fill(0);if crc(&vh)!=hcrc{return Err(err(format!("volume CRC mismatch {name}")))}sizes.push(size);remote.push(json!({"name":name,"path":path,"size":size,"header_crc32":hcrc}));}
    let(mut next_chunk,mut next_str,mut logical,mut vol,mut next_off)=(0u64,0u64,0u64,0usize,64u64);let mut prev:Option<(u64,&[u8])>=None;
    for i in 0..files{if i%64==0&&blocked(){return Err(err("engine hold during index validation"))}let at=(fo+i*32)as usize;let ph=u64le(&b,at)?;let raw=u64le(&b,at+8)?;let first=u32le(&b,at+16)? as u64;let str_at=u32le(&b,at+20)? as u64;let pathlen=u16::from_le_bytes(b[at+24..at+26].try_into().unwrap())as u64;let flags=u16::from_le_bytes(b[at+26..at+28].try_into().unwrap());
        if first!=next_chunk||str_at!=next_str||pathlen==0||pathlen>4096||str_at.checked_add(pathlen).is_none_or(|x|x>sl)||flags&!1!=0||u32le(&b,at+28)?!=0{return Err(err("invalid ZSTD file record"))}
        let path=&b[(so+str_at)as usize..(so+str_at+pathlen)as usize];let text=core::str::from_utf8(path).map_err(|_|err("invalid index path"))?;if !safe_rel(text)||hash(text)!=ph||prev.is_some_and(|v|v>=(ph,path)){return Err(err("invalid/unsorted ZSTD path"))}prev=Some((ph,path));next_str+=pathlen;logical=logical.checked_add(raw).ok_or_else(||err("logical size overflow"))?;
        let count=raw/262144+u64::from(raw%262144!=0);if next_chunk.checked_add(count).is_none_or(|x|x>chunks){return Err(err("invalid ZSTD chunk count"))}
        for j in 0..count{let q=u64le(&b,(co+8*(next_chunk+j))as usize)?;let off=q&0xffffffff;let v=((q>>32)&0xfff)as usize;let stored=((q>>44)&0x3ffff)+1;let codec=q>>62;let decoded=(raw-j*262144).min(262144);if v>=vols||codec>1||(codec==0&&stored!=decoded)||(codec==1&&(stored>=decoded||flags&1!=0)){return Err(err("invalid ZSTD chunk"))}if v!=vol{if v!=vol+1||next_off!=sizes[vol]{return Err(err("non-contiguous ZSTD volume"))}vol=v;next_off=64;}if off!=next_off||off.checked_add(stored).is_none_or(|x|x>sizes[vol]){return Err(err("ZSTD chunk outside volume"))}next_off+=stored;}
        next_chunk+=count;
    }if next_chunk!=chunks||next_str!=sl||logical!=u64le(&b,96)?||vol+1!=vols||next_off!=sizes[vol]{return Err(err("ZSTD index totals mismatch"))}
    Ok(json!({"format":"zstd","verified":true,"index_crc32":format!("{:08x}",crc(&b)),"files":files,"chunks":chunks,"volumes":remote,"logical_bytes":logical}))
}

pub(crate) fn validate_staged_index(app0:&Path)->io::Result<()> {
    let path=app0.join("ampr_zstd.index");
    let before=fs::symlink_metadata(&path)?;
    if !before.is_file(){return Err(err("invalid staged index file"))}
    let mut f=fs::File::open(&path)?;
    use std::os::unix::fs::MetadataExt;
    let after=f.metadata()?;
    if !after.is_file() || (before.dev(),before.ino(),before.size(),before.mtime(),before.mtime_nsec(),before.ctime(),before.ctime_nsec())!=(after.dev(),after.ino(),after.size(),after.mtime(),after.mtime_nsec(),after.ctime(),after.ctime_nsec()){return Err(err("staged index changed"))}
    let mut header=[0u8;40];
    f.read_exact(&mut header)?;
    if &header[..8]!=b"AMPRZPK1"{return Err(err("invalid staged index"))}
    Ok(())
}

fn cache_match(d:&Path,snap:&Value,profile:&Value,v:&Value,blocked:&impl Fn()->bool)->io::Result<Option<Value>>{
    // Older BNP2 servers omit revision: never reuse on size alone.
    if !snap.as_array().is_some_and(|a|!a.is_empty()&&a.iter().all(|r|r["revision"].is_string())){return Ok(None)}
    let current=read_json_file(&d.join("current.json"),65536)?;let path=PathBuf::from(string(&current,"path")?);if path.parent()!=Some(d)||!path.file_name().and_then(|s|s.to_str()).is_some_and(|s|s.starts_with(".cache-")){return Err(err("unsafe current cache pointer"))}let md=fs::symlink_metadata(&path)?;if !md.is_dir()||md.file_type().is_symlink(){return Err(err("unsafe cache directory"))}let manifest=read_json_file(&path.join(".monkey-network-source.json"),16*1024*1024)?;
    if manifest["schema"]!=2||manifest["catalog"]!=*snap||manifest["profile"]!=*profile||manifest["runtime_options"]!=runtime_options(v){return Ok(None)}
    let files=manifest["files"].as_array().ok_or_else(||err("bad cache manifest"))?;for f in files{if blocked(){return Err(err("engine hold during cache verification"))}let name=string(f,"path")?;if !safe_rel(name){return Err(err("unsafe cached path"))}if u64::from(local_crc(&path.join(name),num(f,"size")?)?)!=num(f,"crc32")?{return Ok(None)}}
    if path.join("fakelib/libSceAmpr.sprx").exists()||path.join("fakelib2/libSceAmpr.sprx").exists(){return Err(err("unexpected AMPR in staging cache"))}
    Ok(Some(json!({"ok":true,"reused":true,"bytes":manifest["bytes"],"files":files.len(),"path":path,"archive":manifest["archive"],"playgo":manifest["playgo"],"cache_verified":true,"launch_ready":false,"message":"Verified existing network cache; use Install to Home to publish runtime and mount"})))
}
fn runtime_options(v:&Value)->Value{json!({"workers":v["workers"],"ram_mib":v["ram_mib"],"prefetch":v["prefetch"],"timeout_sec":v["timeout_sec"]})}
fn stage(v:&Value,p:&str,force:bool,blocked:impl Fn()->bool)->io::Result<Value>{
    if blocked(){return Err(err("local or native game/engine busy"))}progress_phase("catalog",p,0,0);let mut c=Conn::open(v)?;let cat=catalog(&mut c)?;let game=games(v,&cat).into_iter().find(|g|g["path"].as_str()==Some(p)).ok_or_else(||err("game not in catalog"))?;let name=string(&game,"name")?;let fmt=string(&game,"format")?;let index=if fmt=="zstd"{"ampr_zstd.index"}else{"ampr_assets.index"};let (size,b)=c.request(3,&join(p,index),0,8)?;if size<8||b.len()!=8||(fmt=="zstd"&&b.as_slice()!=b"AMPRZPK1")||(fmt=="lz4"&&b.as_slice()!=b"AMPRPAK4"){return Err(err("unsupported index magic"))}
    let d=root().join("games").join(key(v,p,name));local_dir(&d)?;let profile=profile_for(v,&d)?;let snap=snapshot(&cat,p);let mut log_cfg=v.clone();log_cfg["logging"]=profile["logging"].clone();log_event(&log_cfg,"cache_prepare",p);
    progress_phase("verify_cache",p,0,0);if !force {match cache_match(&d,&snap,&profile,v,&blocked){Ok(Some(r))=>{if snapshot(&catalog(&mut c)?,p)!=snap{return Err(err("source changed while verifying cache"))}progress_phase("cache_reused",p,0,0);return Ok(r)},Ok(None)=>{},Err(e)if e.kind()==io::ErrorKind::NotFound=>{},Err(e)=>{if blocked(){return Err(e)}log_event(v,"cache_verify",&e.to_string());}}}
    let mut files=Vec::new();let mut total=0u64;let mut skipped_ampr=Vec::new();for(q,f)in &cat{let Some(rel)=relative(q,p)else{continue};if (fmt=="zstd"&&rel.starts_with("ampr_zstd-")&&rel.ends_with(".pak")&&!rel.contains('/'))||(fmt=="lz4"&&rel.to_ascii_lowercase().ends_with(".pak"))||rel.split('/').any(|x|matches!(x.to_ascii_lowercase().as_str(),"saves"|"save-backups"|"savedata")){continue}if is_source_ampr(rel){skipped_ampr.push(rel);continue}if !safe_rel(rel)||rel.split('/').any(|x|x.starts_with('.'))||matches!(rel,"dual.map"|"network.json"|"banana-network.bin"|"banana-replicas.bin"|"banana-dual.conf"|"banana-dual.active"|"banana-ssd.map"|"banana-ssd.dat"|"banana-ssd.lock"|"banana-ssd.shrink"|"banana-ssd.shrink.tmp"|"banana-network-tune.txt"|"banana-runtime.log"|"banana-runtime.previous.log"){return Err(err("reserved or invalid local path"))}total=total.checked_add(f.size).ok_or_else(||err("cache size overflow"))?;files.push((q.clone(),rel.to_owned(),f.size));}
    if total>num(v,"cache_limit_mib")?*1024*1024{return Err(err(format!("staging needs {total} bytes; increase cache limit if appropriate")))}
    let free=crate::storage::drives().into_iter().find(|d|d.mount=="/data").map(|d|d.free).unwrap_or(0);if free<total.saturating_add(513*1024*1024){return Err(err("not enough internal SSD free space (512 MiB reserve)"))}
    let pending=d.join(format!(".pending-{}",now()));fs::create_dir(&pending)?;let result=(||{let mut done=0u64;let mut manifest=Vec::new();for(q,rel,n)in &files{progress_phase("copy",rel,done,total);if flag(&profile,"debug"){log_event(&log_cfg,"cache_copy",rel);}if blocked(){return Err(err("game became active; cache preparation stopped"))}let f=pending.join(rel);local_dir(f.parent().ok_or_else(||err("missing parent"))?)?;let mut out=fs::OpenOptions::new().create_new(true).write(true).open(&f)?;let mut off=0u64;let mut sum=Crc::new();while off<*n{if blocked(){return Err(err("engine hold during copy"))}let len=(*n-off).min(MAX as u64)as usize;let(size,b)=c.request(3,q,off,len)?;if size!=*n||b.len()!=len{return Err(err("remote file changed or short read"))}out.write_all(&b)?;sum.update(&b);off+=len as u64;done+=len as u64;progress_phase("copy",rel,done,total);}out.sync_all()?;drop(out);if is_executable(rel){fs::set_permissions(&f,fs::Permissions::from_mode(0o777))?;}if local_crc(&f,*n)?!=sum.finish(){return Err(err(format!("cache checksum mismatch: {rel}")))}manifest.push(json!({"path":rel,"size":n,"crc32":sum.finish()}));}
        let param_path=pending.join("sce_sys/param.json");if fs::metadata(&param_path)?.len()>1024*1024{return Err(err("param.json too large"))}let param=fs::read(param_path)?;let(tid,title,version)=crate::scan::parse_param(&param)?;if fs::metadata(pending.join("eboot.bin"))?.len()==0{return Err(err("empty eboot"))}
        progress_phase("validate_archives",p,done,total);let archive=if fmt=="zstd"{validate_zstd(&mut c,&cat,p,&pending.join(index),&blocked)?}else{json!({"format":"lz4","verified":false,"reason":"full LZ4 validation not implemented"})};
        // PlayGo only in our own cache; never overwrite a supplied module or global AMPR.
        let mut playgo="off";if flag(&profile,"playgo")||flag(&profile,"force_playgo"){let mut present=false;for lib in ["fakelib2","fakelib"]{let dir=pending.join(lib);if dir.is_dir(){for item in fs::read_dir(&dir)?{let item=item?;if item.file_name().to_string_lossy().eq_ignore_ascii_case("libScePlayGo.sprx"){present=true;}}}}if present{playgo="source-module-preserved";}else{let lib=if pending.join("fakelib2").is_dir(){"fakelib2"}else{"fakelib"};local_dir(&pending.join(lib))?;let name=format!("{lib}/libScePlayGo.sprx");let data=include_bytes!("../vendor/pgo_stub/libScePlayGo.sprx");let path=pending.join(&name);let mut f=fs::OpenOptions::new().write(true).create_new(true).open(&path)?;f.write_all(data)?;f.sync_all()?;drop(f);fs::set_permissions(&path,fs::Permissions::from_mode(0o777))?;manifest.push(json!({"path":name,"size":data.len(),"crc32":crc(data)}));playgo="bundled-stub-staged";}}
        // Detect a library change across the staging transaction. Old servers cannot
        // detect same-size edits; reuse is disabled for them.
        if snapshot(&catalog(&mut c)?,p)!=snap{return Err(err("source changed while preparing cache"))}if blocked(){return Err(err("engine hold before cache publication"))}
        progress_phase("publish_cache",p,done,total);let options=runtime_options(v);let config=json!({"schema":2,"host":v["host"],"port":v["port"],"remote_root":p,"format":fmt,"title_id":tid,"profile":profile,"options":options,"archive":archive,"runtime_installed":false});write_new(&pending.join("network.json"),&config)?;let config_path=pending.join("network.json");let len=fs::metadata(&config_path)?.len();manifest.push(json!({"path":"network.json","size":len,"crc32":local_crc(&config_path,len)?}));
        let source=json!({"schema":2,"title_id":tid,"title_name":title,"version":version,"host":v["host"],"port":v["port"],"remote_root":p,"format":fmt,"bytes":done,"files":manifest,"catalog":snap,"profile":profile,"runtime_options":options,"archive":archive,"playgo":playgo,"skipped_source_ampr":skipped_ampr,"launch_ready":false,"network_runtime_installed":false});write_new(&pending.join(".monkey-network-source.json"),&source)?;let final_dir=d.join(format!(".cache-{}",now()));fs::rename(&pending,&final_dir)?;atomic_json(&d.join("current.json"),&json!({"path":final_dir,"launch_ready":false}))?;Ok(json!({"ok":true,"reused":false,"bytes":done,"files":manifest.len(),"path":final_dir,"archive":archive,"playgo":playgo,"skipped_source_ampr":skipped_ampr,"cache_verified":true,"launch_ready":false,"message":"Network cache staged; use Install to Home"}))})();match &result{Ok(_)=>log_event(&log_cfg,"cache_prepare","verified and published"),Err(e)=>{log_event(&log_cfg,"cache_prepare",&e.to_string());let _=fs::remove_dir_all(&pending);}}result
}
pub fn handle(method:&str,path:&str,body:&[u8],blocked:impl Fn()->bool)->(u16,String){let Ok(_guard)=LOCK.try_lock() else{return (409,json!({"error":"network operation busy"}).to_string())};let op=path.trim_start_matches("/api/banana-network/");let res=(||->io::Result<Value>{let mut v=load()?;if method=="GET"&&op=="settings"{return Ok(v)}
if method=="GET"&&op=="logs"{
    let p=root().join("logs/network.jsonl");
    let mut f=match fs::symlink_metadata(&p){Ok(m) if m.is_file()&&!m.file_type().is_symlink()&&m.len()<=3*1024*1024=>fs::File::open(&p)?,Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(json!({"logging":v["logging"],"log":""})),Ok(_)=>return Err(err("unsafe or oversized log")),Err(e)=>return Err(e)};
    use std::io::{Seek,SeekFrom};let size=f.metadata()?.len();f.seek(SeekFrom::Start(size.saturating_sub(65536)))?;let mut data=Vec::new();f.take(65536).read_to_end(&mut data)?;return Ok(json!({"logging":v["logging"],"log":String::from_utf8_lossy(&data)}))
}if method!="POST"{return Err(err("invalid method"))}let b:Value=serde_json::from_slice(body).map_err(|e|err(e.to_string()))?;if op=="settings"{let obj=b.as_object().ok_or_else(||err("settings object required"))?;for(k,x)in obj{if v.get(k).is_none(){return Err(err("unknown setting"))}v[k]=x.clone();}validate(&v)?;atomic_json(&root().join("config/settings.json"),&v)?;return Ok(v)}let mut result=(||->io::Result<Value>{match op{"browse"=>{let mut c=Conn::open(&v)?;let cat=catalog(&mut c)?;let mut folders=BTreeSet::new();let scope=string(&v,"root")?;for p in cat.keys(){if let Some(r)=relative(p,scope){if let Some((first,_))=r.split_once('/') {folders.insert(join(scope,first));}}}let mut entries=games(&v,&cat);for g in &mut entries{let p=string(g,"path")?.to_owned();match game_identity(&mut c,&cat,&p){Ok((tid,title,version))=>{g["title_id"]=json!(tid);g["title_name"]=json!(title);g["version"]=json!(version);},Err(e)=>{g["identity_error"]=json!(e.to_string());}}}Ok(json!({"games":entries,"folders":folders,"root":scope,"launch_ready":false}))},"test"=>{let start=std::time::Instant::now();let mut c=Conn::open(&v)?;let (_,data)=c.request(4,"",0,0)?;let stats:Value=serde_json::from_slice(&data).map_err(|e|err(e.to_string()))?;Ok(json!({"connected":true,"ms":start.elapsed().as_millis().min(u64::MAX as u128) as u64,"stats":stats}))},"stage"=>stage(&v,string(&b,"path")?,b["force"].as_bool().unwrap_or(false),blocked),"profile"=>{let p=string(&b,"path")?;let mut c=Conn::open(&v)?;let cat=catalog(&mut c)?;let g=games(&v,&cat).into_iter().find(|g|g["path"].as_str()==Some(p)).ok_or_else(||err("unknown game"))?;let d=root().join("games").join(key(&v,p,string(&g,"name")?));let profile=d.join("profile.json");let action=string(&b,"action")?;if action=="get"{return profile_for(&v,&d)}if action!="save"{return Err(err("invalid profile action"))}let mut merged=profile_for(&v,&d)?;for k in ["playgo","debug","logging","reconnect","ampr","fakelib","emulators_only","force_playgo","dlc"]{if let Some(x)=b.get(k){merged[k]=x.clone();}}let profile_data=normalized_profile(&v,&merged)?;atomic_json(&profile,&profile_data)?;Ok(profile_data)},"launch"=>Err(err("Use Install to Home in the full manager")),_=>Err(err("unknown network operation"))}})();if flag(&v,"debug"){if let Ok(ref mut data)=result{if let Some(obj)=data.as_object_mut(){obj.insert("debug".into(),json!({"operation":op,"server":v["host"],"port":v["port"],"timestamp_ms":now(),"runtime":"network-4.3"}));}}}match &result{Ok(_)=>log_event(&v,op,"ok"),Err(e)=>log_event(&v,op,&e.to_string())}result})();match res{Ok(v)=>(200,v.to_string()),Err(e)=>(409,json!({"error":e.to_string(),"launch_ready":false}).to_string())}}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};
    #[test]
    fn settings_and_paths() {
        let mut v=defaults();assert!(validate(&v).is_ok());
        v["enabled"]=json!(true);assert!(validate(&v).is_err());
        v["host"]=json!("fileserver.local");assert!(validate(&v).is_ok());
        assert!(safe_rel("Horizon Zero Dawn Remastered/ZSTD-MAX22/ampr_zstd.index"));
        for p in ["/etc/passwd","../foo","x/../y","x\\y","x//y", "x\0y"] {assert!(!safe_rel(p),"{p}");}
    }
    #[test]
    fn ssd_identity_uses_verified_staged_index_not_usb() {
        let dir = std::env::temp_dir().join(format!(
            "monkey-ssd-staged-identity-{}-{}", std::process::id(), now()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("ampr_zstd.index");
        let mut bytes = vec![0u8; 128];
        bytes[..8].copy_from_slice(b"AMPRZPK1");
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&128u32.to_le_bytes());
        bytes[24..40].fill(7);
        let mut cfg = json!({"archive":{"verified":true,"format":"zstd",
            "index_crc32":format!("{:08x}",crc(&bytes))}});
        fs::write(&path,&bytes).unwrap();
        assert_eq!(verified_staged_archive_id(&cfg,&dir,||false).unwrap(),[7;16]);
        assert!(verified_staged_archive_id(&cfg,&dir,||true).is_err());
        bytes[24] ^= 1;
        fs::write(&path,&bytes).unwrap();
        assert!(verified_staged_archive_id(&cfg,&dir,||false).is_err());
        cfg["archive"]["verified"] = json!(false);
        assert!(verified_staged_archive_id(&cfg,&dir,||false).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn actual_client_staging_on_loopback() {
        let dir=std::env::temp_dir().join(format!("monkey-network-client-{}-{}",std::process::id(),now()));
        std::env::set_var("MONKEY_NETWORK_TEST_ROOT",&dir);
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let port=listener.local_addr().unwrap().port();
        let worker=thread::spawn(move||{
            for _ in 0..3 {let (mut sock,_)=listener.accept().unwrap();sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let prefix="Game/ZSTD-MAX22/";
            let mut index=vec![0u8;128+32+8+8+1];index[..8].copy_from_slice(b"AMPRZPK1");
            index[8..12].copy_from_slice(&1u32.to_le_bytes());index[12..16].copy_from_slice(&128u32.to_le_bytes());index[16]=18;index[17]=22;index[20..24].copy_from_slice(&1u32.to_le_bytes());index[24..40].fill(7);
            for(at,n)in [(40,1u64),(48,1),(56,128),(64,160),(72,168),(80,176),(88,1),(96,4)]{index[at..at+8].copy_from_slice(&n.to_le_bytes());}
            index[128..136].copy_from_slice(&hash("a").to_le_bytes());index[136..144].copy_from_slice(&4u64.to_le_bytes());index[152..154].copy_from_slice(&1u16.to_le_bytes());index[160..168].copy_from_slice(&(64u64|(3u64<<44)).to_le_bytes());index[168..176].copy_from_slice(&68u64.to_le_bytes());index[176]=b'a';let hc=crc(&index[..128]);let pc=crc(&index[128..]);index[112..116].copy_from_slice(&pc.to_le_bytes());index[116..120].copy_from_slice(&hc.to_le_bytes());
            let mut pak=vec![0u8;68];pak[..8].copy_from_slice(b"AMPRZDT1");pak[8..12].copy_from_slice(&1u32.to_le_bytes());pak[12..16].copy_from_slice(&64u32.to_le_bytes());pak[20..24].copy_from_slice(&1u32.to_le_bytes());pak[24..40].fill(7);pak[40..48].copy_from_slice(&4u64.to_le_bytes());let hc=crc(&pak[..64]);pak[60..64].copy_from_slice(&hc.to_le_bytes());pak[64..].copy_from_slice(b"data");
            let files=BTreeMap::from([(format!("{prefix}eboot.bin"),b"boot".to_vec()),(format!("{prefix}sce_sys/param.json"),b"{\"titleId\":\"PPSA12345\"}".to_vec()),(format!("{prefix}ampr_zstd.index"),index),(format!("{prefix}fakelib/libSceAmpr.sprx"),b"old ampr".to_vec()),(format!("{prefix}ampr_zstd-000.pak"),pak)]);
            loop {let mut h=[0;28];if sock.read_exact(&mut h).is_err(){break}
                assert_eq!(&h[..4],b"BNP2");let op=u32::from_be_bytes(h[4..8].try_into().unwrap());let id=&h[8..12];let off=u64::from_be_bytes(h[12..20].try_into().unwrap()) as usize;let np=u32::from_be_bytes(h[20..24].try_into().unwrap()) as usize;let n=u32::from_be_bytes(h[24..28].try_into().unwrap()) as usize;
                let mut p=vec![0;np];sock.read_exact(&mut p).unwrap();let path=String::from_utf8(p).unwrap();
                let (size,b)=if op==1 {(0,serde_json::to_vec(&files.iter().map(|(p,b)|json!({"path":p,"size":b.len(),"revision":"test-v1"})).collect::<Vec<_>>()).unwrap())}else{assert_eq!(op,3);if path.ends_with(".pak"){assert_eq!((off,n),(0,64),"only archive header may be read");}assert!(!is_source_ampr(&path),"do not copy local AMPR");let b=&files[&path];(b.len() as u64,b[off..(off+n).min(b.len())].to_vec())};
                let mut r=b"BNP2".to_vec();r.extend(0u32.to_be_bytes());r.extend(id);r.extend(size.to_be_bytes());r.extend((b.len() as u32).to_be_bytes());r.extend(b);sock.write_all(&r).unwrap();
            }}
        });
        let mut v=defaults();v["enabled"]=json!(true);v["host"]=json!("127.0.0.1");v["port"]=json!(port);
        let result=stage(&v,"Game/ZSTD-MAX22",false,||false).unwrap();let cache=PathBuf::from(result["path"].as_str().unwrap());
        assert_eq!(fs::read(cache.join("eboot.bin")).unwrap(),b"boot");assert!(!cache.join("ampr_zstd-000.pak").exists());assert_eq!(result["launch_ready"],false);assert_eq!(result["archive"]["verified"],true);assert!(!cache.join("fakelib/libSceAmpr.sprx").exists());assert!(cache.join("fakelib/libScePlayGo.sprx").is_file());assert_ne!(fs::metadata(cache.join("eboot.bin")).unwrap().permissions().mode()&0o111,0);let r=stage(&v,"Game/ZSTD-MAX22",false,||false).unwrap();assert_eq!(r["reused"],true);assert_eq!(r["path"],result["path"]);fs::write(cache.join("eboot.bin"),b"BAD!").unwrap();let repaired=stage(&v,"Game/ZSTD-MAX22",false,||false).unwrap();assert_eq!(repaired["reused"],false);let repaired_path=PathBuf::from(repaired["path"].as_str().unwrap());assert_eq!(fs::read(repaired_path.join("eboot.bin")).unwrap(),b"boot");assert_eq!(fs::read(cache.join("eboot.bin")).unwrap(),b"BAD!");worker.join().unwrap();
        fs::remove_dir_all(&dir).unwrap();std::env::remove_var("MONKEY_NETWORK_TEST_ROOT");
    }
}

const REPLICA_MAX_ROOTS:usize=1;
const REPLICA_ROOT_BYTES:usize=1024;
type ReplicaStamp=[u64;7];

fn replica_stamp(m:&fs::Metadata)->ReplicaStamp {
    use std::os::unix::fs::MetadataExt;
    [m.size(),m.dev(),m.ino(),m.mtime() as u64,m.mtime_nsec() as u64,
     m.ctime() as u64,m.ctime_nsec() as u64]
}
fn replica_file(p:&Path)->io::Result<(fs::File,ReplicaStamp)> {
    let before=fs::symlink_metadata(p)?;
    if !before.is_file()||before.file_type().is_symlink(){return Err(err("replica is not a regular file"))}
    let f=fs::File::open(p)?;
    let after=f.metadata()?;
    if !after.is_file()||replica_stamp(&before)!=replica_stamp(&after){return Err(err("replica changed while opening"))}
    Ok((f,replica_stamp(&after)))
}
/// Read the identity from a staged, verified archive, even without USB.
pub(crate) fn verified_staged_archive_id(
    cfg: &Value, app0: &Path, blocked: impl Fn() -> bool,
) -> io::Result<[u8;16]> {
    let archive = &cfg["archive"];
    if archive["verified"] != true || archive["format"] != "zstd" {
        return Err(err("SSD requires a verified staged ZSTD archive"));
    }
    let expected = archive["index_crc32"].as_str()
        .and_then(|v| u32::from_str_radix(v, 16).ok())
        .ok_or_else(|| err("Missing verified staged index CRC"))?;
    let path = app0.join("ampr_zstd.index");
    let (mut file, stamp) = replica_file(&path)?;
    if !(128..=64*1024*1024).contains(&stamp[0]) || blocked() {
        return Err(err("Invalid or unavailable staged SSD index"));
    }
    let mut header = [0u8;128];
    file.read_exact(&mut header)?;
    if &header[..8] != b"AMPRZPK1" || u32le(&header,8)? != 1
        || u32le(&header,12)? != 128
    {
        return Err(err("Invalid staged SSD index header"));
    }
    let mut crc = Crc::new();
    crc.update(&header);
    let mut buf = vec![0u8;64*1024];
    let mut left = stamp[0] - header.len() as u64;
    while left != 0 {
        if blocked() { return Err(err("Engine hold during SSD index validation")); }
        let n = left.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        crc.update(&buf[..n]);
        left -= n as u64;
    }
    if blocked() || crc.finish() != expected
        || replica_stamp(&file.metadata()?) != stamp
        || replica_stamp(&fs::symlink_metadata(&path)?) != stamp
    {
        return Err(err("Verified staged SSD index changed"));
    }
    Ok(header[24..40].try_into().unwrap())
}

fn compare_index(a:&Path,b:&Path,blocked:&impl Fn()->bool)->io::Result<bool>{
    let ap=a;
    let bp=b;
    let(mut a,sa)=replica_file(ap).map_err(|e|err(format!("{}: {e}",ap.display())))?;
    let(mut b,sb)=replica_file(bp).map_err(|e|err(format!("{}: {e}",bp.display())))?;
    if sa[0]!=sb[0]{return Err(err(format!("index size mismatch: expected {}, actual {}",sa[0],sb[0])))}
    let mut x=vec![0u8;65536];let mut y=vec![0u8;65536];let mut left=sa[0];
    while left!=0{
        if blocked(){return Err(err("engine hold during replica verification"))}
        let n=left.min(x.len()as u64)as usize;
        a.read_exact(&mut x[..n]).map_err(|e|err(format!("{}: {e}",ap.display())))?;
        b.read_exact(&mut y[..n]).map_err(|e|err(format!("{}: {e}",bp.display())))?;
        if x[..n]!=y[..n]{return Err(err(format!("index content mismatch at range starting {}",sa[0]-left)))}left-=n as u64;
    }
    if replica_stamp(&a.metadata().map_err(|e|err(format!("{}: {e}",ap.display())))?)==sa
        &&replica_stamp(&b.metadata().map_err(|e|err(format!("{}: {e}",bp.display())))?)==sb {Ok(true)}else{Err(err("index metadata changed during comparison"))}
}
fn encode_replica_plan(archive_id:[u8;16],volumes:usize,roots:&[(String,Vec<ReplicaStamp>)])->io::Result<Vec<u8>> {
    if volumes==0||volumes>4096||roots.len()>REPLICA_MAX_ROOTS{return Err(err("invalid replica plan geometry"))}
    let mut b=b"BREP0001".to_vec();
    b.extend((volumes as u32).to_le_bytes());b.extend((roots.len()as u16).to_le_bytes());b.extend([0u8;2]);b.extend(archive_id);
    for(root,stamps)in roots{
        if root.len()>960||!root.starts_with('/')||root.as_bytes().contains(&0)||stamps.len()!=volumes{return Err(err("invalid replica root"))}
        b.extend((root.len()as u16).to_le_bytes());b.extend(root.as_bytes());b.resize(b.len()+REPLICA_ROOT_BYTES-root.len(),0);
        for stamp in stamps{for field in stamp{b.extend(field.to_le_bytes());}}
    }
    Ok(b)
}
// The normal reader needs only the already verified archive and USB root.
// Keep the full BREP plan for the offline cache writer's independent
// mutation checks; never stage those file identities into a new runtime mount.
pub(crate) fn usb_runtime_locator(plan:&[u8])->io::Result<Vec<u8>> {
    let base=32+2+REPLICA_ROOT_BYTES;
    if plan.len()<base || &plan[..8]!=b"BREP0001" || plan[12..16]!=[1,0,0,0] {
        return Err(err("invalid verified USB source plan"))
    }
    let volumes=u32::from_le_bytes(plan[8..12].try_into().unwrap())as usize;
    if volumes==0 || volumes>4096 || plan.len()!=base+56*volumes {
        return Err(err("invalid verified USB source geometry"))
    }
    let n=u16::from_le_bytes(plan[32..34].try_into().unwrap())as usize;
    if n==0 || n>960 || plan[34..34+n].contains(&0) || plan[34+n..base].iter().any(|&b|b!=0) {
        return Err(err("invalid verified USB source root"))
    }
    let mut locator=plan[..base].to_vec();
    locator[..8].copy_from_slice(b"BUSB0001");
    Ok(locator)
}
pub(crate) fn split_plan(cfg:&Value,app0:&Path,candidates:&[PathBuf],blocked:impl Fn()->bool)->io::Result<Vec<u8>> {
    let archive=&cfg["archive"];
    if archive["verified"]!=true || archive["format"]!="zstd" {return Err(err("Dual requires verified ZSTD"))}
    let volumes=archive["volumes"].as_array().ok_or_else(||err("Missing volume list"))?;
    if volumes.is_empty() || volumes.len()>4096 {return Err(err("Invalid volume count"))}
    let index=app0.join("ampr_zstd.index");
    let (mut file,stamp)=replica_file(&index).map_err(|e|err(format!("{}: {e}",index.display())))?;
    let mut h=[0u8;40];
    file.read_exact(&mut h).map_err(|e|err(format!("{}: {e}",index.display())))?;
    if &h[..8]!=b"AMPRZPK1" {return Err(err(format!("{}: invalid index",index.display())))}
    let mut id=[0;16];
    id.copy_from_slice(&h[24..40]);
    let mut last_failure="No scanned USB copy for this title".to_owned();
    for root in candidates {
        if blocked(){return Err(err("Close active game first"))}
        if !(0..=7).any(|i|root.starts_with(format!("/mnt/usb{i}"))) {
            last_failure=format!("{}: not a USB root",root.display());continue
        }
        match fs::canonicalize(root) {
            Ok(path) if &path==root=>{},
            Ok(_)=>{last_failure=format!("{}: noncanonical replica root",root.display());continue},
            Err(e)=>{last_failure=format!("{}: {e}",root.display());continue},
        }
        let Some(name)=root.to_str().filter(|n|n.len()<=960) else {
            last_failure=format!("{}: USB root encoding/length invalid",root.display());continue
        };
        let usb_index=root.join("ampr_zstd.index");
        match compare_index(&index,&usb_index,&blocked) {
            Ok(true)=>{},
            _ if blocked()=>return Err(err("Close active game first")),
            Ok(false)=>{last_failure=format!("{}: index comparison failed",usb_index.display());continue},
            Err(e)=>{last_failure=format!("{}: {e}",usb_index.display());continue},
        }
        let mut stamps=Vec::with_capacity(volumes.len());
        for (i,v) in volumes.iter().enumerate() {
            if blocked(){return Err(err("Close active game first"))}
            let filename=format!("ampr_zstd-{i:03}.pak");
            let path=root.join(&filename);
            if v["name"].as_str()!=Some(filename.as_str()){return Err(err(format!("{}: wrong volume order",path.display())))}
            let (mut f,st)=match replica_file(&path) {
                Ok(pair)=>pair,
                Err(e)=>{last_failure=format!("{}: {e}",path.display());break},
            };
            let mut header=[0u8;64];
            let expected_size=num(v,"size")?;
            if st[0]!=expected_size {
                last_failure=format!("{}: size mismatch: expected {}, actual {}",path.display(),expected_size,st[0]);break
            }
            if let Err(e)=f.read_exact(&mut header) {
                last_failure=format!("{}: volume header read: {e}",path.display());break
            }
            if &header[..8]!=b"AMPRZDT1"||header[24..40]!=id[..]
                ||u32le(&header,16)?!=i as u32||u32le(&header,20)?!=volumes.len() as u32 {
                last_failure=format!("{}: volume header identity/geometry mismatch",path.display());break
            }
            let expected=u32le(&header,60)?;
            header[60..64].fill(0);
            if crc(&header)!=expected || num(v,"header_crc32")?!=u64::from(expected) {
                last_failure=format!("{}: header CRC mismatch",path.display());break
            }
            if replica_stamp(&f.metadata().map_err(|e|err(format!("{}: {e}",path.display())))?)!=st {
                last_failure=format!("{}: file stamp changed during verification",path.display());break
            }
            stamps.push(st);
        }
        if stamps.len()==volumes.len() {
            if replica_stamp(&fs::symlink_metadata(&index).map_err(|e|err(format!("{}: {e}",index.display())))?)==stamp {
                return encode_replica_plan(id,volumes.len(),&[(name.to_owned(),stamps)])
            }
            last_failure=format!("{}: staged index stamp changed during verification",index.display());
        }
    }
    Err(err(format!("Dual requires a scanned USB copy with matching ZSTD index and volume headers; {last_failure}")))
}

#[cfg(test)]
mod usb_preflight_tests {
    use super::*;
    #[test]
    fn runtime_locator_does_not_depend_on_file_stamp_values() {
        let a=encode_replica_plan([42;16],2,&[("/mnt/usb0/test".to_owned(),vec![[1;7];2])]).unwrap();
        let b=encode_replica_plan([42;16],2,&[("/mnt/usb0/test".to_owned(),vec![[999;7];2])]).unwrap();
        let locator=usb_runtime_locator(&a).unwrap();
        assert_eq!(locator,usb_runtime_locator(&b).unwrap());
        assert_eq!(&locator[..8],b"BUSB0001");
        assert_eq!(locator.len(),32+2+REPLICA_ROOT_BYTES);
        assert!(usb_runtime_locator(&a[..a.len()-1]).is_err());
    }
    #[test]
    fn usb_index_mismatch_reports_size_or_contents() {
        let dir=std::env::temp_dir().join(format!("monkey-usb-diag-{}-{}",std::process::id(),now()));
        fs::create_dir(&dir).unwrap();
        let a=dir.join("a.index");
        let b=dir.join("b.index");
        fs::write(&a,b"abcd").unwrap();
        fs::write(&b,b"abc").unwrap();
        assert!(compare_index(&a,&b,&||false).unwrap_err().to_string().contains("size mismatch"));
        fs::write(&b,b"abce").unwrap();
        assert!(compare_index(&a,&b,&||false).unwrap_err().to_string().contains("content mismatch"));
        fs::write(&b,b"abcd").unwrap();
        assert!(compare_index(&a,&b,&||false).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }
}
