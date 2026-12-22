#define _POSIX_C_SOURCE 200809L
#include <stdio.h>
#include <stdint.h>
#include <unistd.h>
#include <arpa/inet.h>
#include <sys/socket.h>
#include <netinet/in.h>
/* Monkey runtime entrypoint; upstream Kraken foundation, not an LVD service. */
#ifndef MONKEY_VERSION
#define MONKEY_VERSION "local-build"
#endif
extern int mvd_kraken_runtime_main(void);
static int is_listening(unsigned short port) {
    int fd=socket(AF_INET,SOCK_STREAM,0);if(fd<0)return -1;
    struct sockaddr_in a={0};a.sin_family=AF_INET;a.sin_port=htons(port);
    a.sin_addr.s_addr=htonl(0x7f000001UL);
    int result=connect(fd,(struct sockaddr*)&a,sizeof(a))==0;
    close(fd);return result;
}
int main(void) {
    /* Refuse duplicate owners rather than colliding in app.db or changing live mounts. */
    if(is_listening(18765)!=0 || is_listening(18766)!=0 || is_listening(8097)!=0) {
        fputs("MonkeyMount: existing manager/port detected or preflight failed; refusing second manager.\n",stderr);
        return 17;
    }
    puts("Monkey Mount v" MONKEY_VERSION " | Kraken 0.3.1 foundation | no FF/LVD");
    fflush(stdout);
    return mvd_kraken_runtime_main();
}
