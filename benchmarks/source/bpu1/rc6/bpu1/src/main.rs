//! Host-only USB catalog. No scan or metadata parsing on the block read path.
#[path="../../ampr-network-runtime/crates/ampr-format/examples/bpu1.rs"]
mod reader;

use serde_json::{json,Value};
use std::{fs,io::{self,Error,ErrorKind,Read},path::{Path,PathBuf}};

fn invalid(s:&str)->Error{Error::new(ErrorKind::InvalidInput,s.to_owned())}

fn identity(path:&Path)->io::Result<(String,String,String)>{
    let mut bytes=Vec::new();
    fs::File::open(path)?.take(1048577).read_to_end(&mut bytes)?;
    if bytes.len()>1048576{return Err(invalid("oversized param.json"))}
    let v:Value=serde_json::from_slice(&bytes).map_err(Error::other)?;
    let id=v["titleId"].as_str().or_else(||v["title_id"].as_str()).unwrap_or("");
    let b=id.as_bytes();
    if b.len()!=9 || !b[..4].iter().all(u8::is_ascii_uppercase)
        || !b[4..].iter().all(u8::is_ascii_digit) || id.starts_with("NPXS"){
        return Err(invalid("invalid title ID"))
    }
    let langs=&v["localizedParameters"];
    let title=|v:&Value| v["titleName"].as_str().filter(|s|!s.trim().is_empty()).map(str::to_owned);
    let name=["fi-FI",langs["defaultLanguage"].as_str().unwrap_or(""),"en-US"]
        .into_iter().find_map(|k|title(&langs[k]))
        .or_else(||langs.as_object()?.values().find_map(title)).unwrap_or_else(||id.to_owned());
    Ok((id.to_owned(),name,v["contentVersion"].as_str().unwrap_or("").to_owned()))
}

fn plain(p:&Path,dir:bool)->bool{
    fs::symlink_metadata(p).is_ok_and(|m|if dir {m.is_dir()}else{m.is_file()})
}

struct Game { dir:PathBuf, info:Value }

fn visit(root:&Path,dir:&Path,left:u8,items:&mut Vec<Game>,warnings:&mut Vec<String>)->io::Result<u64>{
    let mut children=Vec::new();
    let mut total=0u64;
    let mut formats=Vec::new();
    let mut boot=false;
    for entry in fs::read_dir(dir)? {
        let entry=entry?;
        let ty=entry.file_type()?;
        if ty.is_dir() {
            if left>0 {children.push(entry.path())}
        } else if ty.is_file() {
            match entry.file_name().to_str() {
                Some("ampr_zstd.index")=>formats.push("zstd"),
                Some("ampr_assets.index")=>formats.push("lz4"),
                Some("eboot.bin")=>boot=true,
                Some(n) if n.ends_with(".pak")=>total=total.saturating_add(entry.metadata()?.len()),
                _=>{}
            }
        }
    }
    children.sort();
    for child in children {
        match visit(root,&child,left-1,items,warnings){
            Ok(n)=>total=total.saturating_add(n),
            Err(e)=>warnings.push(format!("{}: {e}",child.display())),
        }
    }
    if formats.is_empty(){return Ok(total)}
    let sys=dir.join("sce_sys");
    let param=sys.join("param.json");
    if !boot || !plain(&sys,true) || !plain(&param,false) {
        warnings.push(format!("{}: incomplete game metadata",dir.display()));
        return Ok(total)
    }
    let fallback=if dir.file_name().is_some_and(|s|{
        let n=s.to_string_lossy().to_ascii_uppercase();
        n.starts_with("ZSTD")||n.starts_with("LZ4")
    }){dir.parent().unwrap_or(dir)}else{dir};
    let (id,name,version)=identity(&param).unwrap_or_else(|e|{
        warnings.push(format!("{}: {e}",param.display()));
        (String::new(),fallback.file_name().unwrap_or_default().to_string_lossy().into_owned(),String::new())
    });
    let relative=dir.strip_prefix(root).map_err(Error::other)?.to_str().ok_or_else(||invalid("non-UTF8 game path"))?;
    for format in formats {
        items.push(Game{dir:dir.to_owned(),info:json!({
            "path":relative,"name":name,"format":format,"title_id":id,"version":version,
            "packed_bytes":total,"launch_ready":false,"reader_supported":format=="zstd"
        })});
    }
    Ok(total)
}

fn catalog(root:&Path,depth:u8)->io::Result<(Vec<Game>,Vec<String>)>{
    if !(1..=10).contains(&depth){return Err(invalid("depth must be 1..10"))}
    let root=root.canonicalize()?;
    let (mut items,mut warnings)=(Vec::new(),Vec::new());
    visit(&root,&root,depth,&mut items,&mut warnings)?;
    items.sort_by(|a,b|a.dir.cmp(&b.dir).then_with(||a.info["format"].as_str().cmp(&b.info["format"].as_str())));
    Ok((items,warnings))
}

