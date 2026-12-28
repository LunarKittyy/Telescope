// Stands in for v4l2loopback devices: LD_PRELOAD it with CAMERA_FILE=<how the fifos' paths start> and give the app --device <fifo>.
// The app's V4L2 calls on those fifos succeed. Each S_FMT puts a header in front of the frames that follow, so a reader knows their size.
// With LAB_TRICKS=<file of two 64 bit numbers> files take that many ms to be saved (-1: the drive is full) and the clock is that many seconds off.
// A write is a whole picture, as with the driver: a pipe would mix those of two streams that change places.
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

static pthread_mutex_t whole[16] = {[0 ... 15] = PTHREAD_MUTEX_INITIALIZER};

// The lock of the camera this is, or NULL
static pthread_mutex_t *is_camera(int fd) {
    const char *start = getenv("CAMERA_FILE");
    char link[32], path[256];
    struct stat got;
    if (!start || fstat(fd, &got) || !S_ISFIFO(got.st_mode)) return NULL;
    snprintf(link, sizeof link, "/proc/self/fd/%d", fd);
    ssize_t length = readlink(link, path, sizeof path - 1);
    return length > 0 && !strncmp(path, start, strlen(start)) ? &whole[got.st_ino % 16] : NULL;
}

ssize_t write(int fd, const void *data, size_t size) {
    static ssize_t (*real)(int, const void *, size_t);
    if (!real) real = dlsym(RTLD_NEXT, "write");
    int before = errno;
    pthread_mutex_t *camera = is_camera(fd);
    errno = before;
    if (!camera) return real(fd, data, size);
    pthread_mutex_lock(camera);
    size_t done = 0;
    while (done < size) {
        ssize_t more = real(fd, (const char *)data + done, size - done);
        if (more > 0) done += more;
        else if (errno != EINTR) break;
    }
    pthread_mutex_unlock(camera);
    return done ? (ssize_t)done : -1;
}

int ioctl(int fd, unsigned long request, ...) {
    static int (*real)(int, unsigned long, ...);
    if (!real) real = dlsym(RTLD_NEXT, "ioctl");
    va_list rest;
    va_start(rest, request);
    void *arg = va_arg(rest, void *);
    va_end(rest);
    if (_IOC_TYPE(request) != 'V' || !is_camera(fd)) return real(fd, request, arg);
    if (request == VIDIOC_S_FMT) {
        const struct v4l2_pix_format *pix = &((struct v4l2_format *)arg)->fmt.pix;
        char header[64] = {0};
        snprintf(header, sizeof header, "TELESCOPE-CAMERA %u %u %.4s %u\n", pix->width, pix->height, (const char *)&pix->pixelformat, pix->sizeimage);
        return write(fd, header, sizeof header) == sizeof header ? 0 : -1;
    }
    if (request == VIDIOC_S_PARM) return 0;
    // No usage events, which is what drivers before 0.13 answer
    errno = ENOTTY;
    return -1;
}

// slow and clock as they are now
static const volatile long long *tricks(void) {
    static const long long none[2];
    static const volatile long long *now;
    if (now) return now;
    const char *path = getenv("LAB_TRICKS");
    int before = errno, fd = path ? open(path, O_RDONLY | O_CLOEXEC) : -1;
    void *there = fd < 0 ? MAP_FAILED : mmap(NULL, sizeof none, PROT_READ, MAP_SHARED, fd, 0);
    if (fd >= 0) close(fd);
    errno = before;
    return now = there == MAP_FAILED ? none : there;
}

int fsync(int fd) {
    static int (*real)(int);
    if (!real) real = dlsym(RTLD_NEXT, "fsync");
    long long slow = tricks()[0];
    if (slow > 0) usleep(slow * 1000);
    if (slow >= 0) return real(fd);
    errno = ENOSPC;
    return -1;
}

int clock_gettime(clockid_t which, struct timespec *now) {
    static int (*real)(clockid_t, struct timespec *);
    if (!real) real = dlsym(RTLD_NEXT, "clock_gettime");
    int failed = real(which, now);
    if (!failed && which == CLOCK_REALTIME) now->tv_sec += tricks()[1];
    return failed;
}

time_t time(time_t *out) {
    struct timespec now;
    clock_gettime(CLOCK_REALTIME, &now);
    if (out) *out = now.tv_sec;
    return now.tv_sec;
}

int gettimeofday(struct timeval *restrict out, void *restrict zone) {
    struct timespec now;
    (void)zone;
    clock_gettime(CLOCK_REALTIME, &now);
    out->tv_sec = now.tv_sec;
    out->tv_usec = now.tv_nsec / 1000;
    return 0;
}
