#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

#include <xf86drm.h>
#include <drm_fourcc.h>
#include <gbm.h>
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>

#include "ext-image-capture-source-v1-client-protocol.h"
#include "ext-image-copy-capture-v1-client-protocol.h"
#include "linux-dmabuf-v1-client-protocol.h"

/* ── Shared Helpers ────────────────────────────────────────────────────────── */

typedef void (*aero_frame_cb)(const uint8_t *bgrx_32x18, void *ctx);

#define MAX_DMABUF_MODS 64
#define MAX_OUTPUTS 16

static int64_t now_ms_monotonic(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000LL + (ts.tv_nsec / 1000000LL);
}

static int stop_requested(int stop_fd) {
    if (stop_fd < 0) return 0;
    struct pollfd p = { .fd = stop_fd, .events = POLLIN, .revents = 0 };
    return poll(&p, 1, 0) > 0 && (p.revents & POLLIN);
}

static int wl_pump_once(struct wl_display *dpy, int stop_fd, int timeout_ms) {
    while (wl_display_prepare_read(dpy) != 0) {
        if (wl_display_dispatch_pending(dpy) < 0) return -1;
    }
    if (wl_display_flush(dpy) < 0 && errno != EAGAIN) {
        wl_display_cancel_read(dpy);
        return -1;
    }

    struct pollfd pfds[2] = {
        { .fd = wl_display_get_fd(dpy), .events = POLLIN, .revents = 0 },
        { .fd = stop_fd, .events = POLLIN, .revents = 0 },
    };
    nfds_t nfds = (stop_fd >= 0) ? 2 : 1;
    int ret = poll(pfds, nfds, timeout_ms);
    if (ret < 0) {
        wl_display_cancel_read(dpy);
        if (errno == EINTR) return 1;
        return -1;
    }
    if (stop_fd >= 0 && (pfds[1].revents & POLLIN)) {
        wl_display_cancel_read(dpy);
        return 0;
    }
    if (pfds[0].revents & (POLLERR | POLLHUP | POLLNVAL)) {
        wl_display_cancel_read(dpy);
        return -1;
    }
    if (pfds[0].revents & POLLIN) {
        if (wl_display_read_events(dpy) < 0) return -1;
    } else {
        wl_display_cancel_read(dpy);
    }
    if (wl_display_dispatch_pending(dpy) < 0) return -1;
    return 1;
}

static int egl_has_ext(EGLDisplay dpy, const char *name) {
    const char *exts = eglQueryString(dpy, EGL_EXTENSIONS);
    if (!exts || !name) return 0;
    size_t n = strlen(name);
    const char *p = exts;
    while ((p = strstr(p, name)) != NULL) {
        int left_ok = (p == exts || p[-1] == ' ');
        int right_ok = (p[n] == '\0' || p[n] == ' ');
        if (left_ok && right_ok) return 1;
        p += n;
    }
    return 0;
}

static int gl_has_ext(const char *name) {
    const char *exts = (const char *)glGetString(GL_EXTENSIONS);
    if (!exts || !name) return 0;
    size_t n = strlen(name);
    const char *p = exts;
    while ((p = strstr(p, name)) != NULL) {
        int left_ok = (p == exts || p[-1] == ' ');
        int right_ok = (p[n] == '\0' || p[n] == ' ');
        if (left_ok && right_ok) return 1;
        p += n;
    }
    return 0;
}

static int fmt_priority(uint32_t fmt) {
    if (fmt == DRM_FORMAT_XRGB8888) return 4;
    if (fmt == DRM_FORMAT_ARGB8888) return 3;
    if (fmt == DRM_FORMAT_XBGR8888) return 2;
    if (fmt == DRM_FORMAT_ABGR8888) return 1;
    return 0;
}

static int is_xbgr_fmt(uint32_t fmt) {
    return fmt == DRM_FORMAT_XBGR8888 || fmt == DRM_FORMAT_ABGR8888;
}

struct output_entry {
    struct wl_output *proxy;
    uint32_t global_name;
    char name[64];
};

struct cap_state {
    struct wl_shm *shm;
    struct zwp_linux_dmabuf_v1 *dmabuf;
    struct output_entry outputs[MAX_OUTPUTS];
    int output_count;
    struct wl_output *output;
    char selected_output_name[64];
    struct ext_output_image_capture_source_manager_v1 *src_mgr;
    struct ext_image_copy_capture_manager_v1 *cap_mgr;

    uint32_t width;
    uint32_t height;
    uint32_t shm_format;
    int has_valid_format;
    int constraints_done;
    int session_stopped;
    int buf_needs_full_damage;

    /* DMA-BUF session constraints */
    dev_t dmabuf_dev;
    int has_dmabuf_dev;
    uint32_t dmabuf_format;
    uint64_t dmabuf_mods[MAX_DMABUF_MODS];
    int dmabuf_mod_count;
    int has_dmabuf_fmt;

    /* Async params creation state */
    int params_done;
    struct wl_buffer *params_buf;

    /* Frame tracking */
    int frame_done;
    int frame_ok;
    uint32_t fail_reason;
    int64_t damage_area;
    int saw_damage_event;
    int skipped_tiny;
    int active_frames_left;
    int has_prev_sample;
    uint8_t prev_sample[32 * 18 * 4];

    /* Reusable GPU DMA-BUF + EGL/GLES2 2-pass (128x72 -> 32x18) downscale pipeline */
    int use_dmabuf;
    int dmabuf_failed;
    int drm_fd;
    struct gbm_device *gbm;
    struct gbm_bo *bo;
    int dmabuf_fds[4];
    int num_planes;
    struct wl_buffer *dmabuf_wl_buf;
    uint32_t dma_w;
    uint32_t dma_h;
    uint32_t dma_fmt;
    EGLDisplay egl_dpy;
    EGLContext egl_ctx;
    EGLImageKHR egl_img;
    GLuint src_tex;
    GLuint mid_tex;
    GLuint fbo_mid;
    GLuint fbo_tex;
    GLuint fbo;
    GLuint gl_prog;
    GLint u_step_loc;
    GLint u_swizzle_loc;
    int gl_ready;
    PFNEGLCREATEIMAGEKHRPROC p_eglCreateImageKHR;
    PFNEGLDESTROYIMAGEKHRPROC p_eglDestroyImageKHR;
    PFNGLEGLIMAGETARGETTEXTURE2DOESPROC p_glEGLImageTargetTexture2DOES;

