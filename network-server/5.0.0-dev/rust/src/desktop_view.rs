// SPDX-License-Identifier: GPL-3.0-or-later
//! Native GDI presentation of the existing Monkey web dashboard.
//! No web engine and no network or disk activity in the paint path.
use super::{model,w};
use serde_json::Value;
use std::{mem,ptr};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

pub const fn rgb(r:u32,g:u32,b:u32)->u32{r|(g<<8)|(b<<16)}
pub const BG:u32=rgb(13,11,23);
pub const PANEL:u32=rgb(25,21,40);
pub const INPUT:u32=rgb(16,14,29);
pub const LINE:u32=rgb(57,49,79);
pub const TEXT:u32=rgb(237,241,247);
pub const MUTED:u32=rgb(153,167,185);
pub const ACCENT:u32=rgb(255,214,95);
pub const GREEN:u32=rgb(101,213,160);
pub const SOURCE:[u32;4]=[rgb(98,212,234),rgb(121,229,169),rgb(184,138,255),ACCENT];

pub struct Theme{pub normal:HFONT,pub heading:HFONT,pub large:HFONT,pub bold:HFONT,pub bg:HBRUSH,pub panel:HBRUSH,pub input:HBRUSH}
impl Theme{
    pub fn new()->Self{unsafe{
        let font=|size:i32,weight:i32|CreateFontW(-size,0,0,0,weight,0,0,0,1,0,0,5,0,w("Segoe UI").as_ptr());
        Self{normal:font(15,400),heading:font(20,650),large:font(29,650),bold:font(15,650),
             bg:CreateSolidBrush(BG),panel:CreateSolidBrush(PANEL),input:CreateSolidBrush(INPUT)}
    }}
}
impl Drop for Theme{fn drop(&mut self){unsafe{
    for h in [self.normal,self.heading,self.large,self.bold,self.bg,self.panel,self.input]{
        if !h.is_null(){DeleteObject(h);}
    }
}}}
pub unsafe fn fill(dc:HDC,r:RECT,color:u32){unsafe{let b=CreateSolidBrush(color);FillRect(dc,&r,b);DeleteObject(b);}}
pub unsafe fn box_round(dc:HDC,r:RECT,color:u32,border:u32){unsafe{
    let b=CreateSolidBrush(color);let p=CreatePen(PS_SOLID,1,border);
    let ob=SelectObject(dc,b);let op=SelectObject(dc,p);
    RoundRect(dc,r.left,r.top,r.right,r.bottom,12,12);
    SelectObject(dc,op);SelectObject(dc,ob);DeleteObject(p);DeleteObject(b);
}}
pub fn rect(x:i32,y:i32,w:i32,h:i32)->RECT{RECT{left:x,top:y,right:x+w.max(0),bottom:y+h.max(0)}}
pub unsafe fn words(dc:HDC,r:RECT,s:&str,font:HFONT,color:u32,align:u32){unsafe{
    let mut r=r;let old=SelectObject(dc,if font.is_null(){GetStockObject(DEFAULT_GUI_FONT)}else{font});
    SetBkMode(dc,TRANSPARENT as i32);SetTextColor(dc,color);
    let mut text=w(s);
    // DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX
    DrawTextW(dc,text.as_mut_ptr(),(text.len()-1) as i32,&mut r,0x20|0x4|0x8000|0x800|align);
    SelectObject(dc,old);
}}
pub unsafe fn line(dc:HDC,x:i32,y:i32,xx:i32,yy:i32,color:u32,width:i32){unsafe{
    let p=CreatePen(PS_SOLID,width,color);let old=SelectObject(dc,p);
    MoveToEx(dc,x,y,ptr::null_mut());LineTo(dc,xx,yy);SelectObject(dc,old);DeleteObject(p);
}}
pub unsafe fn brand(dc:HDC,t:&Theme,width:i32,version:&str,online:bool){unsafe{
    fill(dc,rect(0,0,width,99),BG);
    let mut info:BITMAPINFO=mem::zeroed();info.bmiHeader.biSize=mem::size_of::<BITMAPINFOHEADER>()as u32;
    info.bmiHeader.biWidth=76;info.bmiHeader.biHeight=-76;info.bmiHeader.biPlanes=1;info.bmiHeader.biBitCount=32;
    let pixels=include_bytes!("desktop_brand.bgra");
    StretchDIBits(dc,20,11,76,76,0,0,76,76,pixels.as_ptr().cast(),&info,0,SRCCOPY);
    words(dc,rect(110,22,width-270,29),"Monkey Network Server",t.heading,TEXT,0);
    words(dc,rect(110,53,width-270,23),&format!("Monkey Incorporate · Rust Engine · {version}"),t.normal,MUTED,0);
    words(dc,rect(width-255,22,92,28),if online{"Online"}else{"Offline"},t.bold,if online{GREEN}else{MUTED},2);
    line(dc,0,98,width,98,LINE,1);
}}
#[derive(Clone)]
pub struct Card{pub label:String,pub value:String,pub hint:String,pub color:u32}
fn card(label:&str,value:String,color:u32,hint:&str)->Card{Card{label:label.into(),value,hint:hint.into(),color}}
type Row=(String,String);
fn row(label:&str,v:String)->Row{(label.into(),v)}
fn n(v:&Value)->Option<f64>{v.as_f64().filter(|x|x.is_finite()&&*x>=0.0)}
fn fmt(v:Option<f64>,div:f64,unit:&str,digits:usize)->String{
    v.map(|x|format!("{:.*}{}",digits,x/div,unit)).unwrap_or_else(||"—".into())
}
fn cnt(v:&Value)->String{v.as_u64().map(|x|x.to_string()).unwrap_or_else(||"—".into())}
fn val(v:&Value)->String{match v{Value::Null=>"—".into(),Value::String(s)=>s.clone(),_=>v.to_string()}}
fn reason(v:&Value)->String{v.as_str().map(|s|s.replace('_'," ")).unwrap_or_else(||"—".into())}
fn when<'a>(ok:bool,v:&'a Value)->&'a Value{if ok{v}else{&Value::Null}}
fn ratio(a:Option<f64>,b:Option<f64>)->Option<f64>{a.zip(b.filter(|x|*x>0.0)).map(|(a,b)|a/b)}
fn mode(v:&Value)->String{match v.as_str(){Some("off")=>"OFF",Some("learn")=>"LEARN",Some("deep_learn")=>"DEEP LEARN",_=>"—"}.into()}
fn io_mode(v:&Value)->&'static str{match v.as_u64(){Some(1)=>"Single FREE",Some(2)=>"Dual FREE",Some(3)=>"SSD preparation",_=>"—"}}
fn usb(v:&Value)->&'static str{match v.as_u64(){Some(1)=>"Unavailable",Some(2)=>"Reader",Some(3)=>"Parked",Some(4)=>"Map Builder",Some(5)=>"Manager preparation",Some(6)=>"SSD Filler Ready",_=>"—"}}
fn bytes(v:&Value)->String{fmt(n(v),1048576.0," MiB",1)}
fn milliseconds(v:&Value)->String{fmt(n(v),1000.0," ms",3)}
fn count_rows(v:&Value,fields:&[(&str,&str)])->Vec<Row>{fields.iter().map(|(label,key)|row(label,cnt(&v[*key]))).collect()}
fn value_rows(v:&Value,fields:&[(&str,&str)])->Vec<Row>{fields.iter().map(|(label,key)|row(label,val(&v[*key]))).collect()}

