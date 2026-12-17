// luch-kms: lowest-latency full-screen capture.
//
// Reads the scanout framebuffer straight from KMS the moment the compositor flips it (no compositor
// copy, no PipeWire), imports it into EGL/GLES (Mesa understands every Intel modifier, including the
// CCS-compressed ones the media engine can't read), scales + converts RGB->NV12 (BT.709, limited
// range) with two shader passes straight into a VA-API surface, and encodes it with h264_vaapi, hevc_vaapi or
// av1_vaapi (async_depth=1, Sunshine/ALVR settings). Without VA-API (NVIDIA's driver encodes none), the converted
// planes are read back for NVENC (h264_nvenc, hevc_nvenc, av1_nvenc), else for libx264 or libopenh264 (H.264). Same
// design as Sunshine's kmsgrab + EGL path.
//
// Needs CAP_SYS_ADMIN for drmModeGetFB2 handles (as Sunshine's kmsgrab).
// stdout: packets, each [u32 len BE][u8 flags: bit0 IDR][u64 capture_us BE (CLOCK_MONOTONIC)][len bytes]
//         flags bit1: not a picture but why luch-kms stops (UTF-8 text), the last packet before it exits.
// stdin:  'k' = force IDR, EOF = quit.   --bench: no output, timing on stderr.
// Every plane of the screen is read and blended in the shader bottom up, as the display does: a compositor may put a
// window on a plane of its own (KWin 6.8 does), and one plane alone then shows what is behind it. The hardware cursor
// plane is blended over them all (as Sunshine does).
// SPDX-License-Identifier: GPL-3.0-or-later
#define EGL_EGLEXT_PROTOTYPES
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES3/gl3.h>
#include <GLES2/gl2ext.h>
#include <drm_fourcc.h>
#include <errno.h>
#include <fcntl.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/hwcontext_drm.h>
#include <libavutil/hwcontext_vaapi.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <math.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <xf86drm.h>
#include <xf86drmMode.h>
#include "cards.h"
#include "nvenc.h"

static int64_t mono_us(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec * 1000000LL + t.tv_nsec / 1000; }
/// Says why luch-kms stops, on stderr and to luchd (a packet with flags bit1, as the stream's last), and exits with
/// `status`. `prefix` starts the words.
static void die_as(int status, const char *prefix, const char *fmt, va_list ap) __attribute__((noreturn));
static void die_as(int status, const char *prefix, const char *fmt, va_list ap) {
    char why[512];
    size_t p = (size_t)snprintf(why, sizeof why, "%s", prefix);
    vsnprintf(why + p, sizeof why - p, fmt, ap);
    fprintf(stderr, "luch-kms: %s\n", why);
    uint32_t len = strlen(why); uint8_t h[13] = {0};
    for (int i = 0; i < 4; i++) h[i] = len >> (24 - 8 * i);
    h[4] = 2;
    if (fwrite(h, 1, sizeof h, stdout) == sizeof h) fwrite(why, 1, len, stdout);
    fflush(stdout);
    exit(status);
}
static void die_with(const char *fmt, ...) __attribute__((noreturn, format(printf, 1, 2)));
static void die_with(const char *fmt, ...) { va_list ap; va_start(ap, fmt); die_as(1, "", fmt, ap); }
// The encoder refused (it would not open, or took no frame, or its surfaces would not bind): luchd tells these by their
// words ("encoder refused: ") and status, and starts the show again with another codec or on the CPU. Never for a
// screen that is off, a missing permission or EGL (another codec would not help there).
#define ENCODER_REFUSED_STATUS 3
static void die_encoder(const char *fmt, ...) __attribute__((noreturn, format(printf, 1, 2)));
static void die_encoder(const char *fmt, ...) {
    va_list ap; va_start(ap, fmt); die_as(ENCODER_REFUSED_STATUS, "encoder refused: ", fmt, ap);
}
#define DIE(...) die_with(__VA_ARGS__)
static void ck(int r, const char *what) { if (r < 0) { char s[128]; av_strerror(r, s, sizeof s); DIE("%s: %s", what, s); } }
static void ck_encoder(int r, const char *what) {
    if (r < 0) { char s[128]; av_strerror(r, s, sizeof s); die_encoder("%s: %s", what, s); }
}

// Pictures given in a row to the encoder without a packet out: it has stopped (a GPU that reset, a driver gone wrong).
// luchd counts the same for its own encoders (ladder.rs, STALL_FRAMES).
#define STALL_FRAMES 120

// What one picture given to the encoder came to (`got`: a packet came out; `given`: pictures given so far;
// `fail_after`: LUCH_ENCODER=fail-after:N, else 0): NULL while the show goes on, else why the encoder broke. luch-kms
// then ends as for a refusal, and luchd goes on with the next rung of its ladder (PROTOCOL.md 4, "A later start").
const char *luch_kms_broke(int *dry, int got, long given, long fail_after) {
    if (fail_after > 0 && given >= fail_after) return "LUCH_ENCODER=fail-after: broken on purpose";
    *dry = got ? 0 : *dry + 1;
    if (*dry < STALL_FRAMES) return NULL;
    static char why[64];
    snprintf(why, sizeof why, "no picture out of the encoder for %d pictures in", *dry);
    return why;
}


// When pictures go (times in µs): on a change, or `keepalive_us` after the last one on a still screen; and at most one
// per `slot_us` (0: no cap) on a faster screen, a flip a quarter slot early for its slot still going, later slots not
// piling up (as luchd's Pacer). luch-kms' tests drive it as the loop does.
typedef struct { int64_t keepalive_us, slot_us, due_us, last_out; } LuchPace;

// Whether a picture goes at `now`: `changed` (a flip, the cursor), `force` (a keyframe asked for).
int luch_kms_pace(LuchPace *p, int64_t now, int changed, int force) {
    // With a cap, a repeat may go a quarter slot early as a flip may (the slot check keeps the rate): the poll's tick
    // would otherwise make every repeat late (48 a second for a 50 fps mode, whose keepalive is its slot).
    int64_t still = p->slot_us ? p->keepalive_us - p->slot_us / 4 : p->keepalive_us;
    if (!changed && now - p->last_out < still && !force) return 0;
    if (p->slot_us && !force && p->due_us && now + p->slot_us / 4 < p->due_us) return 0;
    if (p->slot_us) {
        int64_t next = (p->due_us ? p->due_us : now) + p->slot_us;
        p->due_us = next > now ? next : now + p->slot_us;
    }
    return 1;
}

// The picture taken at `taken` was encoded and sent by `sent`. The repeat is timed from when it was taken: timed from
// `sent`, a still screen got one picture per keepalive plus the convert and encode (48 a second at 1080p, not 60).
// But a picture slower than the keepalive (the CPU at a big size) is followed by half a keepalive's rest, so the
// repeats do not go back to back; a quicker one keeps the full rate.
void luch_kms_paced(LuchPace *p, int64_t taken, int64_t sent) {
    // Slower than a slot (with a cap) or the keepalive (without): the rate cannot be kept anyway.
    int64_t slow = p->slot_us ? p->slot_us : p->keepalive_us;
    p->last_out = sent - taken >= slow ? sent - p->keepalive_us / 2 : taken;
}


// Mesa's radeonsi HEVC encoder leaves slice_loop_filter_across_slices_enabled_flag out of the slice header, while the PPS
// that ffmpeg writes says pps_loop_filter_across_slices_enabled_flag = 1, i.e. that the flag is there: every decoder
// reads a broken header and shows garbage. When the first IDR slice shows the flag missing, the flag is cleared in each
// PPS we send (one slice per picture, so across-slice filtering is no loss). An encoder that writes it correctly is left alone.
static int hevc_pps_fix = -1; // -1 not decided yet, 0 stream is fine, 1 clear the flag in the PPS

static int rbit(const uint8_t *b, int pos) { return (b[pos >> 3] >> (7 - (pos & 7))) & 1; }
static unsigned rue(const uint8_t *b, int *pos) {
    int z = 0;
    while (z < 24 && !rbit(b, *pos)) { (*pos)++; z++; }
    (*pos)++;
    unsigned v = 0;
    for (int i = 0; i < z; i++) v = v << 1 | rbit(b, (*pos)++);
    return (1u << z) - 1 + v;
}

static void hevc_fix_pps(uint8_t *d, int n) {
    uint8_t *pps = NULL;
    for (int i = 0; i + 4 < n; i++) {
        if (d[i] || d[i + 1] || d[i + 2] != 1) continue;
        uint8_t *nal = d + i + 3;
        int t = (nal[0] >> 1) & 0x3f, left_in_nal = n - (i + 3);
        if (t == 34) pps = nal;
        if ((t != 19 && t != 20) || hevc_pps_fix >= 0) continue;
        uint8_t r[24] = {0};
        for (int k = 0, m = 0; k < 24 && k < left_in_nal; k++) {
            if (k >= 2 && nal[k] == 3 && !nal[k - 1] && !nal[k - 2]) continue; // emulation prevention
            r[m++] = nal[k];
        }
        int pos = 16; // after the NAL unit header
        if (!rbit(r, pos++)) continue; // first_slice_segment_in_pic_flag
        pos++; // no_output_of_prior_pics_flag
        rue(r, &pos); // slice_pic_parameter_set_id
        if (rue(r, &pos) != 2) continue; // an I slice
        pos += 2; // slice_sao_luma_flag, slice_sao_chroma_flag (the SPS has SAO on)
        rue(r, &pos); // slice_qp_delta
        int rem = 8 - (pos & 7), tail = r[pos >> 3] & ((1 << rem) - 1);
        int aligned_here = tail == (1 << (rem - 1)); // a 1 and zeros up to the byte end: byte_alignment() right now
        if (rem == 1 && aligned_here && r[(pos >> 3) + 1] == 0x80) aligned_here = 0; // a flag, the alignment in the next byte
        hevc_pps_fix = aligned_here;
        fprintf(stderr, "luch-kms: HEVC slice header %s slice_loop_filter_across_slices_enabled_flag%s\n",
                aligned_here ? "lacks" : "has", aligned_here ? ": clearing it in the PPS" : "");
    }
    if (hevc_pps_fix != 1 || !pps) return;
    // Find the flag in the PPS by its syntax (the first 6 bytes must not hold emulation prevention).
    uint8_t r[16] = {0};
    for (int k = 0; k < 16; k++) r[k] = pps[k];
    if (r[2] == 0 && r[3] == 0 && r[4] == 3) return;
    int pos = 16;
    rue(r, &pos); rue(r, &pos);            // pps_id, sps_id
    pos += 1 + 1 + 3 + 1 + 1;              // dependent_slice_segments, output_flag_present, extra bits, sign hiding, cabac_init
    rue(r, &pos); rue(r, &pos); rue(r, &pos); // num_ref_idx l0, l1, init_qp
    pos += 1 + 1;                          // constrained_intra_pred, transform_skip
    int cu_qp_delta = rbit(r, pos++);
    if (cu_qp_delta) rue(r, &pos);         // diff_cu_qp_delta_depth
    rue(r, &pos); rue(r, &pos);            // cb, cr qp offsets
    pos += 1 + 1 + 1 + 1;                  // slice chroma qp offsets present, weighted pred, bipred, transquant bypass
    int tiles = rbit(r, pos++);
    pos++;                                 // entropy_coding_sync
    if (tiles || (pos >> 3) >= 8) return;
    pps[pos >> 3] &= ~(0x80 >> (pos & 7)); // pps_loop_filter_across_slices_enabled_flag := 0
}

static PFNGLEGLIMAGETARGETTEXTURE2DOESPROC img_to_tex;

// ---------- EGL / GLES ----------

