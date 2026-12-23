/* Runs a program as PID 1 of new namespaces, as root of a user namespace whose
 * IDs 0 to 65535 are the computer's from 100000 on: what the box on Linux is
 * (ADR 0028), for trial.sh. Usage: box PROGRAM [ARG…]   (as root) */
#define _GNU_SOURCE
#include <fcntl.h>
#include <grp.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/wait.h>
#include <unistd.h>

static void must(int result, const char *what) {
    if (result < 0) { perror(what); exit(125); }
}

static void map(pid_t pid, const char *file) {
    char path[64];
    const char line[] = "0 100000 65536\n";
    snprintf(path, sizeof path, "/proc/%d/%s", pid, file);
    int fd = open(path, O_WRONLY);
    must(fd, path);
    must(write(fd, line, strlen(line)), path);
    close(fd);
}

int main(int argc, char **argv) {
    int ready[2], go[2], status = 0;
    char byte = 0;
    if (argc < 2) return 125;
    must(pipe(ready), "pipe");
    must(pipe(go), "pipe");
    pid_t child = fork();
    must(child, "fork");
    if (!child) {
        must(unshare(CLONE_NEWUSER), "unshare");
        must(write(ready[1], &byte, 1), "write");
        must(read(go[0], &byte, 1), "read");
        must(setgroups(0, NULL), "setgroups");
        must(setresgid(0, 0, 0), "setresgid");
        must(setresuid(0, 0, 0), "setresuid");
        must(unshare(CLONE_NEWNS | CLONE_NEWPID | CLONE_NEWNET | CLONE_NEWIPC |
                     CLONE_NEWUTS | CLONE_NEWCGROUP), "unshare");
        must(mount(NULL, "/", NULL, MS_REC | MS_PRIVATE, NULL), "private");
        pid_t init = fork();
        must(init, "fork");
        if (!init) {
            execvp(argv[1], argv + 1);
            must(-1, argv[1]);
        }
        must(waitpid(init, &status, 0), "waitpid");
        return WEXITSTATUS(status);
    }
    must(read(ready[0], &byte, 1), "read");
    map(child, "uid_map");
    map(child, "gid_map");
    must(write(go[1], &byte, 1), "write");
    must(waitpid(child, &status, 0), "waitpid");
    return WEXITSTATUS(status);
}
