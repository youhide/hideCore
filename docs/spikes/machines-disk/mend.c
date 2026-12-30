/* Mends a file in many pieces, as xfs_fsr does: copies it to a new one that has no name, and has XFS
 * exchange what the two consist of, which it refuses if somebody wrote or changed the file meanwhile.
 * mend FILE...: leaves alone what shares blocks with another file, or is in few pieces. */
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <errno.h>
#include <fcntl.h>
#include <libgen.h>
#include <linux/fiemap.h>
#include <linux/fs.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <xfs/xfs.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
/* How many places it is in: neighbors count as one. -1: some of it is shared. */
static long pieces(int fd) {
  static union { struct fiemap map; char room[sizeof(struct fiemap) + 512 * sizeof(struct fiemap_extent)]; } u;
  uint64_t from = 0, next = 0; long n = 0;
  for (;;) {
    memset(&u.map, 0, sizeof u.map); u.map.fm_start = from; u.map.fm_length = FIEMAP_MAX_OFFSET - from; u.map.fm_flags = FIEMAP_FLAG_SYNC; u.map.fm_extent_count = 512;
    if (ioctl(fd, FS_IOC_FIEMAP, &u.map)) { perror("fiemap"); exit(1); }
    for (unsigned i = 0; i < u.map.fm_mapped_extents; i++) {
      struct fiemap_extent *e = &u.map.fm_extents[i];
      if (e->fe_flags & FIEMAP_EXTENT_SHARED) return -1;
      n += e->fe_physical != next; next = e->fe_physical + e->fe_length; from = e->fe_logical + e->fe_length;
      if (e->fe_flags & FIEMAP_EXTENT_LAST) return n;
    }
    if (!u.map.fm_mapped_extents) return n;
  }
}
int main(int argc, char **argv) {
  int bad = 0; size_t most = 4 << 20; char *room; if (posix_memalign((void **)&room, 4096, most)) return 1;
  for (int a = 1; a < argc; a++) {
    double begin = now(); int fd = open(argv[a], O_RDWR | O_DIRECT); struct stat st; if (fd < 0 || fstat(fd, &st)) { perror(argv[a]); return 1; }
    long before = pieces(fd); if (before < 0) { printf("%s: shares blocks, left alone\n", argv[a]); continue; } if (before < 100) { printf("%s: %ld pieces, left alone\n", argv[a], before); continue; }
    struct xfs_bstat was; __u64 ino = st.st_ino; struct xfs_fsop_bulkreq ask = { .lastip = &ino, .icount = 1, .ubuffer = &was };
    if (ioctl(fd, XFS_IOC_FSBULKSTAT_SINGLE, &ask)) { perror("bulkstat"); return 1; }
    char *copy = strdup(argv[a]); int tmp = open(dirname(copy), O_TMPFILE | O_RDWR | O_DIRECT, 0600);
    if (tmp < 0 || fchown(tmp, st.st_uid, st.st_gid)) { perror("a new file"); return 1; }
    off_t whole = (st.st_size + 4095) / 4096 * 4096;
    if (fallocate(tmp, 0, 0, whole)) { printf("%s: no room: %s\n", argv[a], strerror(errno)); bad = 1; continue; }
    for (off_t at = 0; at < whole;) { ssize_t n = pread(fd, room, most, at); if (n <= 0) { perror("read"); return 1; } n = (n + 4095) / 4096 * 4096; if (pwrite(tmp, room, n, at) != n) { perror("write"); return 1; } at += n; }
    if (ftruncate(tmp, st.st_size) || fsync(tmp)) { perror("flush"); return 1; }
    double copied = now(); long after = pieces(tmp);
    struct xfs_swapext swap = { .sx_version = XFS_SX_VERSION, .sx_fdtarget = fd, .sx_fdtmp = tmp, .sx_offset = 0, .sx_length = st.st_size, .sx_stat = was };
    int no = ioctl(fd, XFS_IOC_SWAPEXT, &swap); int why = errno;
    printf("%s: %ld pieces, %ld in the copy, copied in %.1f s, exchanged in %.2f s: %s\n", argv[a], before, after, copied - begin, now() - copied, no ? strerror(why) : "ok"); bad |= no;
    close(tmp); close(fd);
  }
  return bad;
}
