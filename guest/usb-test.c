// The only program of the guest that usb-test.sh boots: has the kernel attach hideCore's made-up
// USB serial adapter three times, each time with another port behind it, and uses it as programs do.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/serial.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/reboot.h>
#include <sys/socket.h>
#include <linux/vm_sockets.h>
#include <sys/stat.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>

#define PORT "/dev/ttyACM0"
#define CONTROLLER "/sys/devices/platform/vhci_hcd.0/"
#define MB (1024 * 1024)

static int tty = -1;
static unsigned char buffer[65536];

static void leave(void) {
  fflush(stdout);
  sync();
  reboot(RB_AUTOBOOT);
  for (;;) pause();
}

static void fail(const char *format, ...) {
  va_list args;
  va_start(args, format);
  printf("usb-test: FAILED: ");
  vprintf(format, args);
  printf("\n");
  leave();
}

static double now(void) {
  struct timespec time;
  clock_gettime(CLOCK_MONOTONIC, &time);
  return time.tv_sec + time.tv_nsec / 1e9;
}

static int dial(int port) {
  int stream = socket(AF_VSOCK, SOCK_STREAM, 0);
  struct sockaddr_vm host = {.svm_family = AF_VSOCK, .svm_cid = 2, .svm_port = port};
  if (connect(stream, (void *)&host, sizeof host)) fail("vsock %d: %s", port, strerror(errno));
  return stream;
}

static void tell(const char *path, const char *what) {
  int file = open(path, O_WRONLY);
  if (file < 0 || write(file, what, strlen(what)) < 0) fail("%s: %s", path, strerror(errno));
  close(file);
}

// The other stream of the VM: how much came, and the longest time that nothing did.
static volatile long long came;
static volatile double silence;

static void *beside(void *unused) {
  static char bytes[65536];
  int stream = dial(5600);
  double last = now();
  while (1) {
    ssize_t len = read(stream, bytes, sizeof bytes);
    if (len <= 0) fail("the other stream ended");
    double time = now();
    if (time - last > silence) silence = time - last;
    last = time;
    came += len;
  }
  return unused;
}

static void watch(const char *what, int seconds) {
  long long before = came;
  silence = 0;
  sleep(seconds);
  long long len = came - before;
  printf("usb-test: %s: the other stream had %lld MB/s, and was silent for %.0f ms at most\n", what,
         len / seconds / 1000000, silence * 1000);
  if (len == 0 || silence > 1) fail("the other stream stood still");
}

static void open_port(void) {
  for (int i = 0; (tty = open(PORT, O_RDWR | O_NOCTTY)) < 0; i++) {
    if (i == 300) fail("%s: %s", PORT, strerror(errno));
    usleep(100000);
  }
  struct termios raw;
  tcgetattr(tty, &raw);
  cfmakeraw(&raw);
  raw.c_cflag |= CLOCAL | CREAD | CSTOPB;
  cfsetspeed(&raw, B921600);
  if (tcsetattr(tty, TCSANOW, &raw)) fail("its settings: %s", strerror(errno));
  // What came before was still a terminal's line to be edited.
  tcflush(tty, TCIOFLUSH);
}

static void attach(void) {
  char line[64];
  int stream = dial(5599);
  // The controller's first port, the stream, the device 1.2, "full speed".
  snprintf(line, sizeof line, "0 %d 65538 2", stream);
  tell(CONTROLLER "attach", line);
  close(stream);
  open_port();
}

static void detach(void) {
  struct stat found;
  double begin = now();
  close(tty);
  tell(CONTROLLER "detach", "0");
  while (!stat(PORT, &found)) {
    if (now() - begin > 20) fail("the port is still there after the detach");
    usleep(10000);
  }
}

static void set_line(int which, int on) {
  if (ioctl(tty, on ? TIOCMBIS : TIOCMBIC, &which)) fail("DTR or RTS: %s", strerror(errno));
}

static unsigned char at(long place) { return place * 2654435761u >> 13; }

