/* What a machine does with its disk, and whether it is all there after a power cut.
 *
 * As PID 1 of the guest's kernel (`power`): works on /dev/vdb, which `cuts.py` logs write by
 * write. After each fsync it notes in a second partition what the disk said is safe, so the log
 * itself says what has to be there at any point of it.
 * On the host (`power check DIR FACTS`): looks at the file system as a cut left it.
 *
 * - An appender: a record of 4 KiB, fsync.
 * - A database: a random block of 4 KiB in place, fdatasync. Its file is cloned meanwhile.
 * - The agent's snapshots: a folder is cloned (or copied) beside, flushed, renamed; then the
 *   first one changes, the two are exchanged, and the old one is deleted.
 * - Files that come and go without a flush. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/blkpg.h>
#include <linux/fs.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#define BLOCK 4096
#define FILES 120
#define PAGES 512
#define die(...) do { printf("BROKEN "); printf(__VA_ARGS__); printf(" (%s)\n", strerror(errno)); fflush(stdout); if (getpid() == 1) reboot(RB_POWER_OFF); exit(1); } while (0)

struct block { uint64_t sum, what, which, turn; uint8_t rest[BLOCK - 32]; };

static uint64_t sum_of(const struct block *b) {
  uint64_t h = 1469598103934665603ull; const uint64_t *w = (const uint64_t *)b;
  for (int i = 1; i < BLOCK / 8; i++) h = (h ^ w[i]) * 1099511628211ull, h ^= h >> 29;
  return h;
}
static void fill(struct block *b, uint64_t what, uint64_t which, uint64_t turn) {
  b->what = what; b->which = which; b->turn = turn;
  uint64_t x = what * 7919 + which * 104729 + turn + 1, *w = (uint64_t *)b->rest;
  for (int i = 0; i < (BLOCK - 32) / 8; i++) x ^= x << 13, x ^= x >> 7, x ^= x << 17, w[i] = x;
  b->sum = sum_of(b);
}
static int right(const struct block *b, uint64_t what, uint64_t which) {
  return b->sum == sum_of(b) && b->what == what && b->which == which;
}
static int pages(int file) { return file % 7 == 0 ? 40 : file % 9; } /* some are empty */

/* --- in the guest --- */
static int marks; static uint64_t next_mark; static pthread_mutex_t one = PTHREAD_MUTEX_INITIALIZER;
static volatile int over; static int clones; static int turns = 25;

static void mark(uint64_t what, uint64_t which, uint64_t turn) {
  static struct block b __attribute__((aligned(BLOCK)));
  pthread_mutex_lock(&one);
  fill(&b, what, which, turn);
  if (pwrite(marks, &b, BLOCK, (next_mark++ % 1024) * BLOCK) != BLOCK) die("mark");
  pthread_mutex_unlock(&one);
}
static void put(int fd, uint64_t what, uint64_t which, uint64_t turn, off_t page) {
  struct block b; fill(&b, what, which, turn);
  if (pwrite(fd, &b, BLOCK, page * BLOCK) != BLOCK) die("write");
}
static void flush_folder(const char *path) { int d = open(path, O_RDONLY); if (fsync(d)) die("fsync %s", path); close(d); }

static void *appends(void *_) {
  int fd = -1; char name[64];
  for (uint64_t n = 0; !over; n++) {
    if (n % 200 == 0) {
      if (fd >= 0) close(fd);
      sprintf(name, "/m/log-%llu", (unsigned long long)n / 200);
      fd = open(name, O_CREAT | O_RDWR, 0644); if (fd < 0) die("%s", name);
    }
    put(fd, 1, n, 0, n % 200);
    if (fsync(fd)) die("fsync");
    if (n % 200 == 0) flush_folder("/m");
    mark(1, n, 0);
  }
  close(fd); return _;
}
static void *database(void *_) {
  unsigned seed = 5; int fd = open("/m/db", O_RDWR);
  for (uint64_t n = 1; !over; n++) {
    int page = rand_r(&seed) % PAGES;
    put(fd, 2, page, n, page);
    if (fdatasync(fd)) die("fdatasync");
    mark(2, page, n);
  }
  close(fd); return _;
}
static void *churn(void *_) {
  unsigned seed = 9; char name[64];
  while (!over) {
    sprintf(name, "/m/tmp/%d", rand_r(&seed) % 300);
    if (rand_r(&seed) % 3 == 0) unlink(name);
    else {
      int fd = open(name, O_CREAT | O_RDWR | O_TRUNC, 0644); if (fd < 0) die("%s", name);
      for (int p = rand_r(&seed) % 30; p >= 0; p--) put(fd, 9, 0, 0, p);
      close(fd);
    }
    usleep(3000);
  }
  return _;
}
static void copy(const char *from, const char *to) {
  int a = open(from, O_RDONLY), b = open(to, O_CREAT | O_RDWR | O_EXCL, 0644); char buffer[65536]; ssize_t n;
  if (a < 0 || b < 0) die("copy %s", to);
  if (clones) { if (ioctl(b, FICLONE, a)) die("clone %s", to); }
  else while ((n = read(a, buffer, sizeof buffer)) > 0) if (write(b, buffer, n) != n) die("copy %s", to);
  close(a); close(b);
}
static void settle(const char *path) { int d = open(path, O_RDONLY); if (syncfs(d)) die("syncfs"); close(d); }
static uint64_t gen[FILES];