pub enum Block{Cards(Vec<Card>),Table(String,Vec<Row>),Sources(Vec<(Card,Vec<Row>)>),Graph(String,Graph),Text(String,String)}
#[derive(Clone,Copy)]
pub enum Graph{Source,SourceLatency,Server,ServerLatency}
impl Graph{
    fn values(self,s:&model::Sample)->[Option<f64>;4]{match self{
        Self::Source=>[s.source[0],s.source[1],s.source[2],sum(s.source)],
        Self::SourceLatency=>[s.latency[0],s.latency[1],s.latency[2],None],
        Self::Server=>[s.server[0],s.server[1],s.server[2],None],
        Self::ServerLatency=>[s.server_latency,None,None,None],
    }}
    fn names(self)->&'static [&'static str]{match self{
        Self::Source=>&["LAN","USB","SSD","Total"],Self::SourceLatency=>&["LAN","USB","SSD"],
        Self::Server=>&["Network","Disk","Prefetch"],Self::ServerLatency=>&["Read latency"],
    }}
    fn latency(self)->bool{matches!(self,Self::SourceLatency|Self::ServerLatency)}
}
fn sum(s:[Option<f64>;3])->Option<f64>{Some(s[0]?+s[1]?+s[2]?)}
fn table(title:&str,rows:Vec<Row>)->Block{Block::Table(title.into(),rows)}
fn graph(title:&str,kind:Graph)->Block{Block::Graph(title.into(),kind)}
fn intelligence(v:&Value)->Vec<Block>{
    let t=&v["telemetry"];let l=&v["learning"];let timing=when(v["timing"]["available"]==true,&v["timing"]);
    let p=&l["ssd_planner"];let e=&p["build_execution"];let inv=&v["ssd_inventory"]["desired_map"];let io=&v["client_io"];
    let cs=&v["control_sync"];let report=&cs["latest"];let live=cs["available"]==true&&report["active"]==true;let s=when(live,report);
    let available=v["control_available"]==true;let running=&v["running"]["telemetry_mode"];let saved=&v["settings"]["telemetry_mode"];
    let telemetry=when(t["available"]==true,t);let learned=when(l["available"]==true,l);
    let mut out=vec![Block::Cards(vec![card("Running learning mode",if available{mode(running)}else{"Unavailable".into()},TEXT,""),card("Saved learning mode",mode(saved),TEXT,""),card("CONTROL service",if available{"Online".into()}else{"Unavailable".into()},if available{GREEN}else{MUTED},"")]),
        table("Learning Engine",vec![row("Learning configuration",if running.is_null()||saved.is_null(){"Unavailable".into()}else if running==saved{"No pending mode change".into()}else{"Restart required".into()}),row("OFF","No learning. Monitoring remains independent.".into()),row("LEARN","Collects block access history.".into()),row("DEEP LEARN","Collects block history and read timing.".into())])];
    let mut tel=vec![row("Telemetry status",if t["available"]!=true{"Unavailable".into()}else if n(&t["batches"]).unwrap_or(0.0)>0.0{"Receiving telemetry".into()}else{"Waiting for telemetry".into()})];
    tel.extend(count_rows(telemetry,&[("Received batches","batches"),("MTL1 batches","mtl1_batches"),("MTL2 batches","mtl2_batches"),("Dropped events","dropped_events"),("Invalid events","invalid_events"),("Counter resets","counter_resets")]));
    out.push(table("Learning Telemetry",tel));
    let mut learn=vec![row("Collection status",if learned.is_null(){"Unavailable".into()}else if learned["enabled"]==false{"OFF".into()}else if learned["enabled"]==true&&learned["deep"]==true{"DEEP LEARN".into()}else if learned["enabled"]==true{"LEARN".into()}else{"Unavailable".into()})];
    learn.extend(count_rows(learned,&[("Learned blocks","learned_blocks"),("Block capacity","block_capacity")]));
    learn.push(row("Block size",fmt(n(&learned["block_bytes"]),1024.0," KiB",0)));
    learn.extend(count_rows(learned,&[("Learning batches","batches"),("Successful events","successful_events"),("Failed events","failed_events"),("Invalid events","invalid_events")]));
    learn.push(row("Observed data",bytes(&learned["observed_bytes"])));
    learn.extend(count_rows(learned,&[("Rejected blocks","rejected_blocks"),("Tracked sessions","tracked_sessions"),("Evicted sessions","evicted_sessions")]));
    out.push(table("Learning Statistics",learn));
    let age=n(&timing["snapshot_age_ms"]);
    let mut tm=vec![row("Timing status",if timing.is_null(){"No timing sample".into()}else if age.is_some_and(|x|x>2000.0){"Cached snapshot".into()}else{"Latest observed window".into()})];
    for (name,key) in [("Observed span","observed_span_us"),("Active read time","active_us"),("Idle time between observed reads","idle_us"),("Parallel read time","parallel_us")]{tm.push(row(name,milliseconds(&timing[key])));}
    tm.push(row("Parallel share of observed span",fmt(ratio(n(&timing["parallel_us"]),n(&timing["observed_span_us"])).filter(|x|*x<=1.0).map(|x|x*100.0),1.0," %",1)));
    for (name,key) in [("LAN active time","lan_active_us"),("USB active time","usb_active_us"),("SSD active time","ssd_active_us"),("LAN + USB overlap","lan_usb_overlap_us"),("LAN + SSD overlap","lan_ssd_overlap_us"),("USB + SSD overlap","usb_ssd_overlap_us"),("All three sources overlap","all_sources_overlap_us")]{tm.push(row(name,milliseconds(&timing[key])));}
    tm.extend(count_rows(timing,&[("Peak concurrent reads","peak_parallel"),("Peak LAN reads","peak_lan"),("Peak USB reads","peak_usb"),("Peak SSD reads","peak_ssd"),("Retained intervals","retained_intervals"),("Dropped intervals","dropped_intervals"),("Invalid timing events","invalid_events"),("Grouped read windows (session)","grouped_windows"),("Dual dispatch samples (session)","queue_samples")]));
    tm.push(row("Average Dual dispatch wait",milliseconds(&timing["queue_average_us"])));
    tm.push(row("Peak Dual dispatch wait",milliseconds(&timing["queue_peak_us"])));
    tm.extend(count_rows(timing,&[("Peak waiting Dual windows","peak_queued_windows"),("Peak claimed Dual windows","peak_claimed_windows")]));
    let w=when(timing["data_wait"]["available"]==true,&timing["data_wait"]);
    let fresh=n(&w["received_age_ms"]).is_some_and(|x|x+age.unwrap_or(0.0)<=3000.0);
    tm.push(row("Data wait status",if w.is_null(){"Not measured"}else if !fresh{"Stale sample"}else if w["dual_active"]==true{"Waiting for Dual data"}else if w["mode"]==2{"Dual: not stalled"}else if w["mode"]==1{"Single: measuring blocking reads"}else{"Mode unknown"}.into()));
    tm.push(row("Dual whole-pool data wait (session)",milliseconds(&w["dual_wait_us"])));
    tm.push(row("Dual data wait episodes",cnt(&w["dual_episodes"])));
    let wait_ratio=if fresh&&w["mode"]==2{ratio(n(&w["dual_interval_wait_us"]),n(&w["interval_us"])).map(|x|x.min(1.0)*100.0)}else{None};
    tm.push(row("Dual data wait (latest interval)",fmt(wait_ratio,1.0," %",1)));
    tm.push(row("Single blocking read time (worker sum)",milliseconds(&w["single_worker_wait_us"])));
    tm.push(row("Single blocking read samples",cnt(&w["single_reads"])));
    tm.push(row("Snapshot age",fmt(age,1000.0," s",2)));
    out.push(table("Timing & Parallelism",tm));
    let elive=e["available"]==true&&e["session"].is_string();
    let same_io=elive&&io["available"]==true&&io["session"]==e["session"]&&n(&io["age_ms"]).is_some_and(|x|x<=3000.0);
    let same_inv=elive&&inv["available"]==true&&inv["fresh"]==true&&inv["session"]==e["session"];
    let ack=match s["ack_state"].as_u64(){Some(1)=>"Accepted",Some(2)=>"Running",Some(3)=>"Done",Some(4)=>"Rejected",Some(5)=>"Failed",Some(6)=>"Cancelled",_=>"—"};
    let dec=&p["decision"];
    out.push(table("SSD Assist",vec![
        row("PS5 CONTROL heartbeat",if cs["available"]!=true{"Unavailable".into()}else if report.is_null(){"Waiting for PS5 heartbeat".into()}else if !live{"Heartbeat stale".into()}else{format!("Connected · {} active",cnt(&cs["active_sessions"]))}),
        row("Active FREE mode",io_mode(&s["active_mode"]).into()),row("USB assignment",usb(&s["usb_state"]).into()),
        row("SSD map used",fmt(n(&s["used_blocks"]),4.0," MiB",2)),row("SSD current capacity limit",fmt(n(&s["target_mib"]),1.0," MiB",0)),row("SSD maximum capacity",fmt(n(&s["max_mib"]),1.0," MiB",0)),
        row("Last command acknowledgement",if ack=="—"||s["ack_id"].is_null(){"—".into()}else{format!("#{} · {ack}",val(&s["ack_id"]))}),
        row("CONTROL plan service",if p["available"]==true{"Online / planning"}else if p["reason"]=="learning_off"{"Learning OFF"}else{"Waiting for CONTROL or measurement"}.into()),
        row("SSD candidate blocks",cnt(&dec["candidate_blocks"])),row("Recommended SSD capacity",fmt(n(&dec["recommended_mib"]),1.0," MiB",0)),
        row("Capacity decision",reason(if dec["reason"].is_string(){&dec["reason"]}else{&p["reason"]})),row("Learned block count",cnt(&learned["learned_blocks"])),
        row("PS5 copy prerequisite",reason(when(same_io,&io["ssd_gate"]))),row("Build requests observed",cnt(when(elive,&e["begin_attempts"]))),row("Last authorization response",reason(when(elive,&e["last_begin"]["result"]))),
        row("Missing / copyable blocks",if same_inv{format!("{} / {}",cnt(&inv["missing_blocks"]),cnt(&inv["copy_candidates"]))}else{"—".into()}),
        row("Plan execution",if elive{format!("{} · {}",reason(&e["state"]),reason(&e["reason"]))}else{reason(&e["reason"])}),
        row("Reported progress",if elive&&n(&e["reported_total"]).is_some_and(|x|x>0.0){format!("{} / {}",cnt(&e["reported_done"]),cnt(&e["reported_total"]))}else{"—".into()}),
        row("Published SSD blocks",cnt(when(elive,&e["published_blocks"]))),
        row("Last confirmed build result",if elive&&!e["last_terminal"].is_null(){format!("{} · {} blocks",reason(&e["last_terminal"]["result"]),cnt(&e["last_terminal"]["blocks"]))}else{"—".into()}),
        row("Actual SSD reads / sampled interval",cnt(when(same_io,&io["ssd"]["interval_reads"])))]));
    if live&&s["wire_version"]=="MCS2"{out.push(table("Observed MCS2 policy",value_rows(&s["policy"],&[("SSD enabled","ssd_enabled"),("Update during game","update_during_game"),("Cache writable","cache_writable"),("Configured minimum (MiB)","min_mib"),("Configured initial (MiB)","initial_mib"),("Configured maximum (MiB)","max_mib")])));}
    out
}
pub fn blocks(page:usize,state:Option<&Value>,history:&model::History,graph_latency:bool,events:&str,manager:&Value)->Vec<Block>{
    let Some(v)=state else{return vec![Block::Text("Waiting for server".into(),"No live management snapshot.".into())]};
    let stats=&v["stats"];let run=&v["running"];let t=when(v["telemetry"]["available"]==true,&v["telemetry"]);
    let io=&v["client_io"];let fresh=io["available"]==true&&n(&io["age_ms"]).is_some_and(|x|x<=3000.0);
    let last=history.samples.back();let source=last.map(|s|s.source).unwrap_or([None;3]);let latency=last.map(|s|s.latency).unwrap_or([None;3]);let server=last.map(|s|s.server).unwrap_or([None;3]);
    let sample_count=format!("{} / 120",history.samples.len());
    let rate=|x|fmt(x,1.0," MB/s",1);
    let hits=n(&stats["hits"]).zip(n(&stats["misses"])).and_then(|(h,m)|ratio(Some(h),Some(h+m))).map(|x|x*100.0);
    let source_cards=||["lan","usb","ssd"].iter().enumerate().map(|(i,k)|{
        let a=when(fresh,&io[*k]);let positive=source[i].is_some_and(|x|x>0.0);
        let hint=if !fresh{"Measurement stale or unavailable"}else if positive{"Receiving data"}else if source[i].is_some(){"No bytes reported in interval"}else{"No interval sample"};
        (card(&k.to_uppercase(),rate(source[i]),SOURCE[i],hint),vec![
            row("Interval latency",fmt(latency[i],1.0," ms",3)),
            row("Average latency",milliseconds(&a["average_latency_us"])),row("Peak latency",milliseconds(when(n(&a["reads"]).is_some_and(|x|x>0.0),&a["latency_peak_us"]))),row("Total received",bytes(&a["bytes"])),row("Read requests",cnt(&a["reads"])),row("Reported errors",cnt(&a["errors"]))])
    }).collect();
    match page{
        0=>vec![Block::Cards(vec![card("DATA throughput",rate(server[0]),TEXT,""),card("Active connections",cnt(&stats["connections"]),TEXT,""),card("Cache hit rate",fmt(hits,1.0," %",1),TEXT,""),card("Server average read latency",fmt(ratio(n(&stats["read_ns"]),n(&stats["requests"])),1e6," ms",3),TEXT,"")]),
            table("RAM Cache",vec![row("Used / budget",format!("{} / {}",bytes(&stats["cache_bytes"]),bytes(&stats["budget_bytes"]))),row("Available system memory",bytes(when(stats["memory_known"]==true,&stats["memory_available"]))),row("Prefetch budget",bytes(&stats["prefetch_bytes"])),row("Cache entries",cnt(&stats["rust_cache_entries"])),row("Cache hits",cnt(&stats["hits"])),row("Cache misses",cnt(&stats["misses"])),row("Cache evictions",cnt(&stats["evictions"])),row("Shared read joins",cnt(&stats["shared_read_joins"])),row("Prefetch disk bytes",bytes(&stats["prefetch_disk_bytes"]))]),
            table("DATA Service",vec![row("Listener",format!("{}:{}",val(&run["bind"]),val(&run["port"]))),row("Total sent",bytes(&stats["network_bytes"])),row("Read requests",cnt(&stats["requests"])),row("Read failures",cnt(&stats["failures"])),row("Active reads",cnt(&stats["rust_active_reads"])),row("Disk bytes read",bytes(&stats["disk_bytes"])),row("Peak request latency",fmt(n(&stats["max_read_ns"]),1e6," ms",3)),row("Successful reads",cnt(&stats["successful_reads"])),row("Uptime",fmt(n(&stats["uptime_seconds"]),1.0," s",0)),row("Library files",cnt(&stats["files"])),row("Library titles",cnt(&stats["games"])),row("Last PAK",val(&stats["last_pak"]))]),
            table("CONTROL Service",vec![row("Availability",if v["control_available"]==true{"Available"}else{"Disabled or unavailable"}.into()),row("Telemetry batches",cnt(&t["batches"])),row("Reported dropped events",cnt(&t["dropped_events"])),row("Invalid batches",cnt(&t["invalid_batches"]))]),Block::Sources(source_cards())],
        1=>vec![Block::Cards((0..4).map(|i|card(["LAN","USB","SSD","Total"][i],rate(if i==3{sum(source)}else{source[i]}),SOURCE[i],"")).collect()),
            graph(if graph_latency{"Source latency · Last 60 seconds"}else{"Source throughput · Last 60 seconds"},if graph_latency{Graph::SourceLatency}else{Graph::Source}),
            table("Measurement status",vec![row("PS5 telemetry",if fresh{"Measured on PS5"}else{"Stale or unavailable"}.into()),row("Runtime assignment",if fresh{format!("{} · USB {}",io_mode(&io["active_mode"]),usb(&io["usb_state"]))}else{"—".into()}),row("LAN interval latency",fmt(latency[0],1.0," ms",3)),row("USB interval latency",fmt(latency[1],1.0," ms",3)),row("SSD interval latency",fmt(latency[2],1.0," ms",3)),row("Dropped events",cnt(&t["dropped_events"])),row("Invalid batches",cnt(&t["invalid_batches"])),row("Decoder telemetry","Not available in current telemetry".into()),row("History samples",sample_count)])],
        2=>vec![Block::Cards(vec![card("DATA network throughput",rate(server[0]),SOURCE[0],"Server payload bytes sent"),card("Disk read throughput",rate(server[1]),SOURCE[1],"Reported server disk reads"),card("Prefetch disk throughput",rate(server[2]),SOURCE[2],"Reported prefetch disk bytes"),card("Average interval read latency",fmt(last.and_then(|s|s.server_latency),1.0," ms",3),ACCENT,"Server request latency")]),
            graph("Throughput · Last 60 seconds",Graph::Server),graph("Read latency · Last 60 seconds",Graph::ServerLatency),
            Block::Cards(vec![card("Active connections",cnt(&stats["connections"]),TEXT,""),card("Active reads",cnt(&stats["rust_active_reads"]),TEXT,""),card("Read failures",cnt(&stats["failures"]),TEXT,""),card("Cache hit ratio",fmt(hits,1.0," %",1),TEXT,"")]),
            table("System RAM",vec![row("Total RAM",fmt(n(when(stats["memory_known"]==true,&stats["memory_total"])),1073741824.0," GiB",1)),row("Available RAM",fmt(n(when(stats["memory_known"]==true,&stats["memory_available"])),1073741824.0," GiB",1))]),
            table("RAM Cache",vec![row("Cache used",bytes(&stats["cache_bytes"])),row("Cache budget",bytes(&stats["budget_bytes"])),row("Budget utilization",fmt(ratio(n(&stats["cache_bytes"]),n(&stats["budget_bytes"])).map(|x|x*100.0),1.0," %",1))]),
            table("Measurement totals",vec![row("DATA bytes sent",bytes(&stats["network_bytes"])),row("Disk bytes read",bytes(&stats["disk_bytes"])),row("History samples",sample_count)])],
        3=>vec![Block::Cards(vec![card("Total received throughput",rate(sum(source)),TEXT,""),card("Sources reporting positive throughput",if fresh&&source.iter().any(Option::is_some){format!("{} / 3",source.iter().filter(|x|x.is_some_and(|n|n>0.0)).count())}else{"—".into()},TEXT,""),card("Dropped events",cnt(&t["dropped_events"]),TEXT,""),card("Invalid batches",cnt(&t["invalid_batches"]),TEXT,"")]),
            Block::Sources(source_cards()),graph("Source throughput · Last 60 seconds",Graph::Source),graph("Source latency · Last 60 seconds",Graph::SourceLatency),
            table("Measurement information",vec![row("History samples",sample_count),row("Physical drive capacity","Not reported".into()),row("Physical drive model","Not reported".into()),row("Physical drive utilization","Not reported".into())])],
        4=>vec![table("Catalogue",vec![row("Scan status",match v["native_scan"]["running"].as_bool(){Some(true)=>"Scanning",Some(false)=>"Idle",None=>"Unavailable"}.into()),row("Completed scans",cnt(&v["native_scan"]["completed"])),row("Failed scans",cnt(&v["native_scan"]["failed"]))]),table("Active library folders",run["roots"].as_array().into_iter().flatten().map(|r|row(r["alias"].as_str().unwrap_or(""),val(&r["path"]))).collect())],
        5=>vec![table("Current running configuration",model::SERVER_FIELDS.iter().map(|(k,label,_)|row(label,format!("Running: {}   |   Saved: {}",val(&run[*k]),val(&v["settings"][*k])))).collect())],
        6=>vec![table("Latest observed CONTROL report",value_rows(&v["control_sync"]["latest"],&[("Active session","active"),("Wire version","wire_version"),("Archive","archive"),("Session","session"),("SSD used blocks","used_blocks"),("SSD target (MiB)","target_mib"),("SSD max (MiB)","max_mib")])),table("PS5 preparation queue",value_rows(manager,&[("Pending titles","pending_titles"),("Active","active"),("Last result","last"),("Deferred count","deferred_count")])),table("Home refresh queue",value_rows(&manager["home_refresh"],&[("Waiting for idle console","held"),("Pending titles","pending"),("Active title","active"),("Last result","last"),("Status error","error")]))],
        7=>{let mut b=intelligence(v);if !manager.is_null(){b.push(table("Manual SSD preparation",value_rows(manager,&[("Pending titles","pending_titles"),("Active","active"),("Last result","last"),("Deferred count","deferred_count")])));b.push(table("Home refresh queue",value_rows(&manager["home_refresh"],&[("Waiting for idle console","held"),("Pending titles","pending"),("Active title","active"),("Last result","last"),("Status error","error")])));}b}
        8=>vec![Block::Text("Server Event Log".into(),events.to_owned())],
        9=>vec![table("Settings activation",vec![
            row("Connection & library","Saved on PS5; check connection after changing host or port.".into()),
            row("Runtime defaults","Next applicable install or Home refresh.".into()),
            row("Local fallback & readers","Next Home mount; saved server SSD policy overrides local SSD preferences.".into()),
            row("Title-specific SSD policy","PS5 Settings; the server remains the authority.".into()),
        ])],
        _=>vec![],
    }
}