static EGLDisplay egl_init(const char *render) {
    // Import scanout buffers into an EGL context on the same GPU that owns the KMS card. Mesa's
    // surfaceless platform otherwise picks the first render node, which on a hybrid system can be
    // another GPU; eglCreateImage() then fails with EGL_BAD_MATCH for every frame.
    EGLDisplay d = EGL_NO_DISPLAY;
    PFNEGLQUERYDEVICESEXTPROC query_devices = (PFNEGLQUERYDEVICESEXTPROC)eglGetProcAddress("eglQueryDevicesEXT");
    PFNEGLQUERYDEVICESTRINGEXTPROC device_string = (PFNEGLQUERYDEVICESTRINGEXTPROC)eglGetProcAddress("eglQueryDeviceStringEXT");
    PFNEGLGETPLATFORMDISPLAYEXTPROC get_platform_display = (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT");
    if (render && query_devices && device_string && get_platform_display) {
        EGLDeviceEXT devices[16];
        EGLint n = 0;
        if (query_devices(16, devices, &n)) {
            for (EGLint i = 0; i < n; i++) {
                const char *node = device_string(devices[i], EGL_DRM_RENDER_NODE_FILE_EXT);
                if (!node) node = device_string(devices[i], EGL_DRM_DEVICE_FILE_EXT);
                if (!node || strcmp(node, render)) continue;
                d = get_platform_display(EGL_PLATFORM_DEVICE_EXT, devices[i], NULL);
                if (d != EGL_NO_DISPLAY) {
                    fprintf(stderr, "luch-kms: EGL device %s\n", node);
                    break;
                }
                d = EGL_NO_DISPLAY;
            }
        }
    }
    if (d == EGL_NO_DISPLAY) {
        d = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, NULL);
        fprintf(stderr, "luch-kms: EGL device: default (no match for %s)\n", render ? render : "?");
    }
    if (d == EGL_NO_DISPLAY || !eglInitialize(d, NULL, NULL)) DIE("EGL init failed");
    eglBindAPI(EGL_OPENGL_ES_API);
    const EGLint ctx_attr[] = { EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE };
    EGLContext ctx = eglCreateContext(d, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, ctx_attr);
    if (ctx == EGL_NO_CONTEXT || !eglMakeCurrent(d, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx)) DIE("EGL context failed");
    img_to_tex = (void *)eglGetProcAddress("glEGLImageTargetTexture2DOES");
    if (!img_to_tex) DIE("no glEGLImageTargetTexture2DOES");
    return d;
}

/// The attributes eglCreateImage takes for one layer of a DMA-BUF (up to 4 planes, one fd), EGL_NONE last, in `a`
/// (room for 64); returns how many. A buffer without a modifier (DRM_FORMAT_MOD_INVALID) is told none: the driver
/// then lays it out as it made it.
static int import_attrs(EGLAttrib *a, int fd, uint32_t fourcc, int w, int h, uint64_t mod, int nplanes,
                        const uint32_t *offsets, const uint32_t *pitches) {
    static const EGLint fd_k[] = { EGL_DMA_BUF_PLANE0_FD_EXT, EGL_DMA_BUF_PLANE1_FD_EXT, EGL_DMA_BUF_PLANE2_FD_EXT, EGL_DMA_BUF_PLANE3_FD_EXT };
    static const EGLint off_k[] = { EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGL_DMA_BUF_PLANE1_OFFSET_EXT, EGL_DMA_BUF_PLANE2_OFFSET_EXT, EGL_DMA_BUF_PLANE3_OFFSET_EXT };
    static const EGLint pit_k[] = { EGL_DMA_BUF_PLANE0_PITCH_EXT, EGL_DMA_BUF_PLANE1_PITCH_EXT, EGL_DMA_BUF_PLANE2_PITCH_EXT, EGL_DMA_BUF_PLANE3_PITCH_EXT };
    static const EGLint lo_k[] = { EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT };
    static const EGLint hi_k[] = { EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT };
    int n = 0;
    a[n++] = EGL_WIDTH; a[n++] = w; a[n++] = EGL_HEIGHT; a[n++] = h; a[n++] = EGL_LINUX_DRM_FOURCC_EXT; a[n++] = fourcc;
    for (int i = 0; i < nplanes && i < 4; i++) {
        a[n++] = fd_k[i]; a[n++] = fd; a[n++] = off_k[i]; a[n++] = offsets[i]; a[n++] = pit_k[i]; a[n++] = pitches[i];
        if (mod == DRM_FORMAT_MOD_INVALID) continue;
        a[n++] = lo_k[i]; a[n++] = (EGLAttrib)(mod & 0xffffffff); a[n++] = hi_k[i]; a[n++] = (EGLAttrib)(mod >> 32);
    }
    a[n++] = EGL_NONE;
    return n;
}

/// The modifier a framebuffer's buffer is laid out by, from drmModeGetFB2's `flags` and `modifier`:
/// DRM_FORMAT_MOD_INVALID (none) when it was made without one. GetFB2 says 0 then, which is LINEAR, and EGL told LINEAR
/// for a tiled buffer reads it as rows (a scrambled picture); told none, the driver takes it as it made it. Sunshine's
/// kmsgrab reads it the same way.
static uint64_t fb_modifier(uint32_t flags, uint64_t modifier) {
    return flags & DRM_MODE_FB_MODIFIERS ? modifier : DRM_FORMAT_MOD_INVALID;
}

/// What the driver's list of modifiers for a format (eglQueryDmaBufModifiersEXT, `n` of them) says of `mod`.
enum { MOD_LISTED, MOD_NOT_LISTED, MOD_NONE_LISTED, MOD_NONE };
static int modifier_verdict(uint64_t mod, const uint64_t *listed, int n) {
    if (mod == DRM_FORMAT_MOD_INVALID) return MOD_NONE;
    if (n <= 0) return MOD_NONE_LISTED;
    for (int i = 0; i < n; i++) if (listed[i] == mod) return MOD_LISTED;
    return MOD_NOT_LISTED;
}

/// Why the last scanout buffer did not import ("" since one did): the words luch-kms ends with when none does for a
/// while (a driver that takes none of them would otherwise leave the receiver with no picture and no reason).
static char import_why[384];

/// Whether `why` was said already, among the last 8 different reasons (buffers that take turns, a plane's and the
/// cursor's, each said once); remembered if not.
static int said_before(const char *why) {
    static char said[8][384]; static int next;
    for (int i = 0; i < 8; i++) if (!strcmp(said[i], why)) return 1;
    snprintf(said[next++ % 8], sizeof said[0], "%s", why);
    return 0;
}

/// Records (and says once, not for every frame) why EGL would not take a buffer of `fourcc` with modifier `mod`.
static void import_refused(EGLDisplay d, uint32_t fourcc, uint64_t mod, EGLint err) {
    static const char *said[] = {
        "the driver lists this modifier for the format", "the driver does not list this modifier for the format",
        "the driver lists no modifiers for the format", "a buffer made without a modifier",
    };
    uint64_t listed[128]; EGLBoolean external[128]; EGLint n = 0;
    const char *exts = eglQueryString(d, EGL_EXTENSIONS);
    int can_list = exts && strstr(exts, "EGL_EXT_image_dma_buf_import_modifiers");
    PFNEGLQUERYDMABUFMODIFIERSEXTPROC query =
        can_list ? (PFNEGLQUERYDMABUFMODIFIERSEXTPROC)eglGetProcAddress("eglQueryDmaBufModifiersEXT") : NULL;
    if (!query || !query(d, (EGLint)fourcc, 128, (EGLuint64KHR *)listed, external, &n)) n = 0;
    int v = modifier_verdict(mod, listed, n), external_only = 0;
    for (int i = 0; v == MOD_LISTED && i < n; i++) if (listed[i] == mod) external_only = external[i];
    snprintf(import_why, sizeof import_why, "EGL takes no %.4s buffer with modifier 0x%llx (EGL error 0x%x; %s%s%s)",
             (const char *)&fourcc, (unsigned long long)mod, err, said[v], external_only ? ", external only" : "",
             can_list ? "" : "; EGL has no EGL_EXT_image_dma_buf_import_modifiers");
    // Said once, not for every frame (a cursor that never imports is tried with every picture).
    if (!said_before(import_why)) fprintf(stderr, "luch-kms: %s\n", import_why);
}

/// EGLImage over one layer of a DMA-BUF (up to 4 planes, one fd).
static EGLImage egl_import(EGLDisplay d, int fd, uint32_t fourcc, int w, int h, uint64_t mod, int nplanes,
                           const uint32_t *offsets, const uint32_t *pitches) {
    EGLAttrib a[64];
    import_attrs(a, fd, fourcc, w, h, mod, nplanes, offsets, pitches);
    EGLImage img = eglCreateImage(d, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, a);
    if (img == EGL_NO_IMAGE) import_refused(d, fourcc, mod, eglGetError());
    return img;
}

/// A compiled shader, or 0 with the compiler's words in `why`.
static GLuint shader(GLenum type, const char *src, char *why, size_t n) {
    GLuint s = glCreateShader(type);
    glShaderSource(s, 1, &src, NULL);
    glCompileShader(s);
    GLint ok; glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char log[512] = "";
        glGetShaderInfoLog(s, sizeof log, NULL, log);
        snprintf(why, n, "shader: %s", log[0] ? log : "no log");
        glDeleteShader(s);
        return 0;
    }
    return s;
}

/// A linked program of the vertex shader below and `frag`, or 0 with the compiler's or the linker's words in `why`.
static GLuint program(const char *frag, char *why, size_t n) {
    // rot: how the picture lies in the scanout buffer (see upright_turns); uv is turned so the output stands upright.
    // In both the buffer and the output, y = 0 is the first row (the top of the picture).
    static const char *vs =
        "#version 300 es\n"
        "uniform int rot; out vec2 uv;\n"
        "void main() { vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));\n"
        "  uv = rot == 1 ? vec2(p.y, 1.0 - p.x) : rot == 2 ? vec2(1.0 - p.x, 1.0 - p.y) : rot == 3 ? vec2(1.0 - p.y, p.x) : p;\n"
        "  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0); }\n";
    GLuint v = shader(GL_VERTEX_SHADER, vs, why, n), f = v ? shader(GL_FRAGMENT_SHADER, frag, why, n) : 0;
    if (!f) { if (v) glDeleteShader(v); return 0; }
    GLuint p = glCreateProgram();
    glAttachShader(p, v);
    glAttachShader(p, f);
    glLinkProgram(p);
    glDeleteShader(v); glDeleteShader(f); // freed with the program
    GLint ok; glGetProgramiv(p, GL_LINK_STATUS, &ok);
    if (!ok) {
        char log[512] = "";
        glGetProgramInfoLog(p, sizeof log, NULL, log);
        snprintf(why, n, "link: %s", log[0] ? log : "no log");
        glDeleteProgram(p);
        return 0;
    }
    return p;
}

