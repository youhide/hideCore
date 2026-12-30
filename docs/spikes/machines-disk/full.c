/* Small tools for full.sh, which the guest's busybox does not have. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/fs.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/statvfs.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>
struct growfs { uint64_t blocks; uint32_t imaxpct; };
#define XFS_GROW _IOW('X', 110, struct growfs)
static int said(const char *what, int failed) {
  printf("SAID %s: %s\n", what, failed ? strerror(errno) : "ok"); return failed;
}
int main(int argc, char **argv) {
  if (argc < 3) return 2;
  static char page[4096]; char what[256]; snprintf(what, sizeof what, "%s", argv[argc - 1]);
  if (!strcmp(argv[1], "over")) { /* over FILE FIRST PAGES WHAT: writes in place, each flushed */
    int fd = open(argv[2], O_WRONLY); if (fd < 0) return said(what, 1); memset(page, 7, sizeof page);
    for (int p = atoi(argv[3]), n = atoi(argv[4]); n--; p++) if (pwrite(fd, page, 4096, p * 4096L) != 4096 || fdatasync(fd)) return said(what, 1);
    return said(what, 0);
  }
  if (!strcmp(argv[1], "clone")) { /* clone FROM TO WHAT */
    int a = open(argv[2], O_RDONLY), b = open(argv[3], O_CREAT | O_WRONLY, 0644); return said(what, a < 0 || b < 0 || ioctl(b, FICLONE, a));
  }
  if (!strcmp(argv[1], "swap")) return said(what, syscall(SYS_renameat2, AT_FDCWD, argv[2], AT_FDCWD, argv[3], RENAME_EXCHANGE) != 0);
  if (!strcmp(argv[1], "grow")) { /* grow MOUNT DEVICE WHAT */
    int m = open(argv[2], O_RDONLY), d = open(argv[3], O_RDONLY); uint64_t size; struct timespec a, b;
    if (m < 0 || d < 0 || ioctl(d, BLKGETSIZE64, &size)) return said(what, 1);
    struct growfs g = { size / 4096, 25 }; clock_gettime(CLOCK_MONOTONIC, &a); int bad = ioctl(m, XFS_GROW, &g); clock_gettime(CLOCK_MONOTONIC, &b);
    struct statvfs s; statvfs(argv[2], &s); printf("%s: %llu MiB in %.0f ms\n", what, (unsigned long long)s.f_blocks * s.f_frsize >> 20, (b.tv_sec - a.tv_sec) * 1e3 + (b.tv_nsec - a.tv_nsec) / 1e6);
    return said(what, bad);
  }
  return 2;
}
