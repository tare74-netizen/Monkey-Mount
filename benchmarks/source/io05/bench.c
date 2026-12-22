// Monkey I/O Bench 0.5. PS5 userspace + POSIX test harness. Read-only sources.
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <arpa/inet.h>
#include <dirent.h>
#include <pthread.h>
#include <time.h>
#include "settings.h"

#ifndef ROOT
#define ROOT "/mnt/usb0"
#define OUT "/data"
#endif
#define WIN (2u<<20)
#ifndef SKIP
#define SKIP (40ULL<<30)
#define GAP (4ULL<<20)
#endif
#define PLAN (SKIP+96ULL*(LIMIT+GAP+524288))
#define MAXVOL 4096
#define MAXWORK 8
#define IDX "ampr_zstd.index"
typedef struct { uint32_t v,off,len; } Block;
static Block *blocks;
static unsigned count,volumes;
static int files[MAXVOL];
static uint64_t sizes[MAXVOL];
static char base[1024],remote[1024];
static FILE *logfile,*csv;
#define LOG(...) do{fprintf(logfile,__VA_ARGS__);fflush(logfile);}while(0)
static uint64_t now(void){
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC,&t);
    return (uint64_t)t.tv_sec*1000000000+t.tv_nsec;
}
static uint32_t le(const unsigned char *p){uint32_t x;memcpy(&x,p,4);return x;}
static uint64_t wide(const unsigned char *p){uint64_t x;memcpy(&x,p,8);return x;}
static uint32_t crc(const unsigned char *p,size_t n){
    uint32_t x=~0u;
    while(n--){x^=*p++;for(int i=0;i<8;i++)x=(x>>1)^((0u-(x&1))&0xedb88320u);}
    return ~x;
}
static int exact(int fd,void *buf,size_t n,uint64_t pos,int sequential){
    unsigned char *p=buf;
    if(sequential && lseek(fd,(off_t)pos,SEEK_SET)<0)return -1;
    while(n){
        ssize_t got=sequential?read(fd,p,n):pread(fd,p,n,(off_t)pos);
        if(got<0 && errno==EINTR)continue;
        if(got<=0)return -1;
        p+=got;pos+=got;n-=got;
    }
    return 0;
}
static int transfer(int fd,void *buf,size_t n,int writing){
    unsigned char *p=buf;
    while(n){
        ssize_t got=writing?send(fd,p,n,MSG_NOSIGNAL):recv(fd,p,n,0);
        if(got<0&&errno==EINTR)continue;
        if(got<=0)return -1;
        p+=got;n-=got;
    }
    return 0;
}
static int dial(void){
    int fd=socket(AF_INET,SOCK_STREAM,0),one=1;
    if(fd<0)return -1;
    struct sockaddr_in addr={0};
#ifdef __FreeBSD__
    addr.sin_len=sizeof(addr);
#endif
    addr.sin_family=AF_INET;addr.sin_port=htons(PORT);
    struct timeval tv={8,0};
    setsockopt(fd,IPPROTO_TCP,TCP_NODELAY,&one,sizeof(one));
    if(setsockopt(fd,SOL_SOCKET,SO_RCVTIMEO,&tv,sizeof(tv)) ||
       setsockopt(fd,SOL_SOCKET,SO_SNDTIMEO,&tv,sizeof(tv)) ||
       inet_pton(AF_INET,HOST,&addr.sin_addr)!=1 ||
       connect(fd,(struct sockaddr*)&addr,sizeof(addr))){
        close(fd);return -1;
    }
    return fd;
}
static int fetch(int fd,uint32_t id,const char *name,uint64_t off,unsigned n,uint64_t expected,void *buf){
    char path[1152];
    int len=snprintf(path,sizeof(path),"%s%s%s",remote,*remote?"/":"",name);
    if(len<=0 || len>=(int)sizeof(path))return -1;
    uint32_t q[]={htonl(0x424e5032),htonl(3),htonl(id),htonl(off>>32),htonl((uint32_t)off),htonl(len),htonl(n)};
    uint32_t h[6];
    if(transfer(fd,q,28,1)||transfer(fd,path,len,1)||transfer(fd,h,24,0))return -1;
    uint64_t size=((uint64_t)ntohl(h[3])<<32)|ntohl(h[4]);
    if(h[0]!=q[0]||h[1]||h[2]!=q[2]||size!=expected||ntohl(h[5])!=n)return -1;
    return transfer(fd,buf,n,0);
}
static unsigned visited;
static uint64_t largest;
static int match=-1;
static void find_usb(const char *dir,int depth){
    if(depth>6 || ++visited>30000 || match>=0)return;
    char path[1100];
    struct stat st;
    snprintf(path,sizeof(path),"%s/" IDX,dir);
    if(!lstat(path,&st)&&S_ISREG(st.st_mode)&&st.st_size>=128){
        unsigned char h[128];
        int fd=open(path,O_RDONLY);
        if(fd>=0){
            int valid=!exact(fd,h,128,0,0)&&!memcmp(h,"AMPRZPK1",8);
            close(fd);
            if(valid){
                for(int i=0;i<CANDIDATES;i++)if(!memcmp(h,candidates[i].header,128)){match=i;break;}
                if(match>=0 || wide(h+96)>largest){
                    largest=wide(h+96);snprintf(base,sizeof(base),"%s",dir);
                }
                return;
            }
        }
    }
    DIR *d=opendir(dir);
    if(!d)return;
    struct dirent *e;
    while(match<0 && visited<30000 && (e=readdir(d))){
        if(!strcmp(e->d_name,".")||!strcmp(e->d_name,".."))continue;
        int n=snprintf(path,sizeof(path),"%s/%s",dir,e->d_name);
        if(n>0&&n<(int)sizeof(base)&&!lstat(path,&st)&&S_ISDIR(st.st_mode))find_usb(path,depth+1);
    }
    closedir(d);
}
static int prepare(unsigned char **index,size_t *size){
    char path[1152];
    snprintf(path,sizeof(path),"%s/" IDX,base);
    int fd=open(path,O_RDONLY);
    if(fd<0)return -1;
    struct stat st;
    if(fstat(fd,&st)||st.st_size<128||st.st_size>64*1024*1024){close(fd);return -1;}
    *size=st.st_size;
    unsigned char *h=*index=malloc(*size);
    int fail=!h||exact(fd,h,*size,0,0);
    close(fd);
    if(fail)return -1;
    uint32_t a=le(h+112),b=le(h+116);
    memset(h+112,0,8);
    if(memcmp(h,"AMPRZPK1",8)||le(h+8)!=1||le(h+12)!=128||h[16]!=18||
       crc(h,128)!=b||crc(h+128,*size-128)!=a)return -1;
    memcpy(h+112,&a,4);memcpy(h+116,&b,4);
    uint64_t co=wide(h+64),vo=wide(h+72),nc=wide(h+48),so=wide(h+80);
    volumes=le(h+20);
    if(!volumes||volumes>MAXVOL||!nc||nc>4000000||wide(h+56)!=128||
       wide(h+40)>(*size-128)/32||co!=128+32*wide(h+40)||vo!=co+8*nc||
       so!=vo+8*volumes||so>*size||wide(h+88)!=*size-so)return -1;
    blocks=calloc(nc,sizeof(Block));
    if(!blocks)return -1;
    uint64_t bytes=0;
    for(unsigned i=0;i<volumes;i++)sizes[i]=wide(h+vo+i*8);
    for(unsigned i=0;i<nc && bytes<PLAN;i++){
        uint64_t q=wide(h+co+8*i);
        Block x={(q>>32)&4095,(uint32_t)q,1+((q>>44)&262143)};
        if(x.v>=volumes||x.off<64||(q>>62)>1||(uint64_t)x.off+x.len>sizes[x.v])return -1;
        if(files[x.v]<0){
            snprintf(path,sizeof(path),"%s/ampr_zstd-%03u.pak",base,x.v);
            int f=files[x.v]=open(path,O_RDONLY|O_NOFOLLOW);
            unsigned char vh[64];
            if(f<0||fstat(f,&st)||!S_ISREG(st.st_mode)||(uint64_t)st.st_size!=sizes[x.v]||
                exact(f,vh,64,0,0)||memcmp(vh,"AMPRZDT1",8)||le(vh+8)!=1||le(vh+12)!=64||
                le(vh+16)!=x.v||le(vh+20)!=volumes||memcmp(vh+24,h+24,16)||wide(vh+40)!=sizes[x.v]-64)return -1;
            uint32_t c=le(vh+60);memset(vh+60,0,4);if(crc(vh,64)!=c)return -1;
        }
        blocks[count++]=x;bytes+=x.len;
    }
    LOG("sample=%llu bytes chunks=%u\n",(unsigned long long)bytes,count);
    return 0;
}