// BT.709 limited range. The scanout textures are sampled as external (any modifier/format).
// Layers are blended bottom up over black, as KMS blends planes; dst is a layer's rectangle on the picture, area its
// part of the buffer, both in 0..1; how.x is the plane's own alpha, how.y its pixel blend mode (0 premultiplied,
// 1 coverage, 2 none).
#define MAX_LAYERS 6 // Intel's displays have up to five planes besides the cursor
#define MAX_PLANES 16 // that can show on one screen
// The layers' samplers and blend(), which lays them over each other, are written for the number of layers the driver links
// (frag_source): six external samplers and the cursor's are more than some drivers have units for (LUCH-3A).
#define FRAG_TOP "#version 300 es\n#extension GL_OES_EGL_image_external_essl3 : require\nprecision highp float;\n"
#define FRAG_HEAD "uniform vec4 dst[6], area[6]; uniform int layers;\n" \
                  "uniform vec2 how[6];\n" \
                  "uniform samplerExternalOES cur; uniform vec4 crect; uniform bool has_cur; uniform int taps;\n" \
                  "in vec2 uv; out vec4 o;\n" \
                  /* Where layer i's rectangle covers p, its texel k (read by blend(), which names the layer's sampler) */ \
                  /* laid over c. No GLSL function here takes a sampler: NVIDIA's compiler refuses one (LUCH-3N).     */ \
                  "bool inside(int i, vec2 p, out vec2 t) { vec2 q = (p - dst[i].xy) / dst[i].zw;\n" \
                  "  t = area[i].xy + q * area[i].zw;\n" \
                  "  return !(any(lessThan(q, vec2(0.0))) || any(greaterThan(q, vec2(1.0)))); }\n" \
                  "vec3 over(vec3 c, vec4 k, int i) {\n" \
                  "  if (how[i].y > 1.5) k.a = 1.0; else if (how[i].y > 0.5) k.rgb *= k.a;\n" \
                  "  k *= how[i].x; return k.rgb + c * (1.0 - k.a); }\n" \
                  "vec3 px_at(vec2 p) { vec3 c = blend(p);\n" \
                  "  if (has_cur) { vec2 q = (p - crect.xy) / crect.zw;\n" \
                  "    if (all(greaterThanEqual(q, vec2(0.0))) && all(lessThan(q, vec2(1.0)))) {\n" \
                  "      vec4 k = texture(cur, q); c = k.rgb + c * (1.0 - k.a); } }\n" \
                  "  return c; }\n" \
                  /* One bilinear tap per output pixel reads only 2x2 source texels: downscaling by more than ~1.3x then skips   */ \
                  /* texels unevenly and thin strokes (text) double or shimmer. Average taps x taps samples over the footprint. */ \
                  "vec3 px() { if (taps <= 1) return px_at(uv);\n" \
                  "  vec2 dx = dFdx(uv), dy = dFdy(uv); vec3 sum = vec3(0.0); float n = float(taps);\n" \
                  "  for (int i = 0; i < taps; i++) for (int j = 0; j < taps; j++)\n" \
                  "    sum += px_at(uv + ((float(i) + 0.5) / n - 0.5) * dx + ((float(j) + 0.5) / n - 0.5) * dy);\n" \
                  "  return sum / (n * n); }\n"
static const char *FRAG_Y = FRAG_HEAD
    "void main() { vec3 c = px();\n"
    "  o = vec4(dot(c, vec3(0.2126, 0.7152, 0.0722)) * (219.0/255.0) + 16.0/255.0, 0.0, 0.0, 1.0); }\n";
static const char *FRAG_UV = FRAG_HEAD
    "void main() { vec3 c = px();\n"
    "  float u = dot(c, vec3(-0.1146, -0.3854, 0.5)) * (224.0/255.0) + 128.0/255.0;\n"
    "  float v = dot(c, vec3(0.5, -0.4542, -0.0458)) * (224.0/255.0) + 128.0/255.0;\n"
    "  o = vec4(u, v, 0.0, 1.0); }\n";

/// The layers the shaders blend, at most MAX_LAYERS: fewer when a driver cannot link that many samplers.
static int max_layers = MAX_LAYERS;

/// A fragment shader of `body` (FRAG_Y or FRAG_UV) blending `n` layers: their samplers l0.. and blend(), which lays
/// them over black bottom up, each layer's texture read inline by its own sampler's name. malloc'ed.
static char *frag_source(const char *body, int n) {
    size_t cap = strlen(FRAG_TOP) + strlen(body) + 256 + (size_t)n * 160;
    char *src = malloc(cap);
    if (!src) DIE("out of memory");
    size_t at = (size_t)snprintf(src, cap, "%suniform samplerExternalOES", FRAG_TOP);
    for (int i = 0; i < n; i++) at += (size_t)snprintf(src + at, cap - at, "%s l%d", i ? "," : "", i);
    at += (size_t)snprintf(src + at, cap - at, ";\nvec3 blend(vec2 p);\n%s\nvec3 blend(vec2 p) { vec3 c = vec3(0.0); vec2 t;", body);
    for (int i = 0; i < n; i++)
        at += (size_t)snprintf(src + at, cap - at,
                               "\n  if (%d >= layers) return c; if (inside(%d, p, t)) c = over(c, texture(l%d, t), %d);",
                               i, i, i, i);
    snprintf(src + at, cap - at, "\n  return c; }\n");
    return src;
}

/// The Y and UV programs, with as many layers as the driver links: six, else three, else one (the cursor's sampler
/// is one more). Neither linking even with one layer stops luch-kms, with the linker's words and the GPU's name.
static void programs(GLuint progs[2]) {
    static const int tries[] = {MAX_LAYERS, 3, 1};
    char why[512] = "";
    for (size_t t = 0; t < sizeof tries / sizeof *tries; t++) {
        max_layers = tries[t];
        const char *bodies[2] = {FRAG_Y, FRAG_UV};
        for (int i = 0; i < 2; i++) {
            char *src = frag_source(bodies[i], max_layers);
            progs[i] = program(src, why, sizeof why);
            free(src);
            if (!progs[i]) break;
        }
        if (progs[0] && progs[1]) {
            if (max_layers < MAX_LAYERS) fprintf(stderr, "luch-kms: the shaders blend at most %d plane(s) on this GPU\n", max_layers);
            return;
        }
        if (progs[0]) glDeleteProgram(progs[0]);
        progs[0] = progs[1] = 0;
        fprintf(stderr, "luch-kms: the shaders with %d layer(s) do not build: %s\n", max_layers, why);
    }
    DIE("link failed: %s (GL_RENDERER %s, GL_VERSION %s)", why, (const char *)glGetString(GL_RENDERER),
        (const char *)glGetString(GL_VERSION));
}

// ---------- caches ----------

/// One NV12 VA surface from the encoder pool, with its two planes bound as GL render targets.
typedef struct { VASurfaceID id; GLuint fbo[2]; int geo[4]; } Target; // geo: picture rectangle drawn last (x, y, w, h)
static Target targets[16]; static int n_targets;

/// Imported scanout buffer, keyed by KMS framebuffer id (the compositor cycles a few of them).
typedef struct { uint32_t fb_id; ino_t ino; GLuint tex; EGLImage img; int fd; int w, h; } Source;
/// Separate caches, one a plane: a new buffer of a plane or of the cursor must never evict another one being sampled,
/// and a plane's buffers stay imported when the planes under it come and go.
typedef struct { Source s[8]; int next; } Cache;
static Cache plane_cache[MAX_PLANES], cursor_cache;

static Target *software_target(EGLDisplay d, int W, int H) {
    (void)d;
    if (n_targets) return &targets[0];
    Target *t = &targets[n_targets++];
    int AH = (H + 15) & ~15;
    for (int l = 0; l < 2; l++) {
        GLuint tex;
        glGenTextures(1, &tex);
        glBindTexture(GL_TEXTURE_2D, tex);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_NEAREST);
        glTexImage2D(GL_TEXTURE_2D, 0, l == 0 ? GL_R8 : GL_RG8, l == 0 ? W : W / 2,
                     l == 0 ? AH : AH / 2, 0, l == 0 ? GL_RED : GL_RG, GL_UNSIGNED_BYTE, NULL);
        glGenFramebuffers(1, &t->fbo[l]);
        glBindFramebuffer(GL_FRAMEBUFFER, t->fbo[l]);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
        if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) DIE("software frame plane %d not renderable", l);
    }
    return t;
}

static Target *target_for(EGLDisplay d, AVFrame *f, int W, int H) {
    VASurfaceID id = (VASurfaceID)(uintptr_t)f->data[3];
    for (int i = 0; i < n_targets; i++) if (targets[i].id == id) return &targets[i];
    if (n_targets == 16) die_encoder("too many encoder surfaces");
    AVFrame *drm = av_frame_alloc();
    drm->format = AV_PIX_FMT_DRM_PRIME;
    ck_encoder(av_hwframe_map(drm, f, AV_HWFRAME_MAP_READ | AV_HWFRAME_MAP_WRITE), "export VA surface");
    const AVDRMFrameDescriptor *dd = (void *)drm->data[0];
    Target *t = &targets[n_targets++];
    t->id = id;
    // The coded picture is a multiple of 16 rows high (1088 for 1080): the extra rows are shown by a receiver that does not crop,
    // so they are bound and cleared to black too instead of staying green.
    int AH = (H + 15) & ~15;
    for (int l = 0; l < 2; l++) { // FFmpeg exports NV12 as two layers: R8 (Y) and GR88 (UV)
        const AVDRMLayerDescriptor *L = &dd->layers[dd->nb_layers == 2 ? l : 0];
        const AVDRMPlaneDescriptor *P = &L->planes[dd->nb_layers == 2 ? 0 : l];
        const AVDRMObjectDescriptor *O = &dd->objects[P->object_index];
        uint32_t off = P->offset, pitch = P->pitch;
        uint32_t fourcc = l == 0 ? DRM_FORMAT_R8 : DRM_FORMAT_GR88;
        EGLImage img = egl_import(d, O->fd, fourcc, l == 0 ? W : W / 2, l == 0 ? AH : AH / 2, O->format_modifier, 1, &off, &pitch);
        if (img == EGL_NO_IMAGE) die_encoder("cannot bind encoder surface plane %d", l);
        GLuint tex; glGenTextures(1, &tex); glBindTexture(GL_TEXTURE_2D, tex);
        img_to_tex(GL_TEXTURE_2D, img);
        glGenFramebuffers(1, &t->fbo[l]); glBindFramebuffer(GL_FRAMEBUFFER, t->fbo[l]);
        glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
        if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) die_encoder("encoder plane %d not renderable", l);
    }
    av_frame_free(&drm); // EGL images keep their own reference to the buffer
    return t;
}

/// How glReadPixels reads a plane of `channels` (1: the Y plane's R8, 2: the UV plane's RG8), given the pair the
/// driver names for it (GL_IMPLEMENTATION_COLOR_READ_FORMAT and _TYPE): GL_RED or GL_RG bytes where it names that pair
/// (Mesa does), else RGBA bytes, the one pair GLES 3 promises everywhere. `*bpp`: the bytes a pixel takes.
static int read_format(int channels, int impl_format, int impl_type, int *bpp) {
    int own = channels == 1 ? GL_RED : GL_RG;
    if (impl_format == own && impl_type == GL_UNSIGNED_BYTE) { *bpp = channels; return own; }
    *bpp = 4;
    return GL_RGBA;
}