static void manifest(const char *folder, uint64_t turn) {
  char path[128]; sprintf(path, "%s/manifest", folder); struct block b; memset(&b, 0, sizeof b);
  b.what = 4; b.which = 0; b.turn = turn; memcpy(b.rest, gen, sizeof gen); b.sum = sum_of(&b);
  int fd = open(path, O_CREAT | O_WRONLY | O_TRUNC, 0644);
  if (write(fd, &b, BLOCK) != BLOCK) die("manifest");
  close(fd);
}
static void snapshots(void) {
  char from[64], to[64], a[128], b[128]; unsigned seed = 3;
  for (uint64_t k = 1; k <= (uint64_t)turns; k++) {
    sprintf(from, "/m/.new-%llu", (unsigned long long)k); sprintf(to, "/m/s-%llu", (unsigned long long)k);
    if (mkdir(from, 0755)) die("mkdir");
    for (int f = 0; f < FILES; f++) { sprintf(a, "/m/a/%d", f); sprintf(b, "%s/%d", from, f); copy(a, b); }
    copy("/m/db", "/m/db-copy"); unlink("/m/db-copy"); /* its blocks are shared for a moment */
    manifest(from, k); settle(from);
    if (rename(from, to)) die("rename");
    flush_folder("/m"); mark(3, k, 0);
    /* The machine goes on, and writes in place what the snapshot shares. */
    for (int f = 0; f < FILES; f++) if (rand_r(&seed) % 2 && pages(f)) {
      sprintf(a, "/m/a/%d", f); int fd = open(a, O_WRONLY);
      for (int p = rand_r(&seed) % 3; p < pages(f); p += 1 + rand_r(&seed) % 3) put(fd, 100 + f, p, 1000 + k, p);
      if (f % 5 == 0 && fsync(fd)) die("fsync");
      close(fd);
    }
    /* And goes back to it: what it has now is another machine's files with another turn. */
    settle("/m"); mark(4, k, 0);
    if (syscall(SYS_renameat2, AT_FDCWD, "/m/a", AT_FDCWD, to, RENAME_EXCHANGE)) die("exchange");
    flush_folder("/m"); mark(5, k, 0);
    sprintf(from, "/m/.old-%llu", (unsigned long long)k); if (rename(to, from)) die("rename old");
    for (int f = 0; f < FILES; f++) { sprintf(b, "%s/%d", from, f); unlink(b); }
    sprintf(b, "%s/manifest", from); unlink(b); if (rmdir(from)) die("rmdir");
    /* The next generation, written anew, as a package manager does: beside, and renamed. */
    for (int f = 0; f < FILES; f++) if (f % 4 == (int)(k % 4)) {
      gen[f] = k; sprintf(a, "/m/a/.%d", f); sprintf(b, "/m/a/%d", f);
      int fd = open(a, O_CREAT | O_WRONLY | O_TRUNC, 0644);
      for (int p = 0; p < pages(f); p++) put(fd, 100 + f, p, k, p);
      if (fsync(fd)) die("fsync");
      close(fd); if (rename(a, b)) die("rename");
    }
  }
}
static void as_init(void) {
  mkdir("/proc", 0755); mkdir("/dev", 0755); mkdir("/m", 0755);
  mount("p", "/proc", "proc", 0, 0); mount("d", "/dev", "devtmpfs", 0, 0);
  int c = open("/dev/hvc0", O_RDWR); if (c >= 0) { dup2(c, 1); dup2(c, 2); }
  char line[1024] = {0}, fs[16] = {0}; FILE *f = fopen("/proc/cmdline", "r"); fgets(line, sizeof line, f); fclose(f);
  char *is = strstr(line, "fs="); if (!is) die("no fs="); sscanf(is, "fs=%15s", fs); clones = !strcmp(fs, "xfs");
  if ((is = strstr(line, "turns="))) turns = atoi(is + 6);
  int disk = open("/dev/vdb", O_RDONLY); uint64_t size; if (disk < 0 || ioctl(disk, BLKGETSIZE64, &size)) die("disk");
  uint64_t room = 8 << 20;
  for (int n = 1; n <= 2; n++) {
    struct blkpg_partition p = { .start = n == 1 ? 0 : size - room, .length = n == 1 ? size - room : room, .pno = n };
    struct blkpg_ioctl_arg arg = { .op = BLKPG_ADD_PARTITION, .datalen = sizeof p, .data = &p };
    if (ioctl(disk, BLKPG, &arg)) die("partition %d", n);
  }
  marks = open("/dev/vdb2", O_WRONLY | O_DIRECT); if (marks < 0) die("vdb2");
  if (mount("/dev/vdb1", "/m", fs, MS_NOATIME, "discard")) die("mount %s", fs);
  mkdir("/m/a", 0755); mkdir("/m/tmp", 0755);
  for (int n = 0; n < FILES; n++) {
    char path[64]; sprintf(path, "/m/a/%d", n); int fd = open(path, O_CREAT | O_WRONLY, 0644);
    for (int p = 0; p < pages(n); p++) put(fd, 100 + n, p, 0, p);
    close(fd);
  }
  int fd = open("/m/db", O_CREAT | O_RDWR, 0644); for (int p = 0; p < PAGES; p++) put(fd, 2, p, 0, p); close(fd);
  manifest("/m/a", 0); settle("/m"); mark(7, 0, 0); printf("begun\n");
  pthread_t t[3]; pthread_create(t, 0, appends, 0); pthread_create(t + 1, 0, database, 0); pthread_create(t + 2, 0, churn, 0);
  snapshots(); over = 1; for (int n = 0; n < 3; n++) pthread_join(t[n], 0);
  if (umount("/m")) die("umount");
  mark(8, 0, 0); fsync(disk);
  printf("ENDED\n"); fflush(stdout); sleep(1); reboot(RB_POWER_OFF);
}

