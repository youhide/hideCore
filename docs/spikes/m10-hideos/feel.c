// feel SECONDS: watches the input that comes from the Mac and the frames that answer it.
#include <fcntl.h>
#include <linux/input.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <time.h>
#include <unistd.h>
#include <drm.h>
#include <drm_mode.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1e3 + t.tv_nsec / 1e6; }
static int up(const void *a, const void *b) { double d = *(double *)a - *(double *)b; return d < 0 ? -1 : d > 0; }
static void sum(const char *n, double *v, int k) { if (!k) return; qsort(v, k, sizeof *v, up); printf("%s: n %d, median %.0f ms, 90%% %.0f ms, worst %.0f ms\n", n, k, v[k / 2], v[k * 9 / 10], v[k - 1]); }
int main(int n, char **a) {
  double len = atof(a[1]) * 1e3; int card = open("/dev/dri/card0", O_RDWR), in[16], c = 0, clk = CLOCK_MONOTONIC; uint32_t ids[8];
  struct drm_mode_card_res r = {0}; r.crtc_id_ptr = (uintptr_t)ids; r.count_crtcs = 8; ioctl(card, DRM_IOCTL_MODE_GETRESOURCES, &r);
  for (int i = 0; i < 16; i++) { char p[40]; sprintf(p, "/dev/input/event%d", i); int f = open(p, O_RDONLY | O_NONBLOCK); if (f >= 0) { ioctl(f, EVIOCSCLOCKID, &clk); in[c++] = f; } }
  static double key[4000], gap[4000]; int k = 0, g = 0, moves = 0, frames = 0; double asked = 0, last = 0, first = 0, end = 0, b = now(); uint32_t was = 0;
  while (now() - b < len) {
    struct input_event e;
    for (int i = 0; i < c; i++) while (read(in[i], &e, sizeof e) == sizeof e) {
      double t = e.input_event_sec * 1e3 + e.input_event_usec / 1e3;
      if (e.type == EV_KEY && e.value == 1 && e.code < 256 && !asked) asked = t;
      if (e.type == EV_ABS && e.code == ABS_X) { if (!moves++) first = t; end = t; }
    }
    struct drm_mode_crtc q = {0}; q.crtc_id = ids[0]; ioctl(card, DRM_IOCTL_MODE_GETCRTC, &q); double t = now();
    if (was && q.fb_id != was) { if (asked) { if (k < 4000) key[k++] = t - asked; asked = 0; } if (first && t - end < 50) { frames++; if (last && g < 4000) gap[g++] = t - last; last = t; } }
    was = q.fb_id; usleep(300);
  }
  sum("key to frame", key, k); if (moves > 5) { printf("moving: %d moves in %.1f s, %.1f frames/s\n", moves, (end - first) / 1e3, frames / ((end - first) / 1e3)); sum("between frames", gap, g); }
}