/// The converted planes into `f` (YUV420P) for an encoder that takes the picture in memory (the CPU's, NVENC).
static void read_software_frame(Target *t, AVFrame *f, int W, int H) {
    glPixelStorei(GL_PACK_ALIGNMENT, 1);
    static uint8_t *buf;
    static int fmt[2], bpp[2];
    if (!buf && !(buf = malloc((size_t)W * H * 4))) DIE("out of memory");
    for (int l = 0; l < 2; l++) {
        int w = l ? W / 2 : W, h = l ? H / 2 : H;
        glBindFramebuffer(GL_FRAMEBUFFER, t->fbo[l]);
        glReadBuffer(GL_COLOR_ATTACHMENT0);
        if (!fmt[l]) {
            GLint impl_format = 0, impl_type = 0;
            glGetIntegerv(GL_IMPLEMENTATION_COLOR_READ_FORMAT, &impl_format);
            glGetIntegerv(GL_IMPLEMENTATION_COLOR_READ_TYPE, &impl_type);
            fmt[l] = read_format(l + 1, impl_format, impl_type, &bpp[l]);
            if (bpp[l] == 4) fprintf(stderr, "luch-kms: plane %d read back as RGBA (the driver reads it as 0x%x/0x%x)\n", l, impl_format, impl_type);
        }
        for (int i = 0; i < 8 && glGetError() != GL_NO_ERROR; i++) {} // earlier errors are not this read's
        glReadPixels(0, 0, w, h, fmt[l], GL_UNSIGNED_BYTE, buf);
        GLenum e = glGetError();
        if (e != GL_NO_ERROR)
            DIE("cannot read the converted picture back from the GPU (glReadPixels error 0x%x, plane %d as 0x%x; GL_RENDERER %s)", e, l,
                fmt[l], (const char *)glGetString(GL_RENDERER));
        const int b = bpp[l];
        for (int y = 0; y < h; y++) {
            const uint8_t *row = buf + (size_t)y * w * b;
            if (!l && b == 1) { memcpy(f->data[0] + (size_t)y * f->linesize[0], row, w); continue; }
            for (int x = 0; x < w; x++) {
                if (!l) { f->data[0][(size_t)y * f->linesize[0] + x] = row[(size_t)x * b]; continue; }
                f->data[1][(size_t)y * f->linesize[1] + x] = row[(size_t)x * b];
                f->data[2][(size_t)y * f->linesize[2] + x] = row[(size_t)x * b + 1];
            }
        }
    }
}

static Source *source_for(Cache *cache, EGLDisplay d, int card, uint32_t fb_id, int *w, int *h) {
    // KMS recycles framebuffer ids for new buffers, so the cache key is the buffer itself:
    // the DMA-BUF inode is stable per GEM object. A stale hit would replay an old frame.
    Source *sources = cache->s;
    drmModeFB2 *fb = drmModeGetFB2(card, fb_id);
    if (!fb || !fb->handles[0]) { if (fb) drmModeFreeFB2(fb); return NULL; }
    int fd = -1;
    int exported = drmPrimeHandleToFD(card, fb->handles[0], DRM_CLOEXEC | DRM_RDWR, &fd) == 0 && fd >= 0 ? 0 : errno ? errno : EIO;
    for (int i = 0; i < 4; i++) if (fb->handles[i] && (i == 0 || fb->handles[i] != fb->handles[0])) {
        struct drm_gem_close gc = { .handle = fb->handles[i] }; drmIoctl(card, DRM_IOCTL_GEM_CLOSE, &gc);
    }
    if (exported) {
        snprintf(import_why, sizeof import_why, "the driver gives no DMA-BUF of the screen's buffer (%s)", strerror(exported));
        drmModeFreeFB2(fb);
        return NULL;
    }
    struct stat st;
    ino_t ino = (fd >= 0 && fstat(fd, &st) == 0) ? st.st_ino : 0;
    for (int i = 0; i < 8; i++) if (sources[i].tex && sources[i].fb_id == fb_id && sources[i].ino == ino) {
        close(fd); drmModeFreeFB2(fb);
        *w = sources[i].w; *h = sources[i].h; return &sources[i];
    }
    int np = 0; while (np < 4 && fb->handles[np]) np++;
    EGLImage img = egl_import(d, fd, fb->pixel_format, fb->width, fb->height, fb_modifier(fb->flags, fb->modifier), np,
                              fb->offsets, fb->pitches);
    *w = fb->width; *h = fb->height;
    drmModeFreeFB2(fb);
    if (img == EGL_NO_IMAGE) { close(fd); return NULL; }
    import_why[0] = 0;
    Source *s = &sources[cache->next++ % 8];
    if (s->tex) { glDeleteTextures(1, &s->tex); eglDestroyImage(d, s->img); close(s->fd); }
    s->fb_id = fb_id; s->ino = ino; s->img = img; s->fd = fd; s->w = *w; s->h = *h;
    glGenTextures(1, &s->tex); glBindTexture(GL_TEXTURE_EXTERNAL_OES, s->tex);
    glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_EXTERNAL_OES, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    img_to_tex(GL_TEXTURE_EXTERNAL_OES, img);
    return s;
}

/// Atomic property ids of a plane, looked up once by name.
typedef struct { uint32_t id, fb, x, y, w, h; } PlaneProps;

static uint64_t prop_by_name(int fd, uint32_t obj, const char *name, uint32_t *prop_id) {
    drmModeObjectProperties *pr = drmModeObjectGetProperties(fd, obj, DRM_MODE_OBJECT_PLANE);
    uint64_t v = 0;
    for (uint32_t i = 0; pr && i < pr->count_props; i++) {
        drmModePropertyRes *r = drmModeGetProperty(fd, pr->props[i]);
        if (r && !strcmp(r->name, name)) { v = pr->prop_values[i]; if (prop_id) *prop_id = r->prop_id; }
        drmModeFreeProperty(r);
    }
    drmModeFreeObjectProperties(pr);
    return v;
}

/// The cursor plane that can sit on `crtc` (0 if none).
static uint32_t find_cursor(int fd, uint32_t crtc, PlaneProps *pp) {
    drmModeRes *res = drmModeGetResources(fd);
    int idx = -1;
    for (int i = 0; res && i < res->count_crtcs; i++) if (res->crtcs[i] == crtc) idx = i;
    drmModeFreeResources(res);
    drmModePlaneRes *pr = drmModeGetPlaneResources(fd);
    uint32_t found = 0;
    for (uint32_t i = 0; pr && i < pr->count_planes && !found; i++) {
        drmModePlane *p = drmModeGetPlane(fd, pr->planes[i]);
        if (p && idx >= 0 && (p->possible_crtcs & (1u << idx)) && prop_by_name(fd, p->plane_id, "type", NULL) == DRM_PLANE_TYPE_CURSOR)
            found = p->plane_id;
        drmModeFreePlane(p);
    }
    drmModeFreePlaneResources(pr);
    if (found) {
        pp->id = found;
        prop_by_name(fd, found, "FB_ID", &pp->fb); prop_by_name(fd, found, "CRTC_X", &pp->x);
        prop_by_name(fd, found, "CRTC_Y", &pp->y); prop_by_name(fd, found, "CRTC_W", &pp->w);
        prop_by_name(fd, found, "CRTC_H", &pp->h);
    }
    return found;
}

/// A plane that may show part of the screen, with the ids of the properties read for every frame.
// z: stands in for zpos on a plane without it; none, coverage: those values of "pixel blend mode".
typedef struct { uint32_t id, fb, crtc, x, y, w, h, sx, sy, sw, sh, zpos, alpha, blend; uint64_t z, none, coverage; } Plane;
/// What a plane shows now: its buffer, its rectangle on the screen in pixels and the part of the buffer in 16.16 fixed.
typedef struct { uint32_t fb; int plane; int64_t x, y, w, h; uint64_t sx, sy, sw, sh; uint32_t alpha, mode; } Layer; // plane: index in the list

/// The ids of a plane's "alpha" and "pixel blend mode" (0 without them) and the values the modes are told by.
static void blend_props(int fd, Plane *q) {
    prop_by_name(fd, q->id, "alpha", &q->alpha);
    prop_by_name(fd, q->id, "pixel blend mode", &q->blend);
    q->none = q->coverage = UINT64_MAX;
    drmModePropertyRes *r = q->blend ? drmModeGetProperty(fd, q->blend) : NULL;
    for (int i = 0; r && i < r->count_enums; i++) {
        if (!strcmp(r->enums[i].name, "None")) q->none = r->enums[i].value;
        if (!strcmp(r->enums[i].name, "Coverage")) q->coverage = r->enums[i].value;
    }
    drmModeFreeProperty(r);
}

/// The planes other than the cursor that can show on `crtc`, bottom first. `rotated`: one of those showing there is
/// turned or mirrored by the display itself.
static int screen_planes(int fd, uint32_t crtc, Plane *out, int *rotated) {
    drmModeRes *res = drmModeGetResources(fd);
    int idx = -1;
    for (int i = 0; res && i < res->count_crtcs; i++) if (res->crtcs[i] == crtc) idx = i;
    drmModeFreeResources(res);
    drmModePlaneRes *pr = drmModeGetPlaneResources(fd);
    int n = 0;
    for (uint32_t i = 0; pr && idx >= 0 && i < pr->count_planes && n < MAX_PLANES; i++) {
        drmModePlane *p = drmModeGetPlane(fd, pr->planes[i]);
        uint64_t type = p ? prop_by_name(fd, p->plane_id, "type", NULL) : DRM_PLANE_TYPE_CURSOR;
        if (p && (p->possible_crtcs & (1u << idx)) && type != DRM_PLANE_TYPE_CURSOR) {
            Plane q = {.id = p->plane_id};
            prop_by_name(fd, q.id, "FB_ID", &q.fb); prop_by_name(fd, q.id, "CRTC_ID", &q.crtc);
            prop_by_name(fd, q.id, "CRTC_X", &q.x); prop_by_name(fd, q.id, "CRTC_Y", &q.y);
            prop_by_name(fd, q.id, "CRTC_W", &q.w); prop_by_name(fd, q.id, "CRTC_H", &q.h);
            prop_by_name(fd, q.id, "SRC_X", &q.sx); prop_by_name(fd, q.id, "SRC_Y", &q.sy);
            prop_by_name(fd, q.id, "SRC_W", &q.sw); prop_by_name(fd, q.id, "SRC_H", &q.sh);
            q.z = prop_by_name(fd, q.id, "zpos", &q.zpos);
            if (!q.zpos) q.z = type == DRM_PLANE_TYPE_PRIMARY ? 0 : 1;
            blend_props(fd, &q);
            // bit 0 of "rotation" is rotate-0.
            if (p->crtc_id == crtc && (prop_by_name(fd, q.id, "rotation", NULL) & ~1ull)) *rotated = 1;
            int at = n++;
            while (at > 0 && out[at - 1].z > q.z) { out[at] = out[at - 1]; at--; }
            out[at] = q;
        }
        drmModeFreePlane(p);
    }
    drmModeFreePlaneResources(pr);
    return n;
}

/// Which buffer each plane shows on `crtc` (0: none). Cheap enough to ask every tick: one ioctl a plane under that
/// plane's lock, where reading properties takes the modeset locks the compositor needs too.
static void plane_buffers(int fd, uint32_t crtc, const Plane *planes, int n, uint32_t *fbs) {
    for (int i = 0; i < n; i++) {
        struct drm_mode_get_plane p = {.plane_id = planes[i].id};
        fbs[i] = !drmIoctl(fd, DRM_IOCTL_MODE_GETPLANE, &p) && p.crtc_id == crtc ? p.fb_id : 0;
    }
}

/// Where the planes showing a buffer put it, bottom first; at most MAX_LAYERS.
static int read_layers(int fd, uint32_t crtc, const Plane *planes, int n, const uint32_t *fbs, Layer *out) {
    Layer all[MAX_PLANES];
    uint64_t z[MAX_PLANES]; uint32_t ids[MAX_PLANES];
    int count = 0;
    for (int i = 0; i < n; i++) {
        const Plane *q = &planes[i];
        if (!fbs[i]) continue;
        drmModeObjectProperties *pr = drmModeObjectGetProperties(fd, q->id, DRM_MODE_OBJECT_PLANE);
        Layer l; memset(&l, 0, sizeof l);
        l.plane = i;
        l.alpha = 0xffff; // opaque, premultiplied: a plane without these properties
        uint32_t on = 0;
        uint64_t lz = q->z;
        for (uint32_t j = 0; pr && j < pr->count_props; j++) {
            uint32_t id = pr->props[j]; uint64_t v = pr->prop_values[j];
            if (id == q->fb) l.fb = (uint32_t)v;
            else if (id == q->crtc) on = (uint32_t)v;
            else if (id == q->zpos) lz = v;
            else if (id == q->alpha) l.alpha = (uint32_t)v;
            else if (id == q->blend) l.mode = v == q->coverage ? 1 : v == q->none ? 2 : 0;
            else if (id == q->x) l.x = (int64_t)v; // CRTC_X/Y are signed
            else if (id == q->y) l.y = (int64_t)v;
            else if (id == q->w) l.w = (int64_t)v;
            else if (id == q->h) l.h = (int64_t)v;
            else if (id == q->sx) l.sx = v;
            else if (id == q->sy) l.sy = v;
            else if (id == q->sw) l.sw = v;
            else if (id == q->sh) l.sh = v;
        }
        drmModeFreeObjectProperties(pr);
        if (!l.fb || on != crtc || l.w <= 0 || l.h <= 0) continue;
        // Bottom first; equal zpos by plane id, as the kernel orders them.
        int at = count++;
        while (at > 0 && (z[at - 1] > lz || (z[at - 1] == lz && ids[at - 1] > q->id))) {
            all[at] = all[at - 1]; z[at] = z[at - 1]; ids[at] = ids[at - 1]; at--;
        }
        all[at] = l; z[at] = lz; ids[at] = q->id;
    }
    if (count > MAX_LAYERS) count = MAX_LAYERS;
    memcpy(out, all, count * sizeof *out);
    return count;
}