static void *write_all(void *len) {
  unsigned char bytes[4096];
  for (long place = 0; place < (long)len;) {
    for (int i = 0; i < 4096; i++) bytes[i] = at(place + i);
    ssize_t wrote = write(tty, bytes, sizeof bytes);
    if (wrote < 0) fail("writing: %s", strerror(errno));
    place += wrote;
  }
  return 0;
}

static void there_and_back(long len) {
  pthread_t writer;
  double begin = now();
  pthread_create(&writer, 0, write_all, (void *)len);
  for (long place = 0; place < len;) {
    ssize_t got = read(tty, buffer, sizeof buffer);
    if (got <= 0) fail("reading: %s", strerror(errno));
    for (int i = 0; i < got; i++)
      if (buffer[i] != at(place + i)) fail("byte %ld came back wrong", place + i);
    place += got;
  }
  pthread_join(writer, 0);
  printf("usb-test: %ld KB there and back, the same, in %.2f s\n", len / 1024, now() - begin);
}

static void echo(void) {
  attach();
  set_line(TIOCM_DTR | TIOCM_RTS, 0);
  set_line(TIOCM_RTS, 1);
  if (ioctl(tty, TIOCSBRK) || ioctl(tty, TIOCCBRK)) fail("a break: %s", strerror(errno));
  double begin = now();
  for (int i = 0; i < 50; i++) {
    unsigned char there = i, back;
    if (write(tty, &there, 1) != 1 || read(tty, &back, 1) != 1 || back != there)
      fail("one byte did not come back");
  }
  printf("usb-test: one byte there and back in %.2f ms\n", (now() - begin) * 1000 / 50);
  there_and_back(4 * MB);
  for (int i = 0; i < 200; i++) {
    close(tty);
    open_port();
  }
  there_and_back(64 * 1024);
  detach();
}

// The adapter says 0 to 255, over and over.
static void read_endless(void) {
  int next = -1;
  for (long len = 0; len < 2 * MB;) {
    ssize_t got = read(tty, buffer, sizeof buffer);
    if (got <= 0) fail("reading: %s", strerror(errno));
    for (int i = 0; i < got; i++) {
      if (next >= 0 && buffer[i] != next) fail("bytes are missing");
      next = (buffer[i] + 1) % 256;
    }
    len += got;
  }
}

static void endless(void) {
  attach();
  watch("nobody reads the port", 5);
  read_endless();
  watch("nobody reads it again", 5);
  read_endless();
  detach();
}

static void stuck(void) {
  attach();
  fcntl(tty, F_SETFL, fcntl(tty, F_GETFL) | O_NONBLOCK);
  long len = 0;
  for (int i = 0; i < 100; i++) {
    ssize_t wrote = write(tty, buffer, sizeof buffer);
    if (wrote > 0) len += wrote;
    usleep(10000);
  }
  printf("usb-test: a port that takes nothing was given %ld KB\n", len / 1024);
  if (len == 0 || len > 65536) fail("that is not what the adapter counts on");
  watch("the port takes nothing", 5);
  // Else the close waits 30 seconds for the port, as with any adapter.
  struct serial_struct serial;
  if (!ioctl(tty, TIOCGSERIAL, &serial)) {
    serial.closing_wait = ASYNC_CLOSING_WAIT_NONE;
    ioctl(tty, TIOCSSERIAL, &serial);
  }
  detach();
}

int main(void) {
  mount("proc", "/proc", "proc", 0, 0);
  mount("sys", "/sys", "sysfs", 0, 0);
  mount("dev", "/dev", "devtmpfs", 0, 0);
  int console = open("/dev/hvc0", O_RDWR);
  dup2(console, 1);
  dup2(console, 2);
  setvbuf(stdout, 0, _IOLBF, 0);
  if (access(CONTROLLER "attach", W_OK)) fail("this kernel has no made-up USB controller");
  pthread_t other;
  pthread_create(&other, 0, beside, 0);
  echo();
  endless();
  stuck();
  printf("usb-test: all is well\n");
  leave();
}
