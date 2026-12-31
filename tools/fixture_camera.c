#define _POSIX_C_SOURCE 200809L

#include <assert.h>
#include <libfreenect.h>
#include <libfreenect_registration.h>
#include <math.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

enum { WIDTH = 640, HEIGHT = 480, PIXELS = WIDTH * HEIGHT };
enum { HD_WIDTH = 1280, HD_HEIGHT = 1024, HD_ROWS = 960, CHUNK = 1908 };

struct _freenect_device {
    freenect_context *context;
    freenect_depth_cb depth_cb;
    freenect_video_cb video_cb;
    freenect_chunk_cb chunk_cb;
    bool depth_running, video_running, high, interrupted, disconnected, reopened;
    uint32_t frames;
    uint8_t depth[PIXELS * 11 / 8];
    uint8_t rgb[PIXELS][3];
    uint8_t bayer[HD_WIDTH * HD_ROWS];
};

struct _freenect_context {
    freenect_device *device;
    freenect_device_flags flags;
};

static bool recovery_marker(const char *name, const char *mode) {
    const char *dir = getenv("KINECT_TEST_RECOVERY_DIR");
    if (!dir) return false;
    char path[4096];
    int length = snprintf(path, sizeof path, "%s/%s", dir, name);
    assert(length > 0 && (size_t)length < sizeof path);
    FILE *file = fopen(path, mode);
    if (!file) return false;
    assert(fclose(file) == 0);
    return true;
}

static void fill_images(freenect_device *device) {
    // A fixed curved surface supplies normals along all axes for tracking.
    for (int y = 0; y < HEIGHT; ++y) {
        for (int x = 0; x < WIDTH; x += 8) {
            uint32_t packed = 0;
            int bits = 0;
            int offset = (y * WIDTH + x) * 11 / 8;
            for (int i = 0; i < 8; ++i) {
                int col = x + i;
                double u = (col - WIDTH / 2.) / WIDTH;
                double v = (y - HEIGHT / 2.) / HEIGHT;
                unsigned depth = (unsigned)(1450 + 130 * cos(13 * u) * sin(13 * v) +
                                            110 * sin(9 * u + 6 * v) + 400 * (u*u + v*v));
                packed = (packed << 11) | depth;
                bits += 11;
                while (bits >= 8) {
                    bits -= 8;
                    device->depth[offset++] = (uint8_t)(packed >> bits);
                }
                uint8_t *pixel = device->rgb[y * WIDTH + col];
                pixel[0] = 45 + (col % 128);
                pixel[1] = 85 + (y % 100);
                pixel[2] = 180;
            }
        }
    }
    for (int y = 0; y < HD_ROWS; ++y) {
        for (int x = 0; x < HD_WIDTH; ++x) {
            const uint8_t *pixel = device->rgb[(y / 2) * WIDTH + x / 2];
            int channel = y % 2 == x % 2 ? 1 : (y % 2 ? 2 : 0);
            device->bayer[y * HD_WIDTH + x] = (uint8_t)(pixel[channel] + ((x / 3 + y / 5) % 23));
        }
    }
}

int freenect_init(freenect_context **out, freenect_usb_context *usb) {
    assert(!usb);
    *out = calloc(1, sizeof **out);
    return *out ? 0 : -11;
}

int freenect_shutdown(freenect_context *ctx) {
    assert(!ctx->device);
    free(ctx);
    return 0;
}

void freenect_select_subdevices(freenect_context *ctx, freenect_device_flags flags) { ctx->flags = flags; }
int freenect_num_devices(freenect_context *ctx) { return ctx->flags == FREENECT_DEVICE_CAMERA; }
void freenect_set_log_level(freenect_context *ctx, freenect_loglevel level) { (void)ctx; (void)level; }
void freenect_set_log_callback(freenect_context *ctx, freenect_log_cb cb) { (void)ctx; (void)cb; }

int freenect_open_device(freenect_context *ctx, freenect_device **out, int index) {
    assert(index == 0 && !ctx->device);
    *out = calloc(1, sizeof **out);
    if (!*out) return -11;
    ctx->device = *out;
    (*out)->context = ctx;
    if (recovery_marker("disconnected", "r")) {
        assert(recovery_marker("closed-failed-session", "r"));
        assert(recovery_marker("reopened", "wx"));
        (*out)->reopened = true;
    }
    fill_images(*out);
    return 0;
}

int freenect_close_device(freenect_device *device) {
    assert(!device->depth_running && !device->video_running);
    if (device->disconnected)
        assert(recovery_marker("closed-failed-session", "wx"));
    device->context->device = NULL;
    free(device);
    return 0;
}

freenect_frame_mode freenect_find_depth_mode(freenect_resolution res, freenect_depth_format fmt) {
    return (freenect_frame_mode){.resolution = res, .depth_format = fmt, .width = WIDTH,
        .height = HEIGHT, .bytes = PIXELS * 11 / 8, .framerate = 30,
        .is_valid = res == FREENECT_RESOLUTION_MEDIUM && fmt == FREENECT_DEPTH_11BIT_PACKED};
}