#define SCREEN_OFF_WORDS "the screen is off or asleep: no display shows a picture now"

/// luch-kms' words when no plane shows a picture, from what the cards say: whether one is NVIDIA's (`nvidia`), its kernel
/// modesetting switch (`modeset`, /sys/module/nvidia_drm/parameters/modeset), whether it has a display connected
/// (`nvidia_connected`) and whether another GPU's card has one (`other_connected`).
/// - NVIDIA's driver without modesetting (nvidia-drm.modeset=0, its default before driver 560) gives KMS no planes at
///   all: that is no screen that is off (luchd keeps quiet about one), and it is said with the way out.
/// - NVIDIA's own X driver draws the screen without KMS even with modesetting on, which looks just like a screen that
///   is off: both are said, luchd knows whether the session is X11.
/// - Where another GPU has a display (an Optimus laptop's Intel or AMD screen), it is a screen that is off.
static void no_screen_words(int nvidia, const char *modeset, int nvidia_connected, int other_connected, char *out,
                            size_t n) {
    if (!nvidia || other_connected)
        snprintf(out, n, SCREEN_OFF_WORDS);
    else if (modeset && (modeset[0] == 'N' || modeset[0] == '0'))
        snprintf(out, n, "NVIDIA's driver runs without kernel modesetting (nvidia-drm.modeset=0), so the fast mode cannot "
                         "see the screen: add nvidia-drm.modeset=1 to the kernel's command line and restart, or choose "
                         "another mode");
    else if (nvidia_connected)
        snprintf(out, n, SCREEN_OFF_WORDS " (NVIDIA: under X11 NVIDIA's X driver shows the screen without KMS)");
    else
        snprintf(out, n, SCREEN_OFF_WORDS);
}

/// Whether the card `fd` has a display connected.
static int has_display(int fd) {
    drmModeRes *res = drmModeGetResources(fd);
    int on = 0;
    for (int i = 0; res && i < res->count_connectors && !on; i++) {
        drmModeConnector *c = drmModeGetConnector(fd, res->connectors[i]);
        on = c && c->connection == DRM_MODE_CONNECTED;
        if (c) drmModeFreeConnector(c);
    }
    if (res) drmModeFreeResources(res);
    return on;
}

/// no_screen_words for this computer's cards (all of them, LUCH_KMS_CARD or not), and luch-kms ends with them. A
/// firmware framebuffer's card (simpledrm: the boot console NVIDIA's driver left without modesetting) is no GPU with a
/// display.
static void say_no_screen(void) __attribute__((noreturn));
static void say_no_screen(void) {
    int nvidia = 0, nvidia_connected = 0, other_connected = 0;
    char modeset[8] = "", words[384];
    for (int i = 0; i < 8; i++) {
        char probe[32];
        snprintf(probe, sizeof probe, "/dev/dri/card%d", i);
        int fd = open(probe, O_RDWR | O_CLOEXEC);
        if (fd < 0) continue;
        drmVersionPtr v = drmGetVersion(fd);
        int nv = v && v->name && !strcmp(v->name, "nvidia-drm"), fw = v && luch_firmware_fb(v->name);
        if (v) drmFreeVersion(v);
        nvidia |= nv;
        if (!fw && has_display(fd)) { if (nv) nvidia_connected = 1; else other_connected = 1; }
        close(fd);
    }
    FILE *m = nvidia ? fopen("/sys/module/nvidia_drm/parameters/modeset", "r") : NULL;
    if (m) { if (!fgets(modeset, sizeof modeset, m)) modeset[0] = 0; fclose(m); }
    no_screen_words(nvidia, modeset, nvidia_connected, other_connected, words, sizeof words);
    DIE("%s", words);
}

/// How long the screen's buffers have not imported: luch-kms gives up on them (unread_step says 1) after more than 3 s
/// and at least 30 tries in a row. A tick with no buffer on the screen (`on_screen` 0: it is off) or with a picture
/// shown starts the count again.
typedef struct { int64_t since; int tries; } Unread;
static int unread_step(Unread *u, int64_t t, int on_screen, int shown) {
    if (!on_screen || shown) { u->since = 0; u->tries = 0; return 0; }
    if (!u->tries++) u->since = t;
    return u->tries >= 30 && t - u->since > 3000000;
}

/// The size of the picture `crtc` drives now; left as it was while the display is off.
static void read_mode(int fd, uint32_t crtc, int *w, int *h) {
    drmModeCrtc *m = drmModeGetCrtc(fd, crtc);
    if (m && m->mode_valid) { *w = m->mode.hdisplay; *h = m->mode.vdisplay; }
    drmModeFreeCrtc(m);
}

/// Current cursor state: fb (0 = hidden) and its rectangle on the CRTC in pixels.
typedef struct { uint32_t fb; int64_t x, y, w, h; } Cursor;
static Cursor read_cursor(int fd, const PlaneProps *pp) {
    Cursor c = {0};
    drmModeObjectProperties *pr = drmModeObjectGetProperties(fd, pp->id, DRM_MODE_OBJECT_PLANE);
    for (uint32_t i = 0; pr && i < pr->count_props; i++) {
        uint32_t id = pr->props[i]; uint64_t v = pr->prop_values[i];
        if (id == pp->fb) c.fb = (uint32_t)v;
        else if (id == pp->x) c.x = (int64_t)v; // CRTC_X/Y are signed (cursor may hang off the edge)
        else if (id == pp->y) c.y = (int64_t)v;
        else if (id == pp->w) c.w = (int64_t)v;
        else if (id == pp->h) c.h = (int64_t)v;
    }
    drmModeFreeObjectProperties(pr);
    return c;
}

/// How the picture lies in the plane's buffer: 0 upright, 1 on its side with its right edge up, 2 upside down, 3 with its
/// left edge up. A panel mounted sideways (the Steam Deck's: "panel orientation" Right Side Up) is driven in its own
/// portrait mode; a compositor that turns the desktop itself (KWin) hands the plane a buffer with the picture on its side.
/// One that lets the plane turn the buffer (rotation other than rotate-0) gives an upright picture. LUCH_KMS_ROTATE overrides.
static int upright_turns(int fd, uint32_t plane, uint32_t crtc) {
    const char *env = getenv("LUCH_KMS_ROTATE");
    if (env) return atoi(env) & 3;
    if (prop_by_name(fd, plane, "rotation", NULL) & ~1ull) return 0; // the plane turns it: bit 0 is rotate-0
    drmModeRes *res = drmModeGetResources(fd);
    int turns = 0;
    for (int i = 0; res && crtc && i < res->count_connectors; i++) {
        drmModeObjectProperties *pr = drmModeObjectGetProperties(fd, res->connectors[i], DRM_MODE_OBJECT_CONNECTOR);
        uint64_t on = 0; const char *orient = NULL; drmModePropertyRes *orient_prop = NULL; uint64_t orient_val = 0;
        for (uint32_t j = 0; pr && j < pr->count_props; j++) {
            drmModePropertyRes *r = drmModeGetProperty(fd, pr->props[j]);
            if (r && !strcmp(r->name, "CRTC_ID")) on = pr->prop_values[j];
            if (r && !strcmp(r->name, "panel orientation")) { orient_prop = r; orient_val = pr->prop_values[j]; continue; }
            drmModeFreeProperty(r);
        }
        for (int k = 0; orient_prop && k < orient_prop->count_enums; k++)
            if (orient_prop->enums[k].value == orient_val) orient = orient_prop->enums[k].name;
        // Checked on a Steam Deck (Right Side Up) under KWin: its buffer holds the desktop with the left edge up.
        if (on == crtc && orient)
            turns = !strcmp(orient, "Right Side Up") ? 3 : !strcmp(orient, "Upside Down") ? 2 : !strcmp(orient, "Left Side Up") ? 1 : 0;
        drmModeFreeProperty(orient_prop);
        drmModeFreeObjectProperties(pr);
    }
    drmModeFreeResources(res);
    return turns;
}

/// The biggest active plane without an alpha channel (gamescope keeps the game there and draws the Steam overlay on a bigger
/// ARGB plane: taking that one shows a black picture); the biggest of any kind if every plane has alpha. `crtc`: where
/// it shows, told at once: a compositor may take the plane away again a moment later.
static uint32_t find_plane(int fd, uint32_t *crtc) {
    drmModePlaneRes *pr = drmModeGetPlaneResources(fd);
    if (!pr) DIE("no plane resources");
    uint32_t best = 0; uint64_t area = 0;
    for (uint32_t i = 0; i < pr->count_planes; i++) {
        drmModePlane *p = drmModeGetPlane(fd, pr->planes[i]);
        if (p && p->fb_id) {
            drmModeFB2 *fb = drmModeGetFB2(fd, p->fb_id);
            uint64_t score = fb ? (uint64_t)fb->width * fb->height + ((fb->pixel_format & 0xff) == 'A' ? 0 : 1ull << 40) : 0;
            if (fb && score > area) { area = score; best = p->plane_id; *crtc = p->crtc_id; }
            if (fb) drmModeFreeFB2(fb);
        }
        if (p) drmModeFreePlane(p);
    }
    drmModeFreePlaneResources(pr);
    return best;
}

enum { SCALE_FIT, SCALE_FILL, SCALE_STRETCH };

// What every encoder of luch-kms is opened with, VA-API or CPU: no B-frames, one reference, an IDR only when asked
// (infinite GOP), CBR in a one-frame VBV, BT.709 limited range.
static void encoder_settings(AVCodecContext *c, int W, int H, int FPS, int KBPS) {
    c->width = W; c->height = H; c->time_base = (AVRational){1, 1000000}; c->framerate = (AVRational){FPS, 1};
    c->max_b_frames = 0; c->refs = 1; c->gop_size = INT16_MAX; c->keyint_min = INT16_MAX;
    c->flags |= AV_CODEC_FLAG_CLOSED_GOP | AV_CODEC_FLAG_LOW_DELAY; c->flags2 |= AV_CODEC_FLAG2_FAST;
    c->bit_rate = c->rc_max_rate = (int64_t)KBPS * 1000; c->rc_buffer_size = (int)((int64_t)KBPS * 1000 / FPS);
    c->color_range = AVCOL_RANGE_MPEG; c->colorspace = AVCOL_SPC_BT709; c->color_primaries = AVCOL_PRI_BT709; c->color_trc = AVCOL_TRC_BT709;
    c->compression_level = 7;
}