fn height(b:&Block)->i32{match b{Block::Cards(_)=>116,Block::Table(_,rows)=>66+rows.len() as i32*31,Block::Sources(s)=>128+s.iter().map(|(_,r)|r.len()as i32*31).max().unwrap_or(0),Block::Graph(..)=>330,Block::Text(_,s)=>66+(s.lines().count().max(1)as i32)*24}}
pub fn document_height(blocks:&[Block])->i32{16+blocks.iter().map(|b|height(b)+14).sum::<i32>()}
unsafe fn draw_card(dc:HDC,t:&Theme,r:RECT,c:&Card){unsafe{
    box_round(dc,r,PANEL,LINE);
    words(dc,rect(r.left+16,r.top+10,r.right-r.left-32,24),&c.label,t.normal,MUTED,0);
    words(dc,rect(r.left+16,r.top+39,r.right-r.left-32,39),&c.value,t.large,c.color,0);
    words(dc,rect(r.left+16,r.top+81,r.right-r.left-32,21),&c.hint,t.normal,MUTED,0);
}}
unsafe fn draw_rows(dc:HDC,t:&Theme,x:i32,y:i32,width:i32,rows:&[Row]){unsafe{
    for(i,(key,value))in rows.iter().enumerate(){let top=y+i as i32*31;let split=width*55/100;
        words(dc,rect(x,top,split-8,30),key,t.normal,TEXT,0);
        words(dc,rect(x+split,top,width-split,30),value,t.normal,TEXT,2);
        if i+1<rows.len(){line(dc,x,top+30,x+width,top+30,LINE,1);}
    }
}}
unsafe fn draw_graph(dc:HDC,t:&Theme,r:RECT,title:&str,kind:Graph,h:&model::History){unsafe{
    box_round(dc,r,PANEL,LINE);words(dc,rect(r.left+16,r.top+11,r.right-r.left-32,25),title,t.bold,TEXT,0);
    let graph=rect(r.left+16,r.top+47,r.right-r.left-32,r.bottom-r.top-88);box_round(dc,graph,INPUT,LINE);
    let left=graph.left+58;let right=graph.right-18;let top=graph.top+18;let bottom=graph.bottom-29;
    let max=h.samples.iter().flat_map(|s|kind.values(s)).flatten().fold(if kind.latency(){1.0f64}else{10.0f64},f64::max);
    let step=if kind.latency(){1.0}else{10.0};let ceiling=(max/(step*4.0)).ceil()*step*4.0;
    for i in 0..=4{let y=top+(bottom-top)*i/4;line(dc,left,y,right,y,LINE,1);words(dc,rect(graph.left+4,y-10,46,20),&format!("{:.1}",ceiling*(4-i)as f64/4.0),t.normal,MUTED,2);}
    let now=h.samples.back().map(|s|s.at);
    for i in 0..kind.names().len(){let mut previous=None;
        for s in &h.samples{let age=now.map(|n|n.saturating_duration_since(s.at).as_secs_f64()).unwrap_or(0.0);
            if let Some(value)=kind.values(s)[i]{let x=right-((right-left)as f64*(age/60.0).clamp(0.0,1.0))as i32;let y=bottom-((bottom-top)as f64*(value/ceiling).clamp(0.0,1.0))as i32;
                if let Some((px,py))=previous{line(dc,px,py,x,y,SOURCE[i],2);}previous=Some((x,y));
            }else{previous=None;}
        }
        words(dc,rect(graph.left+12+i as i32*102,r.bottom-35,100,24),kind.names()[i],t.bold,SOURCE[i],0);
    }
    words(dc,rect(left,bottom+3,100,23),"−60 s",t.normal,MUTED,0);words(dc,rect(right-100,bottom+3,100,23),"Now",t.normal,MUTED,2);
}}
pub unsafe fn draw(dc:HDC,t:&Theme,width:i32,viewport:i32,scroll:i32,blocks:&[Block],history:&model::History){unsafe{
    fill(dc,rect(0,0,width,viewport),BG);
    let x=2;let w=(width-5).max(100);let mut y=5-scroll;
    for b in blocks{let h=height(b);if y+h>=0&&y<viewport{
        match b{
            Block::Cards(cards)=>{let count=cards.len().max(1)as i32;let cw=(w-(count-1)*12)/count;for(i,c)in cards.iter().enumerate(){draw_card(dc,t,rect(x+i as i32*(cw+12),y,cw,h),c);}}
            Block::Table(title,rows)=>{box_round(dc,rect(x,y,w,h),PANEL,LINE);words(dc,rect(x+16,y+11,w-32,25),title,t.bold,TEXT,0);draw_rows(dc,t,x+16,y+41,w-32,rows);}
            Block::Sources(sources)=>{let count=sources.len().max(1)as i32;let cw=(w-(count-1)*12)/count;for(i,(c,r))in sources.iter().enumerate(){let xx=x+i as i32*(cw+12);box_round(dc,rect(xx,y,cw,h),PANEL,LINE);words(dc,rect(xx+16,y+11,cw-32,24),&c.label,t.bold,c.color,0);words(dc,rect(xx+16,y+42,cw-32,39),&c.value,t.large,c.color,0);words(dc,rect(xx+16,y+84,cw-32,24),&c.hint,t.normal,MUTED,0);draw_rows(dc,t,xx+16,y+112,cw-32,r);}}
            Block::Graph(title,kind)=>draw_graph(dc,t,rect(x,y,w,h),title,*kind,history),
            Block::Text(title,s)=>{box_round(dc,rect(x,y,w,h),PANEL,LINE);words(dc,rect(x+16,y+10,w-32,25),title,t.bold,TEXT,0);for(i,l)in s.lines().enumerate(){let yy=y+44+i as i32*24;if yy+24>0&&yy<viewport{words(dc,rect(x+16,yy,w-32,24),l,t.normal,TEXT,0);}}}
        }
    }y+=h+14;}
}}