    /* Reusable memfd wl_shm fallback buffer */
    int memfd;
    void *mapped;
    size_t map_size;
    uint32_t buf_w;
    uint32_t buf_h;
    uint32_t buf_fmt;
    struct wl_shm_pool *pool;
    struct wl_buffer *buffer;
};

/* ── wl_output listener (captures output name when v4 is supported) ────────── */

static void out_geometry(void *d, struct wl_output *o, int32_t x, int32_t y, int32_t pw,
                         int32_t ph, int32_t subp, const char *make, const char *model, int32_t tr) {
    (void)d; (void)o; (void)x; (void)y; (void)pw; (void)ph; (void)subp; (void)make; (void)model; (void)tr;
}
static void out_mode(void *d, struct wl_output *o, uint32_t flags, int32_t w, int32_t h, int32_t r) {
    (void)d; (void)o; (void)flags; (void)w; (void)h; (void)r;
}
static void out_done(void *d, struct wl_output *o) { (void)d; (void)o; }
static void out_scale(void *d, struct wl_output *o, int32_t f) { (void)d; (void)o; (void)f; }
static void out_name(void *d, struct wl_output *o, const char *name) {
    (void)o;
    struct output_entry *e = d;
    if (name) {
        strncpy(e->name, name, sizeof(e->name) - 1);
        e->name[sizeof(e->name) - 1] = '\0';
    }
}
static void out_desc(void *d, struct wl_output *o, const char *desc) { (void)d; (void)o; (void)desc; }

static const struct wl_output_listener output_listener = {
    .geometry = out_geometry,
    .mode = out_mode,
    .done = out_done,
    .scale = out_scale,
    .name = out_name,
    .description = out_desc,
};

/* ── EGL/GLES2 2-pass exact stratified 4x4 bilinear downscaler ────────────── */

static GLuint compile_shader(GLenum type, const char *src) {
    GLuint sh = glCreateShader(type);
    if (!sh) return 0;
    glShaderSource(sh, 1, &src, NULL);
    glCompileShader(sh);
    GLint ok = 0;
    glGetShaderiv(sh, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        glDeleteShader(sh);
        return 0;
    }
    return sh;
}

static int init_gl_downscale(struct cap_state *st) {
    if (st->gl_ready) return 0;

    static const char *vs_src =
        "attribute vec2 a_pos;\n"
        "varying vec2 v_uv;\n"
        "void main() {\n"
        "  v_uv = a_pos * 0.5 + 0.5;\n"
        "  gl_Position = vec4(a_pos, 0.0, 1.0);\n"
        "}\n";
    static const char *fs_src =
        "precision mediump float;\n"
        "varying vec2 v_uv;\n"
        "uniform sampler2D u_tex;\n"
        "uniform vec2 u_step;\n"
        "uniform float u_swizzle;\n"
        "void main() {\n"
        "  vec4 acc = vec4(0.0);\n"
        "  for (int y = 0; y < 4; y++) {\n"
        "    float dy = (float(y) - 1.5) * u_step.y;\n"
        "    for (int x = 0; x < 4; x++) {\n"
        "      float dx = (float(x) - 1.5) * u_step.x;\n"
        "      acc += texture2D(u_tex, v_uv + vec2(dx, dy));\n"
        "    }\n"
        "  }\n"
        "  vec4 c = acc * (1.0 / 16.0);\n"
        "  gl_FragColor = (u_swizzle > 0.5) ? vec4(c.b, c.g, c.r, 1.0) : vec4(c.rgb, 1.0);\n"
        "}\n";

    GLuint vs = compile_shader(GL_VERTEX_SHADER, vs_src);
    GLuint fs = compile_shader(GL_FRAGMENT_SHADER, fs_src);
    if (!vs || !fs) {
        if (vs) glDeleteShader(vs);
        if (fs) glDeleteShader(fs);
        return -1;
    }

    GLuint prog = glCreateProgram();
    glAttachShader(prog, vs);
    glAttachShader(prog, fs);
    glBindAttribLocation(prog, 0, "a_pos");
    glLinkProgram(prog);
    glDeleteShader(vs);
    glDeleteShader(fs);

    GLint linked = 0;
    glGetProgramiv(prog, GL_LINK_STATUS, &linked);
    if (!linked) {
        glDeleteProgram(prog);
        return -1;
    }

    glGenTextures(1, &st->mid_tex);
    glBindTexture(GL_TEXTURE_2D, st->mid_tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 128, 72, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);

    glGenFramebuffers(1, &st->fbo_mid);
    glBindFramebuffer(GL_FRAMEBUFFER, st->fbo_mid);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, st->mid_tex, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
        glDeleteFramebuffers(1, &st->fbo_mid); st->fbo_mid = 0;
        glDeleteTextures(1, &st->mid_tex); st->mid_tex = 0;
        glDeleteProgram(prog);
        return -1;
    }

    glGenTextures(1, &st->fbo_tex);
    glBindTexture(GL_TEXTURE_2D, st->fbo_tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 32, 18, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);

    glGenFramebuffers(1, &st->fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, st->fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, st->fbo_tex, 0);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) {
        glDeleteFramebuffers(1, &st->fbo); st->fbo = 0;
        glDeleteTextures(1, &st->fbo_tex); st->fbo_tex = 0;
        glDeleteFramebuffers(1, &st->fbo_mid); st->fbo_mid = 0;
        glDeleteTextures(1, &st->mid_tex); st->mid_tex = 0;
        glDeleteProgram(prog);
        return -1;
    }

    glGenTextures(1, &st->src_tex);
    glBindTexture(GL_TEXTURE_2D, st->src_tex);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);

    st->gl_prog = prog;
    st->u_step_loc = glGetUniformLocation(prog, "u_step");
    st->u_swizzle_loc = glGetUniformLocation(prog, "u_swizzle");
    st->gl_ready = 1;
    return 0;
}