/// Whether the GPU at the render node `render` is NVIDIA's (its kernel driver nvidia-drm): the only one luch-kms tries
/// NVENC on. On a laptop whose screen is Intel's or AMD's, NVENC would wake the NVIDIA GPU and take the picture read back
/// from the other one.
static int render_is_nvidia(const char *render) {
    int fd = open(render, O_RDWR | O_CLOEXEC);
    if (fd < 0) return 0;
    drmVersionPtr v = drmGetVersion(fd);
    int nv = v && v->name && !strcmp(v->name, "nvidia-drm");
    if (v) drmFreeVersion(v);
    close(fd);
    return nv;
}

/// The NVENC encoder of a VA-API encoder's codec (h264_vaapi: h264_nvenc), NULL for none.
static const char *nvenc_name(const char *vaapi) {
    return !strcmp(vaapi, "h264_vaapi") ? "h264_nvenc" : !strcmp(vaapi, "hevc_vaapi") ? "hevc_nvenc"
         : !strcmp(vaapi, "av1_vaapi") ? "av1_nvenc" : NULL;
}

/// NVENC (`name`: h264_nvenc, hevc_nvenc, av1_nvenc) opened as luch-kms' other encoders are (encoder_settings), for
/// pictures in memory (YUV420P, read back from the GPU): FFmpeg loads NVIDIA's libraries when it opens, so an FFmpeg built
/// with NVENC opens it only on a computer with NVIDIA's driver and a GPU that encodes the codec. Its fastest preset,
/// tuned for the lowest latency, CBR, a packet for every picture at once, an IDR for a picture asked to be a keyframe.
/// 0, or -1 with the words in `why`.
static int open_nvenc(const char *name, int W, int H, int FPS, int KBPS, const char *profile, AVCodecContext **out,
                      char *why, size_t n) {
    const AVCodec *codec = avcodec_find_encoder_by_name(name);
    if (!codec) { snprintf(why, n, "%s not available (FFmpeg built without it)", name); return -1; }
    AVCodecContext *c = avcodec_alloc_context3(codec);
    encoder_settings(c, W, H, FPS, KBPS);
    c->pix_fmt = AV_PIX_FMT_YUV420P;
    AVDictionary *o = NULL;
    luch_nvenc_options(&o, profile);
    int r = avcodec_open2(c, codec, &o);
    // What this FFmpeg's NVENC does not know is left in `o` (cbr_padding before FFmpeg 7.1: CBR then pads a still
    // screen with filler bits).
    for (const AVDictionaryEntry *e = NULL; r >= 0 && (e = av_dict_get(o, "", e, AV_DICT_IGNORE_SUFFIX));)
        fprintf(stderr, "luch-kms: this FFmpeg's %s has no option %s\n", name, e->key);
    av_dict_free(&o);
    if (r < 0) {
        char err[128];
        av_strerror(r, err, sizeof err);
        snprintf(why, n, "%s: %s", name, err);
        avcodec_free_context(&c);
        return -1;
    }
    *out = c;
    return 0;
}

// The encoder: VA-API first, the GL passes render straight into its surfaces. Any step of it may fail (no VA driver,
// NVIDIA's decode-only one, an encoder that will not open): then, on NVIDIA's GPU (`nvidia`), NVENC where FFmpeg has it,
// and for H.264 then the CPU; for those two the converted planes are read back from the GPU (`*software`). `cpu` asks
// for the CPU at once (H.264: luchd's last rung, after the GPU's refused). AV1 and HEVC have no CPU fallback: luchd
// offers them only when it opened them, and steps down the ladder when they refuse here. -1 with the words in `why`
// when no encoder opens; `*codec_name` becomes the one that did.
static int open_encoder(const char *render, const char **codec_name, int cpu, int nvidia, int W, int H, int FPS, int KBPS,
                        const char *profile, AVCodecContext **out, AVBufferRef **out_pool, int *software, char *why,
                        size_t n) {
    int h264 = !strcmp(*codec_name, "h264_vaapi");
    AVBufferRef *drm_dev = NULL, *va_dev = NULL, *pool = NULL;
    AVCodecContext *c = NULL;
    int r = 0;
    const char *failed = NULL;
    char err[128];
    *software = 0;
    if (cpu && !h264) { snprintf(why, n, "%s is not encoded on the CPU", *codec_name); return -1; }
    if (cpu) {
        failed = "the CPU asked for";
    } else if ((r = av_hwdevice_ctx_create(&drm_dev, AV_HWDEVICE_TYPE_DRM, render, NULL, 0)) < 0 ||
               (r = av_hwdevice_ctx_create_derived(&va_dev, AV_HWDEVICE_TYPE_VAAPI, drm_dev, 0)) < 0) {
        failed = "vaapi device";
    } else {
        pool = av_hwframe_ctx_alloc(va_dev);
        AVHWFramesContext *pf = (void *)pool->data;
        pf->format = AV_PIX_FMT_VAAPI; pf->sw_format = AV_PIX_FMT_NV12; pf->width = W; pf->height = H; pf->initial_pool_size = 6;
        if ((r = av_hwframe_ctx_init(pool)) < 0) failed = "surface pool";
    }
    int missing = 0;
    if (!failed) {
        const AVCodec *codec = avcodec_find_encoder_by_name(*codec_name);
        if (!codec) {
            r = AVERROR_ENCODER_NOT_FOUND; failed = *codec_name; missing = 1;
        } else {
            c = avcodec_alloc_context3(codec);
            encoder_settings(c, W, H, FPS, KBPS);
            c->pix_fmt = AV_PIX_FMT_VAAPI; c->hw_frames_ctx = av_buffer_ref(pool);
            AVDictionary *o = NULL;
            av_dict_set(&o, "async_depth", "1", 0); av_dict_set(&o, "rc_mode", "VBR", 0);
            av_dict_set(&o, "idr_interval", "2147483647", 0); av_dict_set(&o, "sei", "0", 0);
            if (profile) av_dict_set(&o, "profile", profile, 0); // the profile a Miracast sink was promised
            r = avcodec_open2(c, codec, &o);
            av_dict_free(&o);
            if (r < 0) { avcodec_free_context(&c); failed = *codec_name; }
        }
    }
    if (failed) {
        av_buffer_unref(&pool); av_buffer_unref(&va_dev); av_buffer_unref(&drm_dev);
        av_strerror(r, err, sizeof err);
        char va_why[192], nv_why[192] = "";
        if (missing) snprintf(va_why, sizeof va_why, "%s not available (FFmpeg too old or built without it)", failed);
        else snprintf(va_why, sizeof va_why, "%s: %s", failed, cpu ? "-" : err);
        const char *nv = cpu || !nvidia ? NULL : nvenc_name(*codec_name);
        if (nv && open_nvenc(nv, W, H, FPS, KBPS, profile, &c, nv_why, sizeof nv_why) == 0) {
            fprintf(stderr, "luch-kms: %s; %s instead\n", va_why, nv);
            *codec_name = nv; *software = 1; *out = c; *out_pool = NULL;
            return 0;
        }
        if (!h264) { snprintf(why, n, "%s%s%s", va_why, nv_why[0] ? "; " : "", nv_why); return -1; }
        *software = 1;
        *codec_name = avcodec_find_encoder_by_name("libx264") ? "libx264" : "libopenh264";
        const AVCodec *codec = avcodec_find_encoder_by_name(*codec_name);
        if (!codec) {
            snprintf(why, n, "no GPU H.264 (%s%s%s), and this FFmpeg has neither libx264 nor libopenh264", va_why,
                     nv_why[0] ? "; " : "", nv_why);
            return -1;
        }
        if (cpu) fprintf(stderr, "luch-kms: H.264 on the CPU (%s), as asked\n", *codec_name);
        else fprintf(stderr, "luch-kms: %s%s%s; H.264 on the CPU (%s) instead\n", va_why, nv_why[0] ? "; " : "", nv_why,
                     *codec_name);
        c = avcodec_alloc_context3(codec);
        encoder_settings(c, W, H, FPS, KBPS);
        c->pix_fmt = AV_PIX_FMT_YUV420P;
        AVDictionary *o = NULL;
        if (!strcmp(*codec_name, "libx264")) {
            av_dict_set(&o, "preset", "ultrafast", 0);
            av_dict_set(&o, "tune", "zerolatency", 0);
            av_dict_set(&o, "x264-params", "repeat-headers=1:scenecut=0", 0);
        }
        if (profile) av_dict_set(&o, "profile", profile, 0);
        r = avcodec_open2(c, codec, &o);
        av_dict_free(&o);
        if (r < 0) {
            av_strerror(r, err, sizeof err);
            avcodec_free_context(&c);
            snprintf(why, n, "%s: %s", *codec_name, err);
            return -1;
        }
    }
    *out = c; *out_pool = pool;
    return 0;
}

static int write_packet(const AVPacket *pkt, uint64_t cap) {
    uint8_t h[13]; uint32_t len = pkt->size;
    for (int i = 0; i < 4; i++) h[i] = len >> (24 - 8 * i);
    h[4] = (pkt->flags & AV_PKT_FLAG_KEY) ? 1 : 0;
    for (int i = 0; i < 8; i++) h[5 + i] = cap >> (56 - 8 * i);
    return fwrite(h, 1, 13, stdout) == 13 && fwrite(pkt->data, 1, len, stdout) == len && !fflush(stdout);
}

// The planar readback has independent strides. Pack only visible pixels and reuse the payload.
static void raw_packet(AVPacket *pkt, const AVFrame *f) {
    const int w = f->width, h = f->height;
    if (!pkt->data) {
        int len = av_image_get_buffer_size(AV_PIX_FMT_NV12, w, h, 1);
        ck(len, "NV12 size");
        ck(av_new_packet(pkt, len), "NV12 buffer");
        pkt->flags = AV_PKT_FLAG_KEY;
    }
    uint8_t *dst = pkt->data;
    for (int y = 0; y < h; y++) {
        memcpy(dst, f->data[0] + (size_t)y * f->linesize[0], w);
        dst += w;
    }
    for (int y = 0; y < h / 2; y++) for (int x = 0; x < w / 2; x++) {
        *dst++ = f->data[1][(size_t)y * f->linesize[1] + x];
        *dst++ = f->data[2][(size_t)y * f->linesize[2] + x];
    }
}