/* --- on the host --- */
static int load(const char *dir, const char *name, int page, struct block *b) {
  char path[256]; snprintf(path, sizeof path, "%s/%s", dir, name); int fd = open(path, O_RDONLY);
  if (fd < 0) return -1;
  int got = pread(fd, b, BLOCK, (off_t)page * BLOCK); close(fd); return got;
}
/* All of a folder. `exact`: snapshot number so-and-so, whose files are those of its manifest and
 * no other. Between the exchange and the new name it is the machine that was, with the
 * manifest before. */
static uint64_t whole(const char *dir, long long exact) {
  struct block m, b; if (load(dir, "manifest", 0, &m) != BLOCK || !right(&m, 4, 0)) die("%s: manifest", dir);
  uint64_t of[FILES]; memcpy(of, m.rest, sizeof of); exact = exact && (long long)m.turn == exact;
  for (int f = 0; f < FILES; f++) {
    char name[16], path[256]; sprintf(name, "%d", f); snprintf(path, sizeof path, "%s/%s", dir, name); struct stat s;
    if (stat(path, &s) || s.st_size != (off_t)pages(f) * BLOCK) die("%s/%d: %lld bytes", dir, f, (long long)s.st_size);
    for (int p = 0; p < pages(f); p++) {
      if (load(dir, name, p, &b) != BLOCK || !right(&b, 100 + f, p)) die("%s/%d: page %d", dir, f, p);
      if (exact && b.turn != of[f]) die("%s/%d: page %d is of turn %llu, not %llu", dir, f, p, (unsigned long long)b.turn, (unsigned long long)of[f]);
    }
  }
  return m.turn;
}
/* FACTS: `append N`, `page P TURN`, `kept K`, `back K`: what was safe when the power went. */
static void check(const char *root, const char *facts) {
  char kind[16], path[256]; long long x, y; FILE *f = fopen(facts, "r"); struct block b;
  while (fscanf(f, "%15s %lld %lld", kind, &x, &y) == 3) {
    if (!strcmp(kind, "append")) for (long long n = 0; n <= x; n++) {
      sprintf(path, "log-%lld", n / 200);
      if (load(root, path, n % 200, &b) != BLOCK || !right(&b, 1, n)) die("record %lld of %lld", n, x);
    } else if (!strcmp(kind, "page")) {
      if (load(root, "db", x, &b) != BLOCK || !right(&b, 2, x) || (long long)b.turn < y) die("database: page %lld at %lld, not %lld", x, (long long)b.turn, y);
    } else if (!strcmp(kind, "kept")) {
      snprintf(path, sizeof path, "%s/s-%lld", root, x); if (access(path, F_OK)) die("snapshot %lld is gone", x);
    } else if (!strcmp(kind, "back")) {
      snprintf(path, sizeof path, "%s/a", root); if ((long long)whole(path, 0) < x) die("it is not back at %lld", x);
    }
  }
  /* Whatever was safe or not: a name without a dot is whole. */
  DIR *d = opendir(root); struct dirent *e; int left = 0;
  while ((e = readdir(d))) {
    snprintf(path, sizeof path, "%s/%s", root, e->d_name);
    if (!strncmp(e->d_name, "s-", 2)) whole(path, atoll(e->d_name + 2));
    if (e->d_name[0] == '.' && e->d_name[1] && e->d_name[1] != '.') left++;
  }
  snprintf(path, sizeof path, "%s/a", root); whole(path, 0);
  for (int p = 0; p < PAGES; p++) if (load(root, "db", p, &b) != BLOCK || !right(&b, 2, p)) die("database: page %d", p);
  printf("WHOLE %d unfinished\n", left);
}
int main(int argc, char **argv) {
  if (getpid() == 1) as_init();
  if (argc == 4 && !strcmp(argv[1], "check")) { check(argv[2], argv[3]); return 0; }
  return 2;
}