static void free_dmabuf_bo(struct cap_state *st) {
    if (st->dmabuf_wl_buf) { wl_buffer_destroy(st->dmabuf_wl_buf); st->dmabuf_wl_buf = NULL; }
    if (st->egl_img != EGL_NO_IMAGE_KHR && st->egl_dpy != EGL_NO_DISPLAY && st->p_eglDestroyImageKHR) {
        eglMakeCurrent(st->egl_dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, st->egl_ctx);
        st->p_eglDestroyImageKHR(st->egl_dpy, st->egl_img);
        st->egl_img = EGL_NO_IMAGE_KHR;
    }
    for (int i = 0; i < 4; i++) {
        if (st->dmabuf_fds[i] >= 0) { close(st->dmabuf_fds[i]); st->dmabuf_fds[i] = -1; }
    }
    st->num_planes = 0;
    if (st->bo) { gbm_bo_destroy(st->bo); st->bo = NULL; }
    st->dma_w = 0;
    st->dma_h = 0;
    st->dma_fmt = 0;
}

static void free_dmabuf_gpu(struct cap_state *st) {
    free_dmabuf_bo(st);
    if (st->egl_dpy != EGL_NO_DISPLAY) {
        if (st->egl_ctx != EGL_NO_CONTEXT) {
            eglMakeCurrent(st->egl_dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, st->egl_ctx);
            if (st->gl_prog) { glDeleteProgram(st->gl_prog); st->gl_prog = 0; }
            if (st->fbo) { glDeleteFramebuffers(1, &st->fbo); st->fbo = 0; }
            if (st->fbo_tex) { glDeleteTextures(1, &st->fbo_tex); st->fbo_tex = 0; }
            if (st->fbo_mid) { glDeleteFramebuffers(1, &st->fbo_mid); st->fbo_mid = 0; }
            if (st->mid_tex) { glDeleteTextures(1, &st->mid_tex); st->mid_tex = 0; }
            if (st->src_tex) { glDeleteTextures(1, &st->src_tex); st->src_tex = 0; }
            eglMakeCurrent(st->egl_dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
            eglDestroyContext(st->egl_dpy, st->egl_ctx);
            st->egl_ctx = EGL_NO_CONTEXT;
        }
        eglTerminate(st->egl_dpy);
        st->egl_dpy = EGL_NO_DISPLAY;
    }
    st->gl_ready = 0;
    if (st->gbm) { gbm_device_destroy(st->gbm); st->gbm = NULL; }
    if (st->drm_fd >= 0) { close(st->drm_fd); st->drm_fd = -1; }
    st->use_dmabuf = 0;
}

static int init_dmabuf_device(struct cap_state *st) {
    if (st->gl_ready) return 0;
    if (!st->dmabuf || !st->has_dmabuf_dev || !st->has_dmabuf_fmt) return -1;

    drmDevice *dev = NULL;
    if (drmGetDeviceFromDevId(st->dmabuf_dev, 0, &dev) != 0 || !dev) return -1;

    const char *node = NULL;
    if (dev->available_nodes & (1 << DRM_NODE_RENDER)) {
        node = dev->nodes[DRM_NODE_RENDER];
    } else if (dev->available_nodes & (1 << DRM_NODE_PRIMARY)) {
        node = dev->nodes[DRM_NODE_PRIMARY];
    }
    if (!node) {
        drmFreeDevice(&dev);
        return -1;
    }

    st->drm_fd = open(node, O_RDWR | O_CLOEXEC);
    drmFreeDevice(&dev);
    if (st->drm_fd < 0) return -1;

    st->gbm = gbm_create_device(st->drm_fd);
    if (!st->gbm) {
        free_dmabuf_gpu(st);
        return -1;
    }

    PFNEGLGETPLATFORMDISPLAYEXTPROC p_get_plat_dpy =
        (PFNEGLGETPLATFORMDISPLAYEXTPROC)eglGetProcAddress("eglGetPlatformDisplayEXT");
    if (p_get_plat_dpy) {
        st->egl_dpy = p_get_plat_dpy(EGL_PLATFORM_GBM_KHR, st->gbm, NULL);
    }
    if (st->egl_dpy == EGL_NO_DISPLAY) {
        st->egl_dpy = eglGetDisplay((EGLNativeDisplayType)st->gbm);
    }
    if (st->egl_dpy == EGL_NO_DISPLAY || !eglInitialize(st->egl_dpy, NULL, NULL)) {
        free_dmabuf_gpu(st);
        return -1;
    }

    if (!egl_has_ext(st->egl_dpy, "EGL_KHR_image_base") ||
        !egl_has_ext(st->egl_dpy, "EGL_EXT_image_dma_buf_import")) {
        free_dmabuf_gpu(st);
        return -1;
    }

    st->p_eglCreateImageKHR = (PFNEGLCREATEIMAGEKHRPROC)eglGetProcAddress("eglCreateImageKHR");
    st->p_eglDestroyImageKHR = (PFNEGLDESTROYIMAGEKHRPROC)eglGetProcAddress("eglDestroyImageKHR");
    st->p_glEGLImageTargetTexture2DOES =
        (PFNGLEGLIMAGETARGETTEXTURE2DOESPROC)eglGetProcAddress("glEGLImageTargetTexture2DOES");
    if (!st->p_eglCreateImageKHR || !st->p_eglDestroyImageKHR || !st->p_glEGLImageTargetTexture2DOES) {
        free_dmabuf_gpu(st);
        return -1;
    }

    if (!eglBindAPI(EGL_OPENGL_ES_API)) {
        free_dmabuf_gpu(st);
        return -1;
    }

    static const EGLint cfg_attribs[] = {
        EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT,
        EGL_NONE
    };
    EGLConfig cfg = NULL;
    EGLint num_cfg = 0;
    if (!eglChooseConfig(st->egl_dpy, cfg_attribs, &cfg, 1, &num_cfg) || num_cfg < 1) {
        free_dmabuf_gpu(st);
        return -1;
    }

    static const EGLint ctx_attribs[] = {
        EGL_CONTEXT_CLIENT_VERSION, 2,
        EGL_NONE
    };
    st->egl_ctx = eglCreateContext(st->egl_dpy, cfg, EGL_NO_CONTEXT, ctx_attribs);
    if (st->egl_ctx == EGL_NO_CONTEXT) {
        free_dmabuf_gpu(st);
        return -1;
    }
    if (!eglMakeCurrent(st->egl_dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, st->egl_ctx)) {
        free_dmabuf_gpu(st);
        return -1;
    }
    if (!gl_has_ext("GL_OES_EGL_image")) {
        free_dmabuf_gpu(st);
        return -1;
    }
    if (init_gl_downscale(st) != 0) {
        free_dmabuf_gpu(st);
        return -1;
    }
    return 0;
}

static void on_dmabuf_created(void *data, struct zwp_linux_buffer_params_v1 *params,
                              struct wl_buffer *buffer) {
    (void)params;
    struct cap_state *st = data;
    st->params_buf = buffer;
    st->params_done = 1;
}

static void on_dmabuf_failed(void *data, struct zwp_linux_buffer_params_v1 *params) {
    (void)params;
    struct cap_state *st = data;
    st->params_buf = NULL;
    st->params_done = 1;
}

static const struct zwp_linux_buffer_params_v1_listener dmabuf_params_listener = {
    .created = on_dmabuf_created,
    .failed = on_dmabuf_failed,
};

static int ensure_dmabuf_buf(struct cap_state *st, struct wl_display *dpy, int stop_fd) {
    if (st->dmabuf_failed) return -1;
    if (st->dmabuf_wl_buf && st->dma_w == st->width && st->dma_h == st->height && st->dma_fmt == st->dmabuf_format) {
        return 0;
    }
    if (st->width == 0 || st->height == 0) return -1;
    if (init_dmabuf_device(st) != 0) {
        st->dmabuf_failed = 1;
        return -1;
    }

    free_dmabuf_bo(st);

    if (st->dmabuf_mod_count > 0) {
        st->bo = gbm_bo_create_with_modifiers(
            st->gbm, st->width, st->height, st->dmabuf_format,
            st->dmabuf_mods, (unsigned int)st->dmabuf_mod_count);
    }
    if (!st->bo) {
        st->bo = gbm_bo_create(
            st->gbm, st->width, st->height, st->dmabuf_format, GBM_BO_USE_RENDERING);
    }
    if (!st->bo) {
        free_dmabuf_gpu(st);
        st->dmabuf_failed = 1;
        return -1;
    }

    int planes = gbm_bo_get_plane_count(st->bo);
    if (planes <= 0 || planes > 4) {
        free_dmabuf_gpu(st);
        st->dmabuf_failed = 1;
        return -1;
    }
    st->num_planes = planes;

    uint64_t mod = gbm_bo_get_modifier(st->bo);
    struct zwp_linux_buffer_params_v1 *params = zwp_linux_dmabuf_v1_create_params(st->dmabuf);
    if (!params) {
        free_dmabuf_gpu(st);
        st->dmabuf_failed = 1;
        return -1;
    }

    EGLint img_attrs[64];
    int ai = 0;
    img_attrs[ai++] = EGL_WIDTH;
    img_attrs[ai++] = (EGLint)st->width;
    img_attrs[ai++] = EGL_HEIGHT;
    img_attrs[ai++] = (EGLint)st->height;
    img_attrs[ai++] = EGL_LINUX_DRM_FOURCC_EXT;
    img_attrs[ai++] = (EGLint)st->dmabuf_format;

    static const EGLint fd_keys[4] = {
        EGL_DMA_BUF_PLANE0_FD_EXT, EGL_DMA_BUF_PLANE1_FD_EXT,
        EGL_DMA_BUF_PLANE2_FD_EXT, EGL_DMA_BUF_PLANE3_FD_EXT
    };
    static const EGLint off_keys[4] = {
        EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGL_DMA_BUF_PLANE1_OFFSET_EXT,
        EGL_DMA_BUF_PLANE2_OFFSET_EXT, EGL_DMA_BUF_PLANE3_OFFSET_EXT
    };
    static const EGLint pitch_keys[4] = {
        EGL_DMA_BUF_PLANE0_PITCH_EXT, EGL_DMA_BUF_PLANE1_PITCH_EXT,
        EGL_DMA_BUF_PLANE2_PITCH_EXT, EGL_DMA_BUF_PLANE3_PITCH_EXT
    };
    static const EGLint mod_lo_keys[4] = {
        EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_LO_EXT,
        EGL_DMA_BUF_PLANE2_MODIFIER_LO_EXT, EGL_DMA_BUF_PLANE3_MODIFIER_LO_EXT
    };
    static const EGLint mod_hi_keys[4] = {
        EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE1_MODIFIER_HI_EXT,
        EGL_DMA_BUF_PLANE2_MODIFIER_HI_EXT, EGL_DMA_BUF_PLANE3_MODIFIER_HI_EXT
    };

    for (int i = 0; i < planes; i++) {
        int fd = gbm_bo_get_fd_for_plane(st->bo, i);
        if (fd < 0) {
            zwp_linux_buffer_params_v1_destroy(params);
            free_dmabuf_gpu(st);
            st->dmabuf_failed = 1;
            return -1;
        }
        st->dmabuf_fds[i] = fd;
        uint32_t offset = gbm_bo_get_offset(st->bo, i);
        uint32_t stride = gbm_bo_get_stride_for_plane(st->bo, i);

        zwp_linux_buffer_params_v1_add(
            params, fd, (uint32_t)i, offset, stride,
            (uint32_t)(mod >> 32), (uint32_t)(mod & 0xFFFFFFFFu));

        img_attrs[ai++] = fd_keys[i];    img_attrs[ai++] = fd;
        img_attrs[ai++] = off_keys[i];   img_attrs[ai++] = (EGLint)offset;
        img_attrs[ai++] = pitch_keys[i]; img_attrs[ai++] = (EGLint)stride;
        if (mod != DRM_FORMAT_MOD_INVALID) {
            img_attrs[ai++] = mod_lo_keys[i]; img_attrs[ai++] = (EGLint)(mod & 0xFFFFFFFFu);
            img_attrs[ai++] = mod_hi_keys[i]; img_attrs[ai++] = (EGLint)(mod >> 32);
        }
    }
    img_attrs[ai++] = EGL_NONE;

    /* Async create avoids fatal protocol disconnects on unsupported modifiers/drivers. */
    st->params_done = 0;
    st->params_buf = NULL;
    zwp_linux_buffer_params_v1_add_listener(params, &dmabuf_params_listener, st);
    zwp_linux_buffer_params_v1_create(
        params, (int32_t)st->width, (int32_t)st->height, st->dmabuf_format, 0);
    wl_display_flush(dpy);

    int64_t deadline = now_ms_monotonic() + 500;
    while (!st->params_done && !stop_requested(stop_fd)) {
        int rem = (int)(deadline - now_ms_monotonic());
        if (rem <= 0) break;
        if (wl_pump_once(dpy, stop_fd, rem) <= 0) break;
    }
    zwp_linux_buffer_params_v1_destroy(params);

    st->dmabuf_wl_buf = st->params_buf;
    st->params_buf = NULL;
    if (!st->dmabuf_wl_buf) {
        free_dmabuf_gpu(st);
        st->dmabuf_failed = 1;
        return -1;
    }

    eglMakeCurrent(st->egl_dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, st->egl_ctx);
    st->egl_img = st->p_eglCreateImageKHR(
        st->egl_dpy, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, NULL, img_attrs);
    if (st->egl_img == EGL_NO_IMAGE_KHR) {
        free_dmabuf_gpu(st);
        st->dmabuf_failed = 1;
        return -1;
    }

    glBindTexture(GL_TEXTURE_2D, st->src_tex);
    st->p_glEGLImageTargetTexture2DOES(GL_TEXTURE_2D, (GLeglImageOES)st->egl_img);

    st->dma_w = st->width;
    st->dma_h = st->height;
    st->dma_fmt = st->dmabuf_format;
    st->use_dmabuf = 1;
    st->buf_needs_full_damage = 1;
    return 0;
}

static void gpu_downscale_to_32x18(struct cap_state *st, uint8_t *out_bgrx) {
    static const GLfloat quad[8] = {
        -1.0f, -1.0f,
         1.0f, -1.0f,
        -1.0f,  1.0f,
         1.0f,  1.0f,
    };
    eglMakeCurrent(st->egl_dpy, EGL_NO_SURFACE, EGL_NO_SURFACE, st->egl_ctx);
    glUseProgram(st->gl_prog);
    glActiveTexture(GL_TEXTURE0);
    glEnableVertexAttribArray(0);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, quad);

    /* Pass 1: Full output -> 128x72 (exact stratified 4x4 bilinear box filter in UV space) */
    glBindFramebuffer(GL_FRAMEBUFFER, st->fbo_mid);
    glViewport(0, 0, 128, 72);
    glBindTexture(GL_TEXTURE_2D, st->src_tex);
    glUniform2f(st->u_step_loc, 1.0f / 512.0f, 1.0f / 288.0f);
    glUniform1f(st->u_swizzle_loc, 0.0f);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

    /* Pass 2: 128x72 -> 32x18 (exact 4:1 ratio) + RGBA -> BGRx swizzle */
    glBindFramebuffer(GL_FRAMEBUFFER, st->fbo);
    glViewport(0, 0, 32, 18);
    glBindTexture(GL_TEXTURE_2D, st->mid_tex);
    glUniform2f(st->u_step_loc, 1.0f / 128.0f, 1.0f / 72.0f);
    glUniform1f(st->u_swizzle_loc, 1.0f);
    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);

    glDisableVertexAttribArray(0);
    glReadPixels(0, 0, 32, 18, GL_RGBA, GL_UNSIGNED_BYTE, out_bgrx);
}

