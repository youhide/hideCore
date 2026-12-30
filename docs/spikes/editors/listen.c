// Echoes on a TCP port of 127.0.0.1 (a number) or a Unix socket (a path), for a minute.
#include <arpa/inet.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
int main(int c, char **v) {
    int s; struct sockaddr_un u = {AF_UNIX}; struct sockaddr_in i = {AF_INET}; (void)c;
    if (v[1][0] == '/') { s = socket(AF_UNIX, SOCK_STREAM, 0); strcpy(u.sun_path, v[1]); unlink(v[1]); if (bind(s, (void *)&u, sizeof u)) return perror("bind"), 1; }
    else { int on = 1; s = socket(AF_INET, SOCK_STREAM, 0); setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &on, sizeof on); i.sin_port = htons(atoi(v[1])); i.sin_addr.s_addr = htonl(INADDR_LOOPBACK); if (bind(s, (void *)&i, sizeof i)) return perror("bind"), 1; }
    listen(s, 100); alarm(60);
    for (;;) { int a = accept(s, 0, 0); if (!fork()) { static char b[65536]; ssize_t n; while ((n = read(a, b, sizeof b)) > 0) for (ssize_t w = 0; w < n;) { ssize_t k = write(a, b + w, n - w); if (k <= 0) exit(1); w += k; } exit(0); } close(a); }
}