freenect_frame_mode freenect_find_video_mode(freenect_resolution res, freenect_video_format fmt) {
    bool high = res == FREENECT_RESOLUTION_HIGH;
    return (freenect_frame_mode){.resolution = res, .video_format = fmt,
        .width = high ? HD_WIDTH : WIDTH, .height = high ? HD_HEIGHT : HEIGHT,
        .bytes = high ? HD_WIDTH * HD_HEIGHT : PIXELS * 3, .framerate = high ? 15 : 30,
        .is_valid = high ? fmt == FREENECT_VIDEO_BAYER :
            res == FREENECT_RESOLUTION_MEDIUM && fmt == FREENECT_VIDEO_RGB};
}

int freenect_set_depth_mode(freenect_device *device, freenect_frame_mode mode) {
    (void)device;
    return mode.is_valid && mode.depth_format == FREENECT_DEPTH_11BIT_PACKED ? 0 : -2;
}

int freenect_set_video_mode(freenect_device *device, freenect_frame_mode mode) {
    device->high = mode.resolution == FREENECT_RESOLUTION_HIGH;
    return mode.is_valid ? 0 : -2;
}

void freenect_set_depth_callback(freenect_device *dev, freenect_depth_cb cb) { dev->depth_cb = cb; }
void freenect_set_video_callback(freenect_device *dev, freenect_video_cb cb) { dev->video_cb = cb; }
void freenect_set_video_chunk_callback(freenect_device *dev, freenect_chunk_cb cb) { dev->chunk_cb = cb; }
int freenect_start_depth(freenect_device *dev) { dev->depth_running = true; return 0; }
int freenect_start_video(freenect_device *dev) { dev->video_running = true; return 0; }
int freenect_stop_depth(freenect_device *dev) { dev->depth_running = false; return 0; }
int freenect_stop_video(freenect_device *dev) { dev->video_running = false; return 0; }

int freenect_process_events_timeout(freenect_context *ctx, struct timeval *timeout) {
    freenect_device *device = ctx->device;
    assert(timeout->tv_sec == 0 && timeout->tv_usec == 50000);
    if (device->disconnected) return -4;
    if (!device->interrupted) {
        device->interrupted = true;
        return -10; // LIBUSB_ERROR_INTERRUPTED
    }
    struct timespec interval = {.tv_nsec = 33000000};
    nanosleep(&interval, NULL);
    uint32_t timestamp = ++device->frames * 33;
    // Fail in the middle of an ongoing scan, then allow a fresh USB session.
    if (device->high && device->frames == 18 && !device->reopened
        && getenv("KINECT_TEST_RECOVERY_DIR")) {
        assert(recovery_marker("disconnected", "wx"));
        device->disconnected = true;
        return -4; // LIBUSB_ERROR_NO_DEVICE
    }
    if (device->depth_running && device->depth_cb)
        device->depth_cb(device, device->depth, timestamp);
    if (device->video_running && device->high && device->chunk_cb) {
        // The native 1280×960 payload ends with a short packet that the
        // libfreenect callback does not deliver in its advertised SXGA mode.
        for (size_t packet = 0; packet < sizeof device->bayer / CHUNK; ++packet) {
            if (device->frames == 1 && packet == 12) continue;
            device->chunk_cb(NULL, device->bayer + packet * CHUNK, (int)packet, CHUNK, NULL);
        }
        if (device->reopened && device->frames == 2 && device->depth_running && device->depth_cb)
            assert(recovery_marker("frames-after-reconnect", "wx"));
    } else if (device->video_running && device->video_cb) {
        device->video_cb(device, device->rgb, timestamp);
    }
    return 0;
}

freenect_registration freenect_copy_registration(freenect_device *device) {
    (void)device;
    freenect_registration reg = {0};
    reg.zero_plane_info.reference_distance = 120;
    reg.zero_plane_info.reference_pixel_size = 0.1f;
    reg.raw_to_mm_shift = calloc(2048, sizeof *reg.raw_to_mm_shift);
    reg.depth_to_rgb_shift = calloc(10000, sizeof *reg.depth_to_rgb_shift);
    reg.registration_table = calloc(PIXELS, sizeof *reg.registration_table);
    assert(reg.raw_to_mm_shift && reg.depth_to_rgb_shift && reg.registration_table);
    for (int i = 1; i < 2047; ++i) reg.raw_to_mm_shift[i] = i;
    for (int i = 0; i < PIXELS; ++i) {
        reg.registration_table[i][0] = (i % WIDTH) * 256;
        reg.registration_table[i][1] = i / WIDTH;
    }
    return reg;
}

int freenect_destroy_registration(freenect_registration *reg) {
    free(reg->raw_to_mm_shift);
    free(reg->depth_to_rgb_shift);
    free(reg->registration_table);
    return 0;
}