static void free_shm_buf(struct cap_state *st) {
    if (st->buffer) { wl_buffer_destroy(st->buffer); st->buffer = NULL; }
    if (st->pool) { wl_shm_pool_destroy(st->pool); st->pool = NULL; }
    if (st->mapped && st->mapped != MAP_FAILED) {
        munmap(st->mapped, st->map_size);
        st->mapped = NULL;
    }
    if (st->memfd >= 0) { close(st->memfd); st->memfd = -1; }
    st->map_size = 0;
    st->buf_w = 0;
    st->buf_h = 0;
}

static int ensure_shm_buf(struct cap_state *st) {
    if (st->buffer && st->buf_w == st->width && st->buf_h == st->height && st->buf_fmt == st->shm_format) {
        return 0;
    }
    free_shm_buf(st);
    if (st->width == 0 || st->height == 0 || !st->has_valid_format) return -1;

    uint32_t stride = st->width * 4;
    size_t size = (size_t)stride * (size_t)st->height;
    int fd = memfd_create("aero-sync-wl", MFD_CLOEXEC);
    if (fd < 0) return -1;
    if (ftruncate(fd, (off_t)size) < 0) {
        close(fd);
        return -1;
    }
    void *ptr = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (ptr == MAP_FAILED) {
        close(fd);
        return -1;
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(st->shm, fd, (int32_t)size);
    struct wl_buffer *buf = wl_shm_pool_create_buffer(
        pool, 0, (int32_t)st->width, (int32_t)st->height, (int32_t)stride, st->shm_format);
    if (!pool || !buf) {
        if (buf) wl_buffer_destroy(buf);
        if (pool) wl_shm_pool_destroy(pool);
        munmap(ptr, size);
        close(fd);
        return -1;
    }

    st->memfd = fd;
    st->mapped = ptr;
    st->map_size = size;
    st->buf_w = st->width;
    st->buf_h = st->height;
    st->buf_fmt = st->shm_format;
    st->pool = pool;
    st->buffer = buf;
    st->buf_needs_full_damage = 1;
    return 0;
}

static void reg_remove_noop(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}

static void cap_reg_global(void *data, struct wl_registry *reg, uint32_t name,
                           const char *iface, uint32_t version) {
    struct cap_state *st = data;
    if (strcmp(iface, wl_shm_interface.name) == 0 && !st->shm) {
        st->shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    } else if (strcmp(iface, zwp_linux_dmabuf_v1_interface.name) == 0 && !st->dmabuf && version >= 3) {
        uint32_t v = version >= 4 ? 4 : 3;
        st->dmabuf = wl_registry_bind(reg, name, &zwp_linux_dmabuf_v1_interface, v);
    } else if (strcmp(iface, wl_output_interface.name) == 0 && st->output_count < MAX_OUTPUTS) {
        uint32_t v = version >= 4 ? 4 : 1;
        struct output_entry *entry = &st->outputs[st->output_count++];
        memset(entry, 0, sizeof(*entry));
        entry->global_name = name;
        entry->proxy = wl_registry_bind(reg, name, &wl_output_interface, v);
        if (entry->proxy && v >= 4) {
            wl_output_add_listener(entry->proxy, &output_listener, entry);
        }
    } else if (strcmp(iface, ext_output_image_capture_source_manager_v1_interface.name) == 0 && !st->src_mgr) {
        st->src_mgr = wl_registry_bind(reg, name, &ext_output_image_capture_source_manager_v1_interface, 1);
    } else if (strcmp(iface, ext_image_copy_capture_manager_v1_interface.name) == 0 && !st->cap_mgr) {
        st->cap_mgr = wl_registry_bind(reg, name, &ext_image_copy_capture_manager_v1_interface, 1);
    }
}

static const struct wl_registry_listener cap_reg_listener = {
    .global = cap_reg_global,
    .global_remove = reg_remove_noop,
};

static void sess_buffer_size(void *data, struct ext_image_copy_capture_session_v1 *s,
                             uint32_t w, uint32_t h) {
    (void)s;
    struct cap_state *st = data;
    if (st->width != w || st->height != h) {
        st->width = w;
        st->height = h;
        st->buf_needs_full_damage = 1;
    }
}

static void sess_shm_format(void *data, struct ext_image_copy_capture_session_v1 *s, uint32_t fmt) {
    (void)s;
    struct cap_state *st = data;
    int prio = fmt_priority(fmt);
    if (prio == 0) return;
    if (!st->has_valid_format || prio > fmt_priority(st->shm_format)) {
        st->shm_format = fmt;
        st->has_valid_format = 1;
    }
}

static void sess_dmabuf_device(void *data, struct ext_image_copy_capture_session_v1 *s, struct wl_array *dev) {
    (void)s;
    struct cap_state *st = data;
    if (dev && dev->size >= sizeof(dev_t)) {
        memcpy(&st->dmabuf_dev, dev->data, sizeof(dev_t));
        st->has_dmabuf_dev = 1;
    }
}

static void sess_dmabuf_format(void *data, struct ext_image_copy_capture_session_v1 *s,
                               uint32_t fmt, struct wl_array *mods) {
    (void)s;
    struct cap_state *st = data;
    int prio = fmt_priority(fmt);
    if (prio == 0) return;
    if (st->has_dmabuf_fmt && prio < fmt_priority(st->dmabuf_format)) {
        return;
    }
    st->dmabuf_format = fmt;
    st->dmabuf_mod_count = 0;
    if (mods && mods->size > 0) {
        const uint64_t *m = (const uint64_t *)mods->data;
        size_t n = mods->size / sizeof(uint64_t);
        for (size_t i = 0; i < n && st->dmabuf_mod_count < MAX_DMABUF_MODS; i++) {
            if (m[i] != DRM_FORMAT_MOD_INVALID) {
                st->dmabuf_mods[st->dmabuf_mod_count++] = m[i];
            }
        }
    }
    st->has_dmabuf_fmt = 1;
}

static void sess_done(void *data, struct ext_image_copy_capture_session_v1 *s) {
    (void)s;
    struct cap_state *st = data;
    st->constraints_done = 1;
}

static void sess_stopped(void *data, struct ext_image_copy_capture_session_v1 *s) {
    (void)s;
    struct cap_state *st = data;
    st->session_stopped = 1;
    st->frame_done = 1;
}

static const struct ext_image_copy_capture_session_v1_listener sess_listener = {
    .buffer_size = sess_buffer_size,
    .shm_format = sess_shm_format,
    .dmabuf_device = sess_dmabuf_device,
    .dmabuf_format = sess_dmabuf_format,
    .done = sess_done,
    .stopped = sess_stopped,
};

static void frame_transform(void *data, struct ext_image_copy_capture_frame_v1 *f, uint32_t tr) {
    (void)data; (void)f; (void)tr;
}

static void frame_damage(void *data, struct ext_image_copy_capture_frame_v1 *f,
                         int32_t x, int32_t y, int32_t w, int32_t h) {
    (void)f; (void)x; (void)y;
    struct cap_state *st = data;
    st->saw_damage_event = 1;
    if (w > 0 && h > 0) {
        int64_t area = (int64_t)w * (int64_t)h;
        if (st->damage_area < ((int64_t)1 << 50)) {
            st->damage_area += area;
        }
    }
}

static int sample_has_color_shift(const uint8_t *cur, const uint8_t *prev) {
    for (int i = 0; i < 32 * 18 * 4; i += 4) {
        int db = abs((int)cur[i] - (int)prev[i]);
        int dg = abs((int)cur[i + 1] - (int)prev[i + 1]);
        int dr = abs((int)cur[i + 2] - (int)prev[i + 2]);
        if (db >= 2 || dg >= 2 || dr >= 2) return 1;
    }
    return 0;
}

static void frame_ptime(void *data, struct ext_image_copy_capture_frame_v1 *f,
                        uint32_t hi, uint32_t lo, uint32_t ns) {
    (void)data; (void)f; (void)hi; (void)lo; (void)ns;
}

static void frame_ready(void *data, struct ext_image_copy_capture_frame_v1 *f) {
    (void)f;
    struct cap_state *st = data;
    st->frame_ok = 1;
    st->frame_done = 1;
}

static void frame_failed(void *data, struct ext_image_copy_capture_frame_v1 *f, uint32_t reason) {
    (void)f;
    struct cap_state *st = data;
    st->fail_reason = reason;
    st->frame_ok = 0;
    st->frame_done = 1;
}

static const struct ext_image_copy_capture_frame_v1_listener frame_listener = {
    .transform = frame_transform,
    .damage = frame_damage,
    .presentation_time = frame_ptime,
    .ready = frame_ready,
    .failed = frame_failed,
};

static void destroy_outputs(struct cap_state *st) {
    for (int i = 0; i < st->output_count; i++) {
        if (st->outputs[i].proxy) {
            wl_output_destroy(st->outputs[i].proxy);
            st->outputs[i].proxy = NULL;
        }
    }
    st->output_count = 0;
    st->output = NULL;
}

static struct wl_output *pick_output(struct cap_state *st, const char *preferred_name) {
    if (st->output_count == 0) return NULL;
    if (preferred_name && preferred_name[0] != '\0') {
        for (int i = 0; i < st->output_count; i++) {
            if (strcmp(st->outputs[i].name, preferred_name) == 0) {
                strncpy(st->selected_output_name, st->outputs[i].name, sizeof(st->selected_output_name) - 1);
                return st->outputs[i].proxy;
            }
        }
    }
    /* Prefer internal laptop panel (eDP-*) if present */
    for (int i = 0; i < st->output_count; i++) {
        if (strncmp(st->outputs[i].name, "eDP", 3) == 0) {
            strncpy(st->selected_output_name, st->outputs[i].name, sizeof(st->selected_output_name) - 1);
            return st->outputs[i].proxy;
        }
    }
    strncpy(st->selected_output_name, st->outputs[0].name, sizeof(st->selected_output_name) - 1);
    return st->outputs[0].proxy;
}

/* Probe whether the active Wayland compositor supports ext-image-copy-capture-v1.
 * Returns: 1 supported, 0 unsupported, -1 no Wayland connection. */
int aero_wl_is_supported(void) {
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) return -1;

    struct cap_state st;
    memset(&st, 0, sizeof(st));
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &cap_reg_listener, &st);
    wl_display_roundtrip(dpy);

    int ok = (st.shm && st.output_count > 0 && st.src_mgr && st.cap_mgr) ? 1 : 0;

    destroy_outputs(&st);
    if (st.dmabuf) zwp_linux_dmabuf_v1_destroy(st.dmabuf);
    if (st.cap_mgr) ext_image_copy_capture_manager_v1_destroy(st.cap_mgr);
    if (st.src_mgr) ext_output_image_capture_source_manager_v1_destroy(st.src_mgr);
    if (st.shm) wl_shm_destroy(st.shm);
    wl_registry_destroy(reg);
    wl_display_disconnect(dpy);
    return ok;
}

