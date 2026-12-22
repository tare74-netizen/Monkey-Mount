//! Read-only C ABI over the REAL upstream Kraken PKG reader.
//! Does not pretend to register or launch a PS5 game. GPL-3.0-or-later.
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::ptr;
use kraken_mount_pkg::{Pkg, PRead, Error};

struct Source(File);
impl PRead for Source {
    fn pread(&self, off: u64, buf: &mut [u8]) -> Result<usize, Error> {
        self.0.read_at(buf, off).map_err(|e| Error::Io(e.raw_os_error().unwrap_or(5)))
    }
}

pub struct Reader { source: Source, pkg: Pkg }
fn code(e: Error) -> c_int { match e { Error::Io(n) => -n.abs(), Error::NotPs5(_) => -22, Error::Unsupported(_) => -95, Error::Corrupt(_) => -74 } }

#[no_mangle]
pub unsafe extern "C" fn mvd_kraken_open(path: *const c_char, err: *mut c_int) -> *mut c_void {
    if !err.is_null() { *err = -22; }
    if path.is_null() { return ptr::null_mut(); }
    let bytes = CStr::from_ptr(path).to_bytes();
    if bytes.is_empty() || bytes[0] != b'/' || bytes.contains(&0) { return ptr::null_mut(); }
    use std::os::unix::ffi::OsStrExt;
    let p = std::path::Path::new(std::ffi::OsStr::from_bytes(bytes));
    let file = match File::open(p) { Ok(f) => f, Err(e) => { if !err.is_null() {*err=-e.raw_os_error().unwrap_or(5)};return ptr::null_mut(); } };
    let len = match file.metadata() { Ok(m) if m.is_file() => m.len(), _ => return ptr::null_mut() };
    let source = Source(file);
    match Pkg::open(&source, len) {
        Ok(pkg) => {if !err.is_null() {*err=0}; Box::into_raw(Box::new(Reader{source,pkg})) as *mut c_void},
        Err(e) => {if !err.is_null() {*err=code(e)};ptr::null_mut()}
    }
}

#[no_mangle]
pub unsafe extern "C" fn mvd_kraken_close(handle: *mut c_void) {
    if !handle.is_null() {drop(Box::from_raw(handle as *mut Reader));}
}

#[no_mangle]
pub unsafe extern "C" fn mvd_kraken_count(handle: *const c_void) -> u64 {
    if handle.is_null() {return 0;}
    (&*(handle as *const Reader)).pkg.files().count() as u64
}

/// Return required UTF-8 byte length. Never truncated into a successful path.
#[no_mangle]
pub unsafe extern "C" fn mvd_kraken_entry(handle: *const c_void, index: u64,
                                     name: *mut c_char, cap: usize,
                                     size: *mut u64, is_dir: *mut c_int) -> c_int {
    if handle.is_null() || name.is_null() || cap==0 || size.is_null() || is_dir.is_null() {return -22;}
    let r=&*(handle as *const Reader);
    let Some(e)=r.pkg.files().nth(index as usize) else {return -2};
    let b=e.path.as_bytes();
    if b.len()>=cap {return -36;}
    ptr::copy_nonoverlapping(b.as_ptr(),name as *mut u8,b.len());*name.add(b.len())=0;
    *size=e.size;*is_dir=if e.is_dir {1} else {0};0
}

/// Read a virtual file inside PKG, without staging it on SSD.
#[no_mangle]
pub unsafe extern "C" fn mvd_kraken_read(handle: *const c_void, path: *const c_char,
                                    off: u64, dst: *mut u8, max: usize) -> isize {
    if handle.is_null() || path.is_null() || (dst.is_null() && max!=0) || max>1024*1024 {return -22;}
    let r=&*(handle as *const Reader);
    let Ok(rel)=CStr::from_ptr(path).to_str() else {return -22};
    if !valid_rel(rel) {return -22;}
    let Some(e)=r.pkg.lookup(rel) else {return -2};
    if e.is_dir {return -21;}
    if max==0 {return 0;}
    let buf=std::slice::from_raw_parts_mut(dst,max);
    match r.pkg.read_at(&r.source,&e,off,buf) {Ok(n) => n as isize,Err(e)=>code(e) as isize}
}

/* A common /app0 file-tree ABI for Monkey's LVD image and Kraken PKG drivers.
 * List is one directory deep. Synthesizes intermediate folders without
 * unpacking files or materializing a whole package on disk. */
#[repr(C)]
pub struct TreeEntry {
    name: [c_char; 256],
    size: u64,
    is_dir: c_int,
}
fn valid_rel(path: &str) -> bool {
    path.len() < 1024 && !path.starts_with('/') &&
    !path.contains('\\') && !path.contains(':') &&
    path.bytes().all(|b| b >= 32 && b != 127) &&
    path.split('/').all(|s| !s.is_empty() && s != "." && s != "..")
}
#[no_mangle]
pub unsafe extern "C" fn mvd_kraken_stat(handle: *const c_void,
                              path: *const c_char,
                              size: *mut u64,is_dir: *mut c_int) -> c_int {
    if handle.is_null() || path.is_null() || size.is_null() || is_dir.is_null() {return -22;}
    let Ok(path)=CStr::from_ptr(path).to_str() else{return -22};
    if !path.is_empty() && !valid_rel(path) {return -22;}
    if path.is_empty(){ *size=0;*is_dir=1;return 0; }
    let r=&*(handle as *const Reader);
    if let Some(e)=r.pkg.lookup(path){*size=e.size;*is_dir=if e.is_dir{1}else{0};return 0;}
    // Some package versions omit explicit intermediate directory nodes.
    let prefix=format!("{path}/");
    if r.pkg.files().any(|e|e.path.starts_with(&prefix)) {
        *size=0;*is_dir=1;return 0;
    }
    -2
}
#[no_mangle]
pub unsafe extern "C" fn mvd_kraken_children(handle:*const c_void,
                  dir:*const c_char,skip:usize,out:*mut TreeEntry,
                  cap:usize,total:*mut usize)->c_int {
    if handle.is_null()||dir.is_null()||total.is_null()||cap>4096||
       (cap>0&&out.is_null()){return -22;}
    let Ok(dir)=CStr::from_ptr(dir).to_str()else{return -22};
    if !dir.is_empty()&&!valid_rel(dir){return -22;}
    let r=&*(handle as *const Reader);
    let prefix=if dir.is_empty(){String::new()}else{format!("{dir}/")};
    let mut children=std::collections::BTreeMap::<String,(u64,bool)>::new();
    for e in r.pkg.files(){
        let path=e.path.trim_start_matches('/');
        let Some(tail)=path.strip_prefix(&prefix)else{continue};
        if tail.is_empty(){continue;}
        let (head,nested)=match tail.split_once('/'){
            Some((h,_))=>(h,true), None=>(tail,false)
        };
        if head.is_empty()||head.len()>255||!valid_rel(head){continue;}
        let dir_child=nested||e.is_dir;
        children.entry(head.to_string()).and_modify(|v|{
            if dir_child {v.0=0;v.1=true;}
        }).or_insert((if dir_child{0}else{e.size},dir_child));
    }
    *total=children.len();
    let mut filled=0;
    for (name,(size,directory)) in children.into_iter().skip(skip).take(cap){
        let mut row=TreeEntry{name:[0;256],size,is_dir:if directory{1}else{0}};
        for (i,b) in name.bytes().enumerate(){row.name[i]=b as c_char;}
        *out.add(filled)=row;
        filled+=1;
    }
    filled as c_int
}
