#!/usr/bin/env python3
"""Read-only LAN file transport. BNP2, not a filesystem mount or format decoder."""
import argparse, collections, ipaddress, json, os, socketserver, stat, struct, threading, queue
REQ=struct.Struct('!4sIIQII'); RES=struct.Struct('!4sIIQI')
MAGIC=b'BNP2'; MAX=4*1024*1024; BLOCK=256*1024; MAXPATH=4096

def exact(s,n):
    out=bytearray()
    while len(out)<n:
        b=s.recv(n-len(out))
        if not b: raise EOFError
        out.extend(b)
    return bytes(out)

class Storage:
    def __init__(self,root,budget,prefetch=8*1024*1024):
        self.root=os.open(root,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
        self.budget=budget; self.cache=collections.OrderedDict(); self.used=0
        self.hits=self.misses=self.prefetch_blocks=self.prefetch_hits=0; self.lock=threading.Lock()
        self.prefetch=min(prefetch,budget//4)
        self.jobs=queue.Queue(maxsize=2); self.prefetched=set()
        self.worker=threading.Thread(target=self._worker,daemon=True); self.worker.start()
    @staticmethod
    def identity(st):
        return (st.st_dev,st.st_ino,st.st_size,st.st_mtime_ns,st.st_ctime_ns)
    def _insert(self,key,data,prefetch=False):
        if not data or len(data)>self.budget: return
        with self.lock:
            if key in self.cache: return
            if prefetch and self.used+len(data)>self.budget:
                # Do not evict demand-cached blocks for speculation.
                return
            while self.cache and self.used+len(data)>self.budget:
                k,old=self.cache.popitem(last=False); self.used-=len(old); self.prefetched.discard(k)
            self.cache[key]=data; self.used+=len(data)
            if prefetch: self.prefetched.add(key); self.prefetch_blocks+=1
    def schedule(self,fd,st,offset):
        if self.prefetch<BLOCK or offset>=st.st_size: return
        dup=os.dup(fd)
        try: self.jobs.put_nowait((dup,self.identity(st),offset))
        except queue.Full: os.close(dup)
    def _worker(self):
        while True:
            job=self.jobs.get()
            if job is None: self.jobs.task_done(); return
            fd,identity,offset=job
            try:
                size=identity[2]; start=(offset//BLOCK)*BLOCK
                for pos in range(start,min(size,start+self.prefetch),BLOCK):
                    key=identity+(pos,)
                    with self.lock:
                        if key in self.cache: continue
                        if self.used+min(BLOCK,size-pos)>self.budget: break
                    if self.identity(os.fstat(fd))!=identity: break
                    data=os.pread(fd,min(BLOCK,size-pos),pos)
                    if len(data)!=min(BLOCK,size-pos) or self.identity(os.fstat(fd))!=identity: break
                    self._insert(key,data,True)
            except OSError: pass
            finally: os.close(fd); self.jobs.task_done()
    def close(self):
        self.jobs.put(None); self.worker.join(); os.close(self.root)
    def open(self,path):
        parts=path.split('/')
        if not parts or any(p in ('','.','..') for p in parts) or '\x00' in path: raise ValueError('invalid path')
        fd=os.dup(self.root)
        try:
            for i,p in enumerate(parts):
                flags=os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK
                if i<len(parts)-1: flags|=os.O_DIRECTORY
                n=os.open(p,flags,dir_fd=fd); os.close(fd); fd=n
            st=os.fstat(fd)
            if not stat.S_ISREG(st.st_mode): raise ValueError('not regular')
            return fd,st
        except BaseException:
            os.close(fd); raise
    def list(self):
        # Bounded manifest, no traversal of symlinks, no file content read.
        rows=[]; total=2
        def visit(fd,prefix,depth):
            nonlocal total
            if depth>16: return
            with os.scandir(fd) as entries:
                for e in entries:
                    p=prefix+e.name
                    if e.is_symlink(): continue
                    if e.is_dir(follow_symlinks=False):
                        try: sub=os.open(e.name,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=fd)
                        except OSError: continue
                        try: visit(sub,p+'/',depth+1)
                        finally: os.close(sub)
                    elif e.is_file(follow_symlinks=False):
                        st=e.stat(follow_symlinks=False)
                        row=json.dumps({'path':p,'size':st.st_size,'suffix':os.path.splitext(p)[1].lower()},ensure_ascii=True,separators=(',',':')).encode()
                        total+=len(row)+1
                        if total>MAX: raise OverflowError('catalog exceeds 4 MiB')
                        rows.append(row)
        visit(self.root,'',0)
        return b'['+b','.join(rows)+b']'
    def read(self,fd,st,offset,length):
        if offset>st.st_size: raise ValueError('past EOF')
        end=min(offset+length,st.st_size); out=bytearray()
        identity=self.identity(st)
        while offset<end:
            start=offset//BLOCK*BLOCK; key=identity+(start,)
            with self.lock:
                data=self.cache.get(key)
                if data is not None:
                    self.hits+=1; self.cache.move_to_end(key)
                    if key in self.prefetched: self.prefetched.remove(key); self.prefetch_hits+=1
                else: self.misses+=1
            if data is None:
                data=os.pread(fd,min(BLOCK,st.st_size-start),start)
                if len(data)!=min(BLOCK,st.st_size-start): raise OSError('short disk read')
                self._insert(key,data)
            n=min(end-offset,len(data)-(offset-start)); out.extend(data[offset-start:offset-start+n]); offset+=n
        after=os.fstat(fd)
        if (after.st_size,after.st_mtime_ns,after.st_ctime_ns)!=(st.st_size,st.st_mtime_ns,st.st_ctime_ns): raise OSError('file changed during read')
        return bytes(out)
    def stats(self):
        with self.lock: return json.dumps(dict(hits=self.hits,misses=self.misses,cache_bytes=self.used,budget_bytes=self.budget,prefetch_bytes=self.prefetch,prefetch_blocks=self.prefetch_blocks,prefetch_hits=self.prefetch_hits)).encode()

class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        if self.client_address[0] not in self.server.allowed: return
        self.request.settimeout(30)
        previous=None; sequential=0
        try:
            while True:
                magic,op,rid,off,np,n=REQ.unpack(exact(self.request,REQ.size))
                if magic!=MAGIC or np>MAXPATH or n>MAX: return
                path=exact(self.request,np).decode('utf-8','strict'); status=0; value=0; payload=b''
                try:
                    if op==1 and not np and not n: payload=self.server.storage.list()
                    elif op==4 and not np and not n: payload=self.server.storage.stats()
                    elif op in (2,3) and np and (op==3 or not n):
                        fd,st=self.server.storage.open(path)
                        try:
                            value=st.st_size
                            if op==3:
                                payload=self.server.storage.read(fd,st,off,n)
                                identity=self.server.storage.identity(st)
                                sequential=sequential+1 if previous==(identity,off) else 0
                                previous=(identity,off+len(payload))
                                if sequential>=1 and payload:
                                    self.server.storage.schedule(fd,st,off+len(payload))
                        finally: os.close(fd)
                    else: raise ValueError('invalid operation')
                except FileNotFoundError: status=2
                except (ValueError,UnicodeError): status=3
                except OverflowError: status=4
                except OSError: status=5
                if status: value=0; payload=b''
                self.request.sendall(RES.pack(MAGIC,status,rid,value,len(payload))+payload)
        except (EOFError,OSError,UnicodeError): return
class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address=True; daemon_threads=True
    def __init__(self,addr,storage,allowed):
        self.storage=storage; self.allowed=allowed; self.slots=threading.BoundedSemaphore(4); super().__init__(addr,Handler)
    def process_request(self,request,address):
        if not self.slots.acquire(False): self.shutdown_request(request); return
        try: super().process_request(request,address)
        except BaseException: self.slots.release(); raise
    def process_request_thread(self,*args):
        try: super().process_request_thread(*args)
        finally: self.slots.release()
if __name__=='__main__':
    p=argparse.ArgumentParser(); p.add_argument('--root',required=True); p.add_argument('--bind',required=True); p.add_argument('--port',type=int,default=18767); p.add_argument('--allow',action='append',required=True); p.add_argument('--cache-mib',type=int,default=4096); p.add_argument('--prefetch-mib',type=int,default=8); a=p.parse_args()
    if not 0<=a.cache_mib<=16384: p.error('cache range 0..16384 MiB')
    if not 0<=a.prefetch_mib<=32: p.error('prefetch range 0..32 MiB')
    allowed={str(ipaddress.IPv4Address(x)) for x in a.allow}; ipaddress.IPv4Address(a.bind)
    with Server((a.bind,a.port),Storage(a.root,a.cache_mib*1024**2,a.prefetch_mib*1024**2),allowed) as srv:
        print(f'BNP2 read-only server {a.bind}:{a.port}, cache budget {a.cache_mib} MiB',flush=True); srv.serve_forever()