int luch_kms_main(int argc, char **argv) {
    const char *card_path = getenv("LUCH_KMS_CARD");
    const char *render_env = getenv("LUCH_KMS_RENDER");
    int W = 1920, H = 1080, FPS = 60, KBPS = 20000, bench = 0, keepalive_ms = 0, max_fps = 0;
    const char *codec_name = "h264_vaapi", *profile = NULL;
    int cpu = 0;
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--bench")) bench = 1;
        else if (!strcmp(argv[i], "--size") && i + 1 < argc) sscanf(argv[++i], "%dx%d", &W, &H);
        else if (!strcmp(argv[i], "--kbps") && i + 1 < argc) KBPS = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--fps") && i + 1 < argc) FPS = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--keepalive-ms") && i + 1 < argc) keepalive_ms = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--max-fps") && i + 1 < argc) max_fps = atoi(argv[++i]);
        else if (!strcmp(argv[i], "--profile") && i + 1 < argc) profile = argv[++i];
        else if (!strcmp(argv[i], "--encode") && i + 1 < argc) cpu = !strcmp(argv[++i], "cpu");
        else if (!strcmp(argv[i], "--codec") && i + 1 < argc) {
            i++;
            codec_name = !strcmp(argv[i], "raw-nv12") ? "raw-nv12" :
                         !strcmp(argv[i], "hevc") ? "hevc_vaapi" : !strcmp(argv[i], "av1") ? "av1_vaapi" : "h264_vaapi";
        }
    }
    const int raw = !strcmp(codec_name, "raw-nv12");
    if (raw && (W <= 0 || H <= 0 || (W | H) & 1 || FPS <= 0 || av_image_check_size(W, H, 0, NULL) < 0))
        DIE("raw-nv12 requires positive even dimensions and a positive frame rate");
    prctl(PR_SET_PDEATHSIG, SIGTERM); // die with luchd
    const char *scale_env = getenv("LUCH_ASPECT");
    int scale_mode = !scale_env ? SCALE_FIT : !strcmp(scale_env, "fill") ? SCALE_FILL : !strcmp(scale_env, "stretch") ? SCALE_STRETCH : SCALE_FIT;

    // The card driving a display: LUCH_KMS_CARD, or the first /dev/dri/cardN with an active plane; a firmware
    // framebuffer's (simpledrm's boot console) only where no GPU has a card.
    int card = -1; uint32_t plane = 0, crtc = 0; char probe[32];
    const int pass_firmware = !card_path && luch_gpu_card_exists();
    for (int n = 0; n < 8 && !plane; n++) {
        if (card_path && n) break;
        snprintf(probe, sizeof probe, "/dev/dri/card%d", n);
        const char *path = card_path ? card_path : probe;
        if (card >= 0) close(card);
        if ((card = open(path, O_RDWR | O_CLOEXEC)) < 0) continue;
        if (pass_firmware && luch_card_is_firmware(card)) continue;
        drmSetClientCap(card, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1);
        drmSetClientCap(card, DRM_CLIENT_CAP_ATOMIC, 1);
        drmModePlaneRes *pr = drmModeGetPlaneResources(card);
        if (pr) { drmModeFreePlaneResources(pr); plane = find_plane(card, &crtc); }
    }
    // No plane shows a framebuffer: every display is off (asleep, or the lid closed). luchd knows these words. Or NVIDIA's
    // driver has no modesetting, said so.
    if (!plane) say_no_screen();
    // Without CAP_SYS_ADMIN the kernel gives the framebuffer's size but no handle to its buffer: nothing to read.
    {
        drmModePlane *pl = drmModeGetPlane(card, plane);
        drmModeFB2 *fb = pl ? drmModeGetFB2(card, pl->fb_id) : NULL;
        int readable = fb && fb->handles[0];
        if (fb) {
            for (int i = 0; i < 4; i++) if (fb->handles[i] && (i == 0 || fb->handles[i] != fb->handles[0])) {
                struct drm_gem_close gc = { .handle = fb->handles[i] }; drmIoctl(card, DRM_IOCTL_GEM_CLOSE, &gc);
            }
            drmModeFreeFB2(fb);
        }
        if (pl) drmModeFreePlane(pl);
        if (!readable) {
            char self[256] = "luch-kms"; ssize_t n = readlink("/proc/self/exe", self, sizeof self - 1);
            if (n > 0) self[n] = 0;
            // Only a copy root owns may carry the capability: the owner of a file can rewrite it in place and keep it.
            struct stat st;
            if (stat(self, &st) == 0 && st.st_uid != 0)
                DIE("cannot read the screen without CAP_SYS_ADMIN, which only a copy root owns may have (%s is not "
                    "root's): run Luch's install again with the password, or \"Allow the fast mode again\" in its menu", self);
            DIE("cannot read the screen without CAP_SYS_ADMIN: sudo setcap cap_sys_admin+ep %s", self);
        }
    }

    // Encode on the GPU that owns the KMS card unless the user overrides it. This also selects the
    // matching EGL device below, so the scanout DMA-BUFs can be imported into its context.
    char render_buf[64];
    const char *render = render_env;
    if (!render) {
        drmDevicePtr dev = NULL;
        if (drmGetDevice2(card, 0, &dev) == 0 && dev && (dev->available_nodes & (1 << DRM_NODE_RENDER)) &&
            dev->nodes[DRM_NODE_RENDER]) {
            snprintf(render_buf, sizeof render_buf, "%s", dev->nodes[DRM_NODE_RENDER]);
            render = render_buf;
        } else {
            render = "/dev/dri/renderD128";
        }
        if (dev) drmFreeDevice(&dev);
    }
    fprintf(stderr, "luch-kms: render node %s\n", render);

    PlaneProps cpp = {0};
    uint32_t cursor_plane = find_cursor(card, crtc, &cpp);
    if (!cursor_plane) fprintf(stderr, "luch-kms: no cursor plane; the cursor will be missing unless the compositor draws it\n");

    int turns = upright_turns(card, plane, crtc);

    EGLDisplay egl = egl_init(render);
    GLuint progs[2];
    programs(progs);
    for (int i = 0; i < 2; i++) {
        glUseProgram(progs[i]);
        for (int l = 0; l < max_layers; l++) {
            char name[16];
            snprintf(name, sizeof name, "l%d", l);
            glUniform1i(glGetUniformLocation(progs[i], name), l);
        }
        glUniform1i(glGetUniformLocation(progs[i], "cur"), max_layers);
        glUniform1i(glGetUniformLocation(progs[i], "rot"), turns);
    }

    AVBufferRef *pool = NULL;
    AVCodecContext *c = NULL;
    int software = 0;
    char refused[384];
    if (raw) {
        software = 1; // Read back the converted planes without opening an encoder.
        fprintf(stderr, "luch-kms: plane %u -> %dx%d raw NV12\n", plane, W, H);
    } else {
        if (open_encoder(render, &codec_name, cpu, render_is_nvidia(render), W, H, FPS, KBPS, profile, &c, &pool, &software,
                         refused, sizeof refused) < 0)
            die_encoder("%s", refused);
        fprintf(stderr, "luch-kms: plane %u -> %dx%d %s %d kbps, scale %s, turned %d deg (EGL convert, %s encode)\n", plane, W, H,
                codec_name, KBPS, scale_mode == SCALE_FILL ? "fill" : scale_mode == SCALE_STRETCH ? "stretch" : "fit", turns * 90,
                !software ? "VA" : strstr(codec_name, "_nvenc") ? "NVENC" : "CPU");
    }

    // The screen: the CRTC of the plane found above, and every plane that can show on it.
    Plane planes[MAX_PLANES];
    int rotated = 0, n_planes = screen_planes(card, crtc, planes, &rotated);
    int screen_w = 0, screen_h = 0;
    read_mode(card, crtc, &screen_w, &screen_h);
    // A display that turns a plane itself (a Steam Deck's) would need the same turning here for each plane: there, the
    // one plane as before.
    int compose = !rotated && n_planes > 0 && screen_w > 0;

    AVPacket *pkt = av_packet_alloc();
    if (!pkt) DIE("cannot allocate output packet");
    Layer layers[MAX_LAYERS], last_layers[MAX_LAYERS];
    memset(layers, 0, sizeof layers); memset(last_layers, 0, sizeof last_layers);
    uint32_t fbs[MAX_PLANES] = {0}, read_fbs[MAX_PLANES] = {0};
    int count = 0, last_count = -1;
    int64_t read_at = 0;
    Cursor last_cur = {0};
    int force_idr = 0, frames = 0, dry = 0;
    long given = 0;
    // LUCH_ENCODER=fail-after:N: the encoder breaks after N pictures, for a test of luchd's ladder mid-show.
    const char *fail_env = getenv("LUCH_ENCODER");
    long fail_after = fail_env && !strncmp(fail_env, "fail-after:", 11) ? atol(fail_env + 11) : 0;
    double s_grab = 0, s_conv = 0, s_enc = 0;
    int64_t stat_t = mono_us();
    // The last frame again while the screen is still: at fps/2, or as asked (a Miracast sink wants every frame).
    // At most max_fps pictures a second on a faster screen (a sink buffers frames, so more is only delay).
    LuchPace pace = {
        .keepalive_us = keepalive_ms > 0 ? keepalive_ms * 1000LL : 2000000 / FPS,
        .slot_us = max_fps > 0 ? 1000000 / max_fps : 0,
    };
    // How long the screen has shown buffers of which none imports. A driver that takes none of them would otherwise
    // leave the receiver with no picture and luchd with no reason.
    Unread unread = {0};

    for (;;) {
        // Control: 'k' = IDR, EOF = quit. The 1 ms poll is also the flip-detection tick.
        struct pollfd pfd = { .fd = bench ? -1 : 0, .events = POLLIN };
        if (poll(&pfd, 1, 1) > 0) {
            char cmd[16];
            ssize_t n = read(0, cmd, sizeof cmd);
            if (n <= 0) break;
            if (memchr(cmd, 'k', n)) force_idr = 1;
        }
        int64_t t0 = mono_us();
        if (compose) {
            plane_buffers(card, crtc, planes, n_planes, fbs);
            // A window moved on its plane may keep its buffer: read the rectangles now and then too.
            if (memcmp(fbs, read_fbs, sizeof fbs) != 0 || t0 - read_at >= 8000) {
                read_mode(card, crtc, &screen_w, &screen_h); // the resolution may change during a show
                memset(layers, 0, sizeof layers);
                count = read_layers(card, crtc, planes, n_planes, fbs, layers);
                if (count > max_layers) count = max_layers; // the bottom ones: the screen itself first
                memcpy(read_fbs, fbs, sizeof fbs); read_at = t0;
            }
        } else {
            drmModePlane *p = drmModeGetPlane(card, plane);
            memset(layers, 0, sizeof layers);
            count = p && p->fb_id ? 1 : 0;
            if (count) layers[0].fb = p->fb_id;
            drmModeFreePlane(p);
        }
        // A moving hardware cursor flips no plane, so it counts as a change too.
        Cursor cur = cursor_plane ? read_cursor(card, &cpp) : (Cursor){0};
        int changed = memcmp(&cur, &last_cur, sizeof cur) != 0 || memcmp(layers, last_layers, sizeof layers) != 0;
        if (!count) unread_step(&unread, t0, 0, 0); // the screen is off: nothing failed to import
        if (!count || !luch_kms_pace(&pace, t0, changed, force_idr)) continue;
        memcpy(last_layers, layers, sizeof layers); last_cur = cur;
        // The picture is the screen; with one plane, its buffer.
        int sw = screen_w, sh = screen_h, shown = 0;
        Source *sources[MAX_LAYERS];
        float dst[4 * MAX_LAYERS], area[4 * MAX_LAYERS], how[2 * MAX_LAYERS];
        for (int i = 0; i < count; i++) {
            int w = 0, h = 0;
            Source *s = source_for(&plane_cache[layers[i].plane], egl, card, layers[i].fb, &w, &h);
            if (!s) continue;
            const Layer *l = &layers[i];
            float where[4] = {0.0f, 0.0f, 1.0f, 1.0f}, part[4] = {0.0f, 0.0f, 1.0f, 1.0f};
            float opacity = 1.0f, mode = 0.0f;
            if (compose) {
                where[0] = (float)l->x / sw; where[1] = (float)l->y / sh;
                where[2] = (float)l->w / sw; where[3] = (float)l->h / sh;
                part[0] = l->sx / 65536.0f / w; part[1] = l->sy / 65536.0f / h;
                part[2] = l->sw / 65536.0f / w; part[3] = l->sh / 65536.0f / h;
                opacity = l->alpha / 65535.0f; mode = l->mode;
            } else {
                sw = w; sh = h;
            }
            memcpy(&dst[4 * shown], where, sizeof where);
            memcpy(&area[4 * shown], part, sizeof part);
            how[2 * shown] = opacity; how[2 * shown + 1] = mode;
            sources[shown++] = s;
        }
        if (!shown) {
            if (unread_step(&unread, t0, 1, 0))
                DIE("cannot read the screen's picture: %s (EGL %s %s, GL_RENDERER %s)",
                    import_why[0] ? import_why : "its buffers do not import", eglQueryString(egl, EGL_VENDOR),
                    eglQueryString(egl, EGL_VERSION), (const char *)glGetString(GL_RENDERER));
            continue;
        }
        unread_step(&unread, t0, 1, 1);
        if (shown != last_count) {
            fprintf(stderr, "luch-kms: %d plane(s) on the screen\n", shown);
            last_count = shown;
        }
        int cw = 0, ch = 0;
        Source *cs = cur.fb ? source_for(&cursor_cache, egl, card, cur.fb, &cw, &ch) : NULL;

        AVFrame *f = av_frame_alloc();
        Target *t;
        if (software) {
            f->format = AV_PIX_FMT_YUV420P; f->width = W; f->height = H;
            ck(av_frame_get_buffer(f, 0), "software frame");
            t = software_target(egl, W, H);
        } else {
            ck_encoder(av_hwframe_get_buffer(pool, f, 0), "surface");
            t = target_for(egl, f, W, H);
        }
        int64_t t1 = mono_us();

        for (int i = 0; i < shown; i++) {
            glActiveTexture(GL_TEXTURE0 + i); glBindTexture(GL_TEXTURE_EXTERNAL_OES, sources[i]->tex);
        }
        if (cs) { glActiveTexture(GL_TEXTURE0 + max_layers); glBindTexture(GL_TEXTURE_EXTERNAL_OES, cs->tex); }
        // Cursor rectangle on the picture, in 0..1; CRTC_W/H is the plane size (the cursor buffer is cropped to it).
        float rect[4] = { (float)cur.x / sw, (float)cur.y / sh, (float)(cur.w ? cur.w : cw) / sw, (float)(cur.h ? cur.h : ch) / sh };
        for (int i = 0; i < 2; i++) {
            glUseProgram(progs[i]);
            glUniform1i(glGetUniformLocation(progs[i], "layers"), shown);
            glUniform4fv(glGetUniformLocation(progs[i], "dst[0]"), shown, dst);
            glUniform4fv(glGetUniformLocation(progs[i], "area[0]"), shown, area);
            glUniform2fv(glGetUniformLocation(progs[i], "how[0]"), shown, how);
            glUniform1i(glGetUniformLocation(progs[i], "has_cur"), cs != NULL);
            glUniform4fv(glGetUniformLocation(progs[i], "crect"), 1, rect);
        }
        // Scale the source into the encoded frame. LUCH_ASPECT: "fit" (default) keeps the aspect ratio and adds black bars
        // (a 21:9 screen on a 16:9 receiver); "fill" keeps it and crops the overflow; "stretch" fills the frame, distorted.
        // Even offsets and sizes keep the chroma plane aligned. A picture on its side is as wide as the buffer is tall.
        int pw = turns & 1 ? sh : sw, ph = turns & 1 ? sw : sh;
        float fit = scale_mode == SCALE_FILL ? fmaxf((float)W / pw, (float)H / ph) : fminf((float)W / pw, (float)H / ph);
        int dw = scale_mode == SCALE_STRETCH ? W : (int)(pw * fit + 0.5f) & ~1;
        int dh = scale_mode == SCALE_STRETCH ? H : (int)(ph * fit + 0.5f) & ~1;
        if (scale_mode == SCALE_FIT) { if (dw > W) dw = W; if (dh > H) dh = H; }
        int ox = ((W - dw) / 2) & ~1, oy = ((H - dh) / 2) & ~1;
        double ratio = fmax((double)pw / dw, (double)ph / dh);
        int taps = ratio <= 1.2 ? 1 : ratio <= 2.4 ? 2 : 3;
        for (int i = 0; i < 2; i++) { glUseProgram(progs[i]); glUniform1i(glGetUniformLocation(progs[i], "taps"), taps); }
        int geo[4] = { ox, oy, dw, dh };
        if (memcmp(t->geo, geo, sizeof geo) != 0) { // bars are black (limited range: Y 16, U and V 128); redraw them only on a change
            glBindFramebuffer(GL_FRAMEBUFFER, t->fbo[0]); glClearColor(16.0f / 255, 0, 0, 1); glClear(GL_COLOR_BUFFER_BIT);
            glBindFramebuffer(GL_FRAMEBUFFER, t->fbo[1]); glClearColor(128.0f / 255, 128.0f / 255, 0, 1); glClear(GL_COLOR_BUFFER_BIT);
            memcpy(t->geo, geo, sizeof geo);
        }
        glBindFramebuffer(GL_FRAMEBUFFER, t->fbo[0]); glViewport(ox, oy, dw, dh);
        glUseProgram(progs[0]); glDrawArrays(GL_TRIANGLES, 0, 3);
        glBindFramebuffer(GL_FRAMEBUFFER, t->fbo[1]); glViewport(ox / 2, oy / 2, dw / 2, dh / 2);
        glUseProgram(progs[1]); glDrawArrays(GL_TRIANGLES, 0, 3);
        glFinish(); // ponytail: CPU wait for the GPU; an EGL native fence would let VA wait on the GPU instead
        if (software) read_software_frame(t, f, W, H);
        int64_t t2 = mono_us();

        if (raw) {
            raw_packet(pkt, f);
            av_frame_free(&f);
            if (!bench && !write_packet(pkt, t0)) return 0;
        } else {
            f->pts = t0;
            if (force_idr) { f->pict_type = AV_PICTURE_TYPE_I; f->flags |= AV_FRAME_FLAG_KEY; force_idr = 0; }
            ck_encoder(avcodec_send_frame(c, f), "send_frame");
            av_frame_free(&f);
            int got = 0, r;
            while ((r = avcodec_receive_packet(c, pkt)) == 0) {
                got = 1;
                if ((pkt->flags & AV_PKT_FLAG_KEY) && !strcmp(codec_name, "hevc_vaapi") && av_packet_make_writable(pkt) >= 0)
                    hevc_fix_pps(pkt->data, pkt->size);
                if (!bench && !write_packet(pkt, t0)) return 0;
                av_packet_unref(pkt);
            }
            if (r != AVERROR(EAGAIN)) ck_encoder(r, "receive_packet");
            const char *broke = luch_kms_broke(&dry, got, ++given, fail_after);
            if (broke) die_encoder("%s", broke);
        }
        int64_t t3 = mono_us();
        luch_kms_paced(&pace, t0, t3);
        frames++; s_grab += (t1 - t0) / 1e3; s_conv += (t2 - t1) / 1e3; s_enc += (t3 - t2) / 1e3;
        if (t3 - stat_t >= 1000000) {
            fprintf(stderr, "luch-kms: %d fps | grab %.2f ms, convert %.2f ms, encode %.2f ms, total %.2f ms (src %dx%d)\n",
                    frames, s_grab / frames, s_conv / frames, s_enc / frames, (s_grab + s_conv + s_enc) / frames, sw, sh);
            frames = 0; s_grab = s_conv = s_enc = 0; stat_t = t3;
        }
    }
    return 0;
}