static int verify(const unsigned char *index,size_t size){
    if(match<0)return -1;
    snprintf(remote,sizeof(remote),"%s",candidates[match].path);
    int fd=dial();
    if(fd<0)return -1;
    unsigned char *a=malloc(WIN),*b=malloc(WIN);
    int ok=0;uint32_t id=0;
    if(!a||!b)goto done;
    for(size_t p=0;p<size;){
        unsigned n=size-p>WIN?WIN:(unsigned)(size-p);
        if(fetch(fd,++id,IDX,p,n,size,a)||memcmp(index+p,a,n))goto done;
        p+=n;
    }
    for(unsigned i=0;i<1;i++){
        Block x=blocks[i];char name[48];
        snprintf(name,sizeof(name),"ampr_zstd-%03u.pak",x.v);
        if(exact(files[x.v],a,x.len,x.off,0)||fetch(fd,++id,name,x.off,x.len,sizes[x.v],b)||memcmp(a,b,x.len)){
            LOG("preflight failed at chunk %u\n",i);goto done;
        }
    }
    ok=1;
done:
    free(a);free(b);close(fd);return ok?0:-1;
}

enum mode {BASE, DIRECT, MERGE, LAN, FIXED, FREE, PLAIN};
typedef struct {unsigned first,n,owner;} Job;
static Job *jobs;
static unsigned low;
static unsigned *order,usb_cap,adaptive,urgent;
static uint64_t *finished;
static unsigned *rank_of;
#ifndef USB_SHIFT
#define USB_SHIFT 20
#endif
static unsigned char *taken;
static unsigned njobs,cursor[2],ready,go,stop_run;
static enum mode mode;
static pthread_mutex_t lock=PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv=PTHREAD_COND_INITIALIZER;
typedef struct {int lane,fd;unsigned char *buf;uint64_t bytes,requests,completed,gaps,distance,switches;} Worker;
static uint64_t *latency,progress_at,progress_bytes;
static unsigned progress_n;
static double progress[3600];
static int compare(const void *x,const void *y){
    uint64_t a=*(const uint64_t*)x,b=*(const uint64_t*)y;
    return (a>b)-(a<b);
}
static void *run(void *arg){
    Worker *w=arg;
    unsigned limit=low?(2u<<USB_SHIFT):(adaptive?8u<<USB_SHIFT:usb_cap);
    unsigned prev_v=MAXVOL;
    uint64_t prev_end=0;
    unsigned lane=mode==FIXED?w->lane:0;
    pthread_mutex_lock(&lock);
    ready++;pthread_cond_broadcast(&cv);
    while(!go)pthread_cond_wait(&cv,&lock);
    for(;;){
        while(cursor[lane]<njobs&&mode==FIXED&&jobs[order[cursor[lane]]].owner!=lane)cursor[lane]++;
        if(stop_run||cursor[lane]>=njobs)break;
        // In urgent mode leave the next two pending groups for LAN.
        unsigned pick=cursor[lane];
        if(urgent&&!w->lane){
            unsigned seen=0;
            while(pick<njobs){
                if(!taken[order[pick]] && ++seen==3)break;
                pick++;
            }
            if(pick==njobs)break;
        }else cursor[lane]++;
        unsigned j=order[pick];
        if(taken[j])continue;
        taken[j]=1;
        Job job=jobs[j];
        unsigned batch=1;
        unsigned capacity=w->lane?WIN:usb_cap;
        if(!w->lane && mode==FREE && usb_cap){
            Block x=blocks[job.first];
            Block tail=blocks[job.first+job.n-1];
            if(adaptive && prev_v!=MAXVOL && (prev_v!=x.v || x.off<prev_end || x.off-prev_end>(32ULL<<20)))
                limit=(low?1u:2u)<<USB_SHIFT;
            unsigned k=tail.v==x.v?j+1:njobs;
            while(k<njobs && !taken[k] && (!urgent||rank_of[k]>=pick)){
                Job y=jobs[k];
                Block z=blocks[y.first+y.n-1];
                if(z.v!=x.v || (uint64_t)z.off+z.len-x.off>limit)break;
                unsigned a=y.first;
                for(;a<y.first+y.n;a++){
                    Block prev=blocks[a-1],next=blocks[a];
                    if(prev.v!=next.v || (uint64_t)prev.off+prev.len!=next.off)break;
                }
                if(a!=y.first+y.n)break;
                taken[k++]=1;batch++;job.n+=y.n;
            }
        }
        pthread_mutex_unlock(&lock);
        uint64_t start=now();
        unsigned pos=0;int err=0;
        for(unsigned i=0;i<job.n;){
            Block x=blocks[job.first+i++];
            unsigned n=x.len;
            while(mode!=DIRECT && mode!=BASE && (mode!=PLAIN||w->lane) && i<job.n){
                Block y=blocks[job.first+i];
                if(y.v!=x.v||(uint64_t)x.off+n!=y.off)break;
                n+=y.len;i++;
            }
            if(n>(capacity?capacity:WIN)-pos){err=1;break;}
            w->requests++;
            if(w->lane){
                char name[48];snprintf(name,sizeof(name),"ampr_zstd-%03u.pak",x.v);
                err=fetch(w->fd,(uint32_t)w->requests,name,x.off,n,sizes[x.v],w->buf+pos);
            }else{
                if(prev_v!=MAXVOL){
                    if(prev_v!=x.v)w->switches++;
                    else if(prev_end!=x.off){
                        w->gaps++;
                        w->distance+=prev_end>x.off?prev_end-x.off:x.off-prev_end;
                    }
                }
                prev_v=x.v;prev_end=(uint64_t)x.off+n;
                err=exact(files[x.v],w->buf+pos,n,x.off,mode==BASE);
            }
            if(err)break;
            pos+=n;
        }
        uint64_t stamp_done=now(),elapsed=stamp_done-start;
        if(adaptive&&!w->lane){
            if(elapsed>(low?30000000ULL:85000000ULL) && limit>((low?1u:2u)<<USB_SHIFT))limit/=2;
            else if(elapsed<(low?18000000ULL:55000000ULL) && pos>=limit*3/4 && limit<usb_cap)limit*=2;
        }
        for(unsigned k=0;k<batch;k++){
            latency[j+k]=elapsed;finished[j+k]=stamp_done;
        }
        pthread_mutex_lock(&lock);
        if(err){stop_run=1;break;}
        w->bytes+=pos;w->completed+=batch;
        progress_bytes+=pos;
        uint64_t stamp=now();
        if(stamp-progress_at>=1000000000ULL && progress_n<3600){
            progress[progress_n++]=progress_bytes*1000./(stamp-progress_at);
            progress_at=stamp;progress_bytes=0;
        }
    }
    pthread_mutex_unlock(&lock);
    return NULL;
}
static int trial(const char *label,enum mode m,unsigned usb,unsigned lan,unsigned group,unsigned period,unsigned random,unsigned round,unsigned slot,unsigned pass){
    Worker w[MAXWORK]={0};pthread_t threads[MAXWORK];
    unsigned total=usb+lan,made=0;
    mode=m;ready=go=stop_run=njobs=cursor[0]=cursor[1]=0;
    for(unsigned i=0;i<count;i+=group){
        jobs[njobs++]=(Job){i,count-i<group?count-i:group,period==3 ? (i/group)%4!=0 : (i/group)%period==0};
    }
    memset(taken,0,njobs);
    for(unsigned i=0;i<njobs;i++)order[i]=i;
    if(random){
        uint32_t seed=1234567+round*7919u;
        for(unsigned i=njobs-1;i;i--){
            seed=seed*1664525u+1013904223u;
            unsigned j=seed%(i+1);unsigned temp=order[i];order[i]=order[j];order[j]=temp;
        }
    }
    for(unsigned i=0;i<njobs;i++)rank_of[order[i]]=i;
    for(unsigned i=0;i<total;i++)w[i].fd=-1;
    for(unsigned i=0;i<total;i++){
        w[i].lane=i>=usb;unsigned cap=!w[i].lane&&usb_cap?usb_cap:WIN;w[i].buf=malloc(cap);
        if(!w[i].buf||(w[i].lane&&(w[i].fd=dial())<0))break;
        memset(w[i].buf,0,cap);
        if(pthread_create(&threads[i],NULL,run,&w[i]))break;
        made++;
    }
    pthread_mutex_lock(&lock);
    while(ready<made)pthread_cond_wait(&cv,&lock);
    stop_run=made!=total;
    uint64_t start=now();progress_at=start;progress_n=0;progress_bytes=0;go=1;
    pthread_cond_broadcast(&cv);pthread_mutex_unlock(&lock);
    for(unsigned i=0;i<made;i++)pthread_join(threads[i],NULL);
    double seconds=(now()-start)/1e9;
    if(progress_n){
        LOG("interval_MB_s");
        for(unsigned k=0;k<progress_n;k++)fprintf(logfile," %.1f",progress[k]);
        LOG("\n");
    }
    uint64_t gaps=0,distance=0,switches=0,usb_req=0,bytes[2]={0},requests=0,done=0,expected=0;
    for(unsigned i=0;i<count;i++)expected+=blocks[i].len;
    for(unsigned i=0;i<total;i++){
        gaps+=w[i].gaps;distance+=w[i].distance;switches+=w[i].switches;
        if(!w[i].lane)usb_req+=w[i].requests;
        bytes[w[i].lane]+=w[i].bytes;requests+=w[i].requests;done+=w[i].completed;
        free(w[i].buf);if(w[i].fd>=0)close(w[i].fd);
    }
    if(stop_run||done!=njobs||bytes[0]+bytes[1]!=expected||seconds<=0){
        LOG("FAIL %s workers=%u/%u complete=%llu/%u\n",label,made,total,(unsigned long long)done,njobs);return -1;
    }
    for(unsigned j=0;j<njobs;j++)if(!taken[j])return -1;
    // Replay the requested order at 180 decimal MB/s, without changing I/O.
    uint64_t clock_ns=start,stall=0,longest=0,startup=0;
    for(unsigned i=0;i<njobs;i++){
        unsigned j=order[i];Job z=jobs[j];
        uint64_t wait=finished[j]>clock_ns?finished[j]-clock_ns:0;
        if(!i)startup=wait;
        else {stall+=wait;if(wait>longest)longest=wait;}
        clock_ns+=wait;
        for(unsigned k=0;k<z.n;k++)clock_ns+=(uint64_t)blocks[z.first+k].len*1000/180;
    }
    qsort(latency,njobs,sizeof(uint64_t),compare);
    double scale=1e-6/seconds;
    const char *status=usb&&lan&&(!bytes[0]||!bytes[1])?"ONE_SOURCE":"OK";
    fprintf(csv,"%s,%s,%u,%u,%u,%u,%u,%u,%llu,%llu,%.6f,%.3f,%.3f,%.3f,%.1f,%.1f,%.1f,%u,%s,%llu,%llu,%.3f,%.3f,%.3f,%llu,%.3f,%llu,",
       label,status,round,random,usb,lan,group,njobs,(unsigned long long)bytes[0],(unsigned long long)bytes[1],
       seconds,bytes[0]*scale,bytes[1]*scale,expected*scale,requests/seconds,
       latency[((uint64_t)njobs*95+99)/100-1]/1000.,latency[((uint64_t)njobs*99+99)/100-1]/1000.,slot,pass?"repeat":"first",(unsigned long long)usb_req,(unsigned long long)(requests-usb_req),
       startup/1e6,stall/1e6,longest/1e6,(unsigned long long)gaps,distance/1048576.,(unsigned long long)switches);
    // Persist exact readiness in consumer order after timing, without paths or payloads.
    for(unsigned i=0;i<njobs;i++){
        unsigned j=order[i];Job z=jobs[j];unsigned bytes_in_job=0;
        for(unsigned k=0;k<z.n;k++)bytes_in_job+=blocks[z.first+k].len;
        fprintf(csv,"%s%u:%llu",i?" ":"",bytes_in_job,(unsigned long long)(finished[j]-start));
    }
    fprintf(csv,"\n");
    if(fflush(csv)||ferror(csv)){LOG("CSV write error\n");return -1;}
    LOG("%s %s %.2f MB/s\n",label,status,expected*scale);
    return 0;
}
typedef struct {const char *name;enum mode m;unsigned u,l,g,p,mib;} Test;
static const Test tests[]={
    {"pread",DIRECT,1,0,4,2,0},{"bnp4",LAN,0,4,4,2,0},
    {"urgent04",FREE,1,4,8,2,16},{"reserve_8M",FREE,1,4,8,2,8},
    {"reserve_4M",FREE,1,4,4,2,4},{"urgent_1M",FREE,1,4,4,2,1},
    {"urgent_2M",FREE,1,4,4,2,2},{"urgent_4M",FREE,1,4,4,2,4},
    {"urgent_8M",FREE,1,4,4,2,8},{"low_4",FREE,1,4,4,2,8},
    {"low_2",FREE,1,2,4,2,8},{"low_0",FREE,1,4,4,2,8}
};
static int by_offset(const void *a,const void *b){
    const Block *x=a,*y=b;
    if(x->v!=y->v)return x->v<y->v?-1:1;
    return (x->off>y->off)-(x->off<y->off);
}
static unsigned advance(const Block *all,unsigned end,unsigned i,uint64_t need){
    uint64_t n=0;
    while(i<end&&n<need)n+=all[i++].len;
    return n<need?end+1:i;
}
static FILE *output(const char *path){
    int fd=open(path,O_WRONLY|O_CREAT|O_EXCL,0644);
    if(fd<0)return NULL;
    FILE *f=fdopen(fd,"w");if(!f)close(fd);return f;
}
int main(void){
    char path[512];
    snprintf(path,sizeof(path),OUT "/monkey-io05-%lld-%d.log",(long long)time(NULL),(int)getpid());
    logfile=output(path);if(!logfile)return 1;
    LOG("Monkey IO 0.5 USB=%s BNP2=%s:%d\n",ROOT,HOST,PORT);
    for(int i=0;i<MAXVOL;i++)files[i]=-1;
    find_usb(ROOT,0);
    int result=1;
    unsigned char *index=NULL;size_t size=0;
    if(!*base){LOG("No AMPRZPK1 archive found\n");goto end;}
    LOG("USB root=%s match=%d\n",base,match);
    if(prepare(&index,&size)){LOG("Invalid USB archive, unavailable PAK or memory limit\n");goto end;}
    unsigned end=count,first[96],last[96],max=0;
    Block *all=blocks;
    qsort(all,end,sizeof(Block),by_offset);
    for(unsigned i=1;i<end;i++){
        Block a=all[i-1],b=all[i];
        if(a.v==b.v&&(uint64_t)a.off+a.len>b.off){LOG("Overlapping PAK ranges\n");goto end;}
    }
    unsigned at=advance(all,end,0,SKIP);
    for(unsigned s=0;s<96;s++){
        first[s]=at;
        at=advance(all,end,at,LIMIT);
        if(first[s]==0||at>end){LOG("Insufficient independent ranges at slot %u\n",s);goto end;}
        last[s]=at;
        if(at-first[s]>max)max=at-first[s];
        at=advance(all,end,at,GAP);
    }
    jobs=calloc(max,sizeof(Job));latency=calloc(max,sizeof(uint64_t));
    order=calloc(max,sizeof(unsigned));taken=calloc(max,1);
    finished=calloc(max,sizeof(uint64_t));rank_of=calloc(max,sizeof(unsigned));
    if(!finished||!rank_of||!jobs||!latency||!order||!taken){LOG("Insufficient memory\n");goto end;}
    strcpy(path+strlen(path)-3,"csv");
    csv=output(path);if(!csv)goto end;
    fprintf(csv,"mode,status,round,shuffled,usb_threads,lan_threads,group,jobs,usb_bytes,lan_bytes,seconds,usb_MB_s,lan_MB_s,total_MB_s,ranges_s,p95_job_us,p99_job_us,slot,pass,usb_requests,lan_requests,startup_ms,stall_ms,max_stall_ms,gaps,distance_MiB,volume_changes,ordered_trace\n");
    LOG("Preflight: comparing index and reserved chunk\n");
    int network=verify(index,size)==0;
    LOG("BNP2 %s\n",network?"verified":"unavailable or mismatch; USB only");
    free(index);index=NULL;
    unsigned n=sizeof(tests)/sizeof(tests[0]),failures=0;
    for(unsigned round=0;round<4;round++)for(unsigned random=0;random<2;random++)
        for(unsigned i=0;i<n;i++){
            Test t=tests[((round%2?n-1-i:i)+(round/2)*(n/2))%n];
            if(t.l&&!network)continue;
            low=!strncmp(t.name,"low_",4);
            urgent=!strncmp(t.name,"urgent",6)||(low&&strcmp(t.name,"low_0"));
            adaptive=low||!strcmp(t.name,"urgent04");
            usb_cap=t.mib<<USB_SHIFT;
            unsigned s=(round*2+random)*n+i;
            blocks=all+first[s];count=last[s]-first[s];
            LOG("slot=%u first=%u last_exclusive=%u shuffled=%u mode=%s\n",s,first[s],last[s],random,t.name);
            for(unsigned pass=0;pass<1;pass++){
                LOG("%s\n",pass?"repeat":"first");
                if(trial(t.name,t.m,t.u,t.l,t.g,t.p,random,round+1,s,pass))failures++;
            }
        }
    blocks=all;
    LOG("DONE errors=%u network=%d\n",failures,network);
    result=failures?2:0;
end:
    if(csv)fclose(csv);
    for(unsigned i=0;i<volumes&&i<MAXVOL;i++)if(files[i]>=0)close(files[i]);
    free(finished);free(rank_of);free(order);free(taken);free(index);free(jobs);free(latency);fclose(logfile);return result;
}