fn select<'a>(items:&'a [Game],id:&str)->io::Result<&'a Path>{
    if id.is_empty(){return Err(invalid("empty title ID"))}
    let mut found=items.iter().filter(|g|g.info["title_id"]==id && g.info["format"]=="zstd");
    let first=found.next().ok_or_else(||invalid("no matching ZSTD game"))?;
    if found.next().is_some(){return Err(invalid("duplicate ZSTD title ID; narrow the library root"))}
    Ok(&first.dir)
}

fn main()->io::Result<()>{
    let args:Vec<_>=std::env::args().skip(1).collect();
    let usage="bpu1 list ROOT [DEPTH] | bpu1 bench ROOT TITLE_ID [DEPTH]";
    let (id,depth)=match args.first().map(String::as_str){
        Some("list") if (2..=3).contains(&args.len())=>(None,args.get(2)),
        Some("bench") if (3..=4).contains(&args.len())=>(Some(args[2].as_str()),args.get(3)),
        _=>return Err(invalid(usage)),
    };
    let depth=depth.map(|s|s.parse::<u8>()).transpose().map_err(Error::other)?.unwrap_or(5);
    let (games,warnings)=catalog(Path::new(&args[1]),depth)?;
    if let Some(id)=id{
        for w in warnings{eprintln!("{w}")}
        return reader::benchmark(select(&games,id)?)
    }
    let rows:Vec<_>=games.iter().map(|g|&g.info).collect();
    println!("{}",serde_json::to_string_pretty(&json!({"games":rows,"warnings":warnings})).map_err(Error::other)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::symlink,sync::atomic::{AtomicUsize,Ordering}};
    static NEXT:AtomicUsize=AtomicUsize::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new()->Self{
            let path=std::env::temp_dir().join(format!("bpu-library-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    fn game(p:&Path,index:&str){
        fs::create_dir_all(p.join("sce_sys")).unwrap();
        fs::write(p.join("eboot.bin"),b"fixture").unwrap();
        fs::write(p.join(index),b"catalog only").unwrap();
        fs::write(p.join("a.pak"),b"abc").unwrap();
        fs::write(p.join("b.pak"),b"defg").unwrap();
        fs::write(p.join("sce_sys/param.json"),br#"{"titleId":"PPSA12345","contentVersion":"1.0","localizedParameters":{"fi-FI":{"titleName":"Testi"}}}"#).unwrap();
    }
    #[test]
    fn lists_both_formats_and_selects_zstd(){
        let d=Temp::new();
        game(&d.0.join("A/ZSTD"),"ampr_zstd.index");
        game(&d.0.join("B"),"ampr_assets.index");
        let (g,w)=catalog(&d.0,5).unwrap();
        assert!(w.is_empty());
        assert_eq!(g.len(),2);
        assert_eq!(g[0].info["name"],"Testi");
        assert_eq!(g[0].info["packed_bytes"],7);
        assert_eq!(g[0].info["version"],"1.0");
        assert_eq!(g[1].info["reader_supported"],false);
        assert!(select(&g,"PPSA12345").unwrap().ends_with("A/ZSTD"));
    }
    #[test]
    fn refuses_ambiguous_selection(){
        let d=Temp::new();
        for n in ["A","B"]{game(&d.0.join(n),"ampr_zstd.index")}
        let (g,_)=catalog(&d.0,5).unwrap();
        assert!(select(&g,"PPSA12345").is_err());
    }
    #[test]
    fn depth_and_symlinks(){
        let d=Temp::new();
        game(&d.0.join("A/B"),"ampr_zstd.index");
        symlink(d.0.join("A/B"),d.0.join("alias")).unwrap();
        assert!(catalog(&d.0,1).unwrap().0.is_empty());
        assert_eq!(catalog(&d.0,2).unwrap().0.len(),1);
        assert!(catalog(&d.0,11).is_err());
    }
    #[test]
    fn root_and_incomplete_metadata(){
        let d=Temp::new();
        game(&d.0,"ampr_zstd.index");
        assert_eq!(catalog(&d.0,5).unwrap().0[0].info["path"],"");
        fs::write(d.0.join("sce_sys/param.json"),b"{").unwrap();
        let (g,w)=catalog(&d.0,5).unwrap();
        assert_eq!(g.len(),1);
        assert_eq!(w.len(),1);
        assert!(select(&g,"").is_err());
        fs::remove_file(d.0.join("eboot.bin")).unwrap();
        assert!(catalog(&d.0,5).unwrap().0.is_empty());
    }
}