// Whether the encoder for `codec` opens on `render` as it would for a show (at a small size): 0, or 1 with the words
// of its refusal in `why`. luch-kms' tests call it; the grabber does the same through open_encoder.
int luch_kms_encoder_refusal(const char *render, const char *codec, int cpu, char *why, size_t n) {
    AVCodecContext *c = NULL; AVBufferRef *pool = NULL; int software = 0;
    if (open_encoder(render, &codec, cpu, render_is_nvidia(render), 256, 144, 60, 1000, NULL, &c, &pool, &software, why,
                     n) < 0)
        return 1;
    avcodec_free_context(&c); av_buffer_unref(&pool);
    return 0;
}

// ---------- for the tests ----------

// The attributes egl_import gives eglCreateImage (EGL_NONE last) in `out` (room for `cap`, at least 64); returns
// how many.
int luch_kms_import_attrs(int fd, uint32_t fourcc, int w, int h, uint64_t mod, int nplanes, const uint32_t *offsets,
                          const uint32_t *pitches, intptr_t *out, int cap) {
    EGLAttrib a[64];
    int n = import_attrs(a, fd, fourcc, w, h, mod, nplanes, offsets, pitches);
    for (int i = 0; i < n && i < cap; i++) out[i] = (intptr_t)a[i];
    return n;
}

// Whether `driver` is a firmware framebuffer's (cards.h).
int luch_kms_firmware_fb(const char *driver) { return luch_firmware_fb(driver); }

// Whether this FFmpeg has the encoder `name`.
int luch_kms_has_encoder(const char *name) { return avcodec_find_encoder_by_name(name) != NULL; }

uint64_t luch_kms_fb_modifier(uint32_t flags, uint64_t modifier) { return fb_modifier(flags, modifier); }
int luch_kms_read_format(int channels, int impl_format, int impl_type, int *bpp) {
    return read_format(channels, impl_format, impl_type, bpp);
}
int luch_kms_modifier_verdict(uint64_t mod, const uint64_t *listed, int n) { return modifier_verdict(mod, listed, n); }
void luch_kms_no_screen_words(int nvidia, const char *modeset, int nvidia_connected, int other_connected, char *out,
                              size_t n) {
    no_screen_words(nvidia, modeset, nvidia_connected, other_connected, out, n);
}
// The tick (index) at which luch-kms gives up on buffers that do not import, of `n` ticks at times `t` (us), with a
// buffer on the screen or not, a picture shown or not; -1 if it does not.
int luch_kms_unread_gives_up(const int64_t *t, const int *on_screen, const int *shown, int n) {
    Unread u = {0};
    for (int i = 0; i < n; i++) if (unread_step(&u, t[i], on_screen[i], shown[i])) return i;
    return -1;
}
// luch_kms_encoder_refusal with the screen on NVIDIA's GPU (`nvidia`) or another's, whatever `render` is.
int luch_kms_encoder_refusal_as(const char *render, const char *codec, int cpu, int nvidia, char *why, size_t n) {
    AVCodecContext *c = NULL; AVBufferRef *pool = NULL; int software = 0;
    if (open_encoder(render, &codec, cpu, nvidia, 256, 144, 60, 1000, NULL, &c, &pool, &software, why, n) < 0) return 1;
    avcodec_free_context(&c); av_buffer_unref(&pool);
    return 0;
}

// The fragment shader luch-kms builds for `n` layers: the Y one, or the UV one with `uv`. malloc'ed. For the tests.
char *luch_kms_frag_source(int uv, int n) { return frag_source(uv ? FRAG_UV : FRAG_Y, n); }

// Whether the programs for `n` layers build on the default EGL display (Mesa's surfaceless one, llvmpipe without a
// GPU): 0, 1 with the compiler's or linker's words in `why`, or -1 with no EGL/GLES 3 context to build them in. For
// the tests; the grabber builds them through programs().
int luch_kms_shaders_refusal(int n, char *why, size_t len) {
    snprintf(why, len, "no EGL");
    EGLDisplay d = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, NULL);
    if (d == EGL_NO_DISPLAY || !eglInitialize(d, NULL, NULL) || !eglBindAPI(EGL_OPENGL_ES_API)) return -1;
    const EGLint ctx_attr[] = { EGL_CONTEXT_MAJOR_VERSION, 3, EGL_NONE };
    EGLContext ctx = eglCreateContext(d, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, ctx_attr);
    if (ctx == EGL_NO_CONTEXT || !eglMakeCurrent(d, EGL_NO_SURFACE, EGL_NO_SURFACE, ctx)) { eglTerminate(d); return -1; }
    int r = 0;
    for (int uv = 0; uv < 2 && !r; uv++) {
        char *src = luch_kms_frag_source(uv, n);
        GLuint p = program(src, why, len);
        free(src);
        if (p) glDeleteProgram(p); else r = 1;
    }
    if (!r) snprintf(why, len, "%s", (const char *)glGetString(GL_RENDERER));
    eglMakeCurrent(d, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
    eglDestroyContext(d, ctx);
    eglTerminate(d);
    return r;
}