/* Returns:
 *  0 clean stop
 * -1 Wayland display error
 * -2 protocol unsupported
 * -3 buffer allocation failed */
int aero_wl_capture_loop(
    int stop_fd,
    int bat_min_ms,
    int ac_min_ms,
    const volatile uint8_t *on_bat,
    const char *preferred_output,
    aero_frame_cb cb,
    void *ctx
) {
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) return -1;

    struct cap_state st;
    memset(&st, 0, sizeof(st));
    st.memfd = -1;
    st.drm_fd = -1;
    st.egl_dpy = EGL_NO_DISPLAY;
    st.egl_ctx = EGL_NO_CONTEXT;
    st.egl_img = EGL_NO_IMAGE_KHR;
    st.buf_needs_full_damage = 1;
    for (int i = 0; i < 4; i++) st.dmabuf_fds[i] = -1;

    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &cap_reg_listener, &st);
    wl_display_roundtrip(dpy);
    /* Second roundtrip ensures wl_output v4 name events have been delivered. */
    wl_display_roundtrip(dpy);

    st.output = pick_output(&st, preferred_output);
    if (!st.shm || !st.output || !st.src_mgr || !st.cap_mgr) {
        destroy_outputs(&st);
        if (st.dmabuf) zwp_linux_dmabuf_v1_destroy(st.dmabuf);
        if (st.cap_mgr) ext_image_copy_capture_manager_v1_destroy(st.cap_mgr);
        if (st.src_mgr) ext_output_image_capture_source_manager_v1_destroy(st.src_mgr);
        if (st.shm) wl_shm_destroy(st.shm);
        wl_registry_destroy(reg);
        wl_display_disconnect(dpy);
        return -2;
    }

    struct ext_image_capture_source_v1 *source =
        ext_output_image_capture_source_manager_v1_create_source(st.src_mgr, st.output);
    struct ext_image_copy_capture_session_v1 *session =
        ext_image_copy_capture_manager_v1_create_session(st.cap_mgr, source, 0);
    ext_image_copy_capture_session_v1_add_listener(session, &sess_listener, &st);
    wl_display_flush(dpy);

    while (!st.constraints_done && !st.session_stopped && !stop_requested(stop_fd)) {
        if (wl_pump_once(dpy, stop_fd, 2000) <= 0) break;
    }

    int rc = 0;
    uint8_t sample_buf[32 * 18 * 4];
    int first_frame = 1;
    st.active_frames_left = 30;

    while (!st.session_stopped && !stop_requested(stop_fd)) {
        struct wl_buffer *target_buf = NULL;
        if (ensure_dmabuf_buf(&st, dpy, stop_fd) == 0) {
            target_buf = st.dmabuf_wl_buf;
        } else if (ensure_shm_buf(&st) == 0) {
            target_buf = st.buffer;
        } else {
            rc = -3;
            break;
        }

        int64_t t_start = now_ms_monotonic();
        st.frame_done = 0;
        st.frame_ok = 0;
        st.fail_reason = 0;
        st.damage_area = 0;
        st.saw_damage_event = 0;

        struct ext_image_copy_capture_frame_v1 *frame =
            ext_image_copy_capture_session_v1_create_frame(session);
        ext_image_copy_capture_frame_v1_add_listener(frame, &frame_listener, &st);
        ext_image_copy_capture_frame_v1_attach_buffer(frame, target_buf);
        /* Only damage the whole buffer on initial/resized allocation so reused buffers
         * let the compositor skip idle redraws and copy only genuinely damaged regions. */
        if (st.buf_needs_full_damage) {
            ext_image_copy_capture_frame_v1_damage_buffer(frame, 0, 0, (int32_t)st.width, (int32_t)st.height);
        }
        ext_image_copy_capture_frame_v1_capture(frame);
        wl_display_flush(dpy);

        while (!st.frame_done && !st.session_stopped) {
            int p = wl_pump_once(dpy, stop_fd, -1);
            if (p <= 0) {
                if (p < 0) rc = -1;
                goto done_frame_cleanup;
            }
        }

        if (st.frame_ok) {
            st.buf_needs_full_damage = 0;
            int64_t total_area = (int64_t)st.width * (int64_t)st.height;
            int big_damage = (!st.saw_damage_event) || (total_area > 0 && st.damage_area * 50 >= total_area);
            int tiny_damage = (!first_frame && st.saw_damage_event && total_area > 0 &&
                               st.damage_area * 250 < total_area && st.skipped_tiny < 10);

            if (tiny_damage) {
                st.skipped_tiny++;
                if (st.active_frames_left > 0) st.active_frames_left--;
            } else {
                st.skipped_tiny = 0;
                int processed = 0;
                if (st.use_dmabuf) {
                    gpu_downscale_to_32x18(&st, sample_buf);
                    processed = 1;
                } else if (st.mapped && st.buf_w >= 32 && st.buf_h >= 18) {
                    const uint8_t *base = (const uint8_t *)st.mapped;
                    uint32_t stride_bytes = st.buf_w * 4;
                    int swap_rb = is_xbgr_fmt(st.buf_fmt);
                    for (uint32_t sy = 0; sy < 18; sy++) {
                        uint32_t py = ((sy * 2 + 1) * st.buf_h) / 36;
                        if (py >= st.buf_h) py = st.buf_h - 1;
                        const uint8_t *row = base + (size_t)py * stride_bytes;
                        for (uint32_t sx = 0; sx < 32; sx++) {
                            uint32_t px = ((sx * 2 + 1) * st.buf_w) / 64;
                            if (px >= st.buf_w) px = st.buf_w - 1;
                            const uint8_t *src_p = row + (size_t)px * 4;
                            uint8_t *dst_p = sample_buf + ((size_t)sy * 32 + sx) * 4;
                            if (swap_rb) {
                                dst_p[0] = src_p[2]; /* B */
                                dst_p[1] = src_p[1]; /* G */
                                dst_p[2] = src_p[0]; /* R */
                            } else {
                                dst_p[0] = src_p[0]; /* B */
                                dst_p[1] = src_p[1]; /* G */
                                dst_p[2] = src_p[2]; /* R */
                            }
                            dst_p[3] = 255;
                        }
                    }
                    processed = 1;
                }
                if (processed) {
                    int shifted = (!st.has_prev_sample) || sample_has_color_shift(sample_buf, st.prev_sample);
                    if (big_damage || shifted) {
                        st.active_frames_left = 30;
                    } else if (st.active_frames_left > 0) {
                        st.active_frames_left--;
                    }
                    if (shifted) {
                        memcpy(st.prev_sample, sample_buf, sizeof(sample_buf));
                        st.has_prev_sample = 1;
                        if (cb) cb(sample_buf, ctx);
                    }
                }
            }
        } else {
            st.buf_needs_full_damage = 1;
            if (st.fail_reason == EXT_IMAGE_COPY_CAPTURE_FRAME_V1_FAILURE_REASON_BUFFER_CONSTRAINTS) {
                free_dmabuf_bo(&st);
                free_shm_buf(&st);
            }
        }

done_frame_cleanup:
        ext_image_copy_capture_frame_v1_destroy(frame);
        if (rc != 0 || st.session_stopped || stop_requested(stop_fd)) break;

        if (!st.frame_ok && st.fail_reason == EXT_IMAGE_COPY_CAPTURE_FRAME_V1_FAILURE_REASON_STOPPED) {
            break;
        }

        int is_bat = (on_bat && *on_bat);
        int active_gap = is_bat ? bat_min_ms : ac_min_ms;
        int quiet_gap = is_bat ? 90 : 45;
        int min_gap = (st.active_frames_left > 0) ? active_gap : quiet_gap;
        if (min_gap < active_gap) min_gap = active_gap;
        if (!first_frame && min_gap > 0) {
            int64_t elapsed = now_ms_monotonic() - t_start;
            int rem = (int)((int64_t)min_gap - elapsed);
            if (rem > 0) {
                struct pollfd sp = { .fd = stop_fd, .events = POLLIN, .revents = 0 };
                if (stop_fd >= 0 && poll(&sp, 1, rem) > 0) break;
            }
        }
        first_frame = 0;
    }

    free_dmabuf_gpu(&st);
    free_shm_buf(&st);
    ext_image_copy_capture_session_v1_destroy(session);
    ext_image_capture_source_v1_destroy(source);
    if (st.dmabuf) zwp_linux_dmabuf_v1_destroy(st.dmabuf);
    ext_image_copy_capture_manager_v1_destroy(st.cap_mgr);
    ext_output_image_capture_source_manager_v1_destroy(st.src_mgr);
    destroy_outputs(&st);
    wl_shm_destroy(st.shm);
    wl_registry_destroy(reg);
    wl_display_disconnect(dpy);
    return rc;
}
