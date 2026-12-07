#include <aom/aom_decoder.h>
#include <aom/aomcx.h>
#include <aom/aomdx.h>
#include <vpx/vp8cx.h>
#include <stdint.h>
#include <stdlib.h>

// Only this translation unit owns native codec contexts and ABI-specific structures.
enum family { AV1, VP8, VP9 };
struct session {
    enum family family;
    union { aom_codec_ctx_t aom; vpx_codec_ctx_t vpx; } ctx;
};
struct packet { const uint8_t *data; size_t size; int key; };
struct picture { const uint8_t *planes[3]; int strides[3]; unsigned width, height; int matrix, full; };

void desktop_codec_close(struct session *s) {
    if (s->family == AV1) aom_codec_destroy(&s->ctx.aom);
    else vpx_codec_destroy(&s->ctx.vpx);
    free(s);
}

struct session *desktop_encoder(int family, unsigned width, unsigned height, int fps_num,
                               int fps_den, unsigned kbps, unsigned interval, int matrix, int full) {
    struct session *s = calloc(1, sizeof *s);
    if (!s) return NULL;
    s->family = family;
    if (family == AV1) {
        aom_codec_enc_cfg_t cfg;
        aom_codec_iface_t *api = aom_codec_av1_cx();
        if (aom_codec_enc_config_default(api, &cfg, AOM_USAGE_REALTIME)) goto failed;
        cfg.g_w = width;
        cfg.g_h = height;
        cfg.g_threads = 4;
        cfg.g_timebase.num = fps_den;
        cfg.g_timebase.den = fps_num;
        cfg.g_lag_in_frames = 0;
        cfg.rc_end_usage = AOM_CBR;
        cfg.rc_target_bitrate = kbps;
        cfg.kf_max_dist = interval;
        if (aom_codec_enc_init(&s->ctx.aom, api, &cfg, 0)) goto failed;
        if (aom_codec_control(&s->ctx.aom, AV1E_SET_COLOR_PRIMARIES, matrix) ||
            aom_codec_control(&s->ctx.aom, AV1E_SET_TRANSFER_CHARACTERISTICS, matrix) ||
            aom_codec_control(&s->ctx.aom, AV1E_SET_MATRIX_COEFFICIENTS, matrix) ||
            aom_codec_control(&s->ctx.aom, AV1E_SET_COLOR_RANGE, full) ||
            aom_codec_control(&s->ctx.aom, AOME_SET_CPUUSED, 8)) goto control_failed;
    } else {
        vpx_codec_enc_cfg_t cfg;
        vpx_codec_iface_t *api = family == VP8 ? vpx_codec_vp8_cx() : vpx_codec_vp9_cx();
        if (vpx_codec_enc_config_default(api, &cfg, 0)) goto failed;
        cfg.g_w = width;
        cfg.g_h = height;
        cfg.g_threads = 4;
        cfg.g_timebase.num = fps_den;
        cfg.g_timebase.den = fps_num;
        cfg.g_lag_in_frames = 0;
        cfg.rc_end_usage = VPX_CBR;
        cfg.rc_target_bitrate = kbps;
        cfg.kf_max_dist = interval;
        if (vpx_codec_enc_init(&s->ctx.vpx, api, &cfg, 0)) goto failed;
        if (family == VP9 && (vpx_codec_control(&s->ctx.vpx, VP9E_SET_COLOR_SPACE, matrix == 1 ? VPX_CS_BT_709 : VPX_CS_BT_601) ||
                              vpx_codec_control(&s->ctx.vpx, VP9E_SET_COLOR_RANGE, full))) goto control_failed;
        if (vpx_codec_control(&s->ctx.vpx, VP8E_SET_CPUUSED, family == VP8 ? 8 : 7)) goto control_failed;
    }
    return s;
control_failed:
    desktop_codec_close(s);
    return NULL;
failed:
    free(s);
    return NULL;
}

int desktop_bitrate(struct session *s, unsigned kbps) {
    if (s->family == AV1) {
        aom_codec_enc_cfg_t cfg = *s->ctx.aom.config.enc;
        cfg.rc_target_bitrate = kbps;
        return aom_codec_enc_config_set(&s->ctx.aom, &cfg);
    }
    vpx_codec_enc_cfg_t cfg = *s->ctx.vpx.config.enc;
    cfg.rc_target_bitrate = kbps;
    return vpx_codec_enc_config_set(&s->ctx.vpx, &cfg);
}

int desktop_encode(struct session *s, const uint8_t *input, int64_t index, int cut, struct packet *out) {
    if (s->family == AV1) {
        const aom_codec_enc_cfg_t *cfg = s->ctx.aom.config.enc;
        aom_image_t image;
        if (!aom_img_wrap(&image, AOM_IMG_FMT_I420, cfg->g_w, cfg->g_h, 1, (uint8_t *)input)) return -1;
        if (aom_codec_encode(&s->ctx.aom, &image, index, 1, cut ? AOM_EFLAG_FORCE_KF : 0)) return -1;
        aom_codec_iter_t iter = NULL;
        const aom_codec_cx_pkt_t *p;
        while ((p = aom_codec_get_cx_data(&s->ctx.aom, &iter))) {
            if (p->kind != AOM_CODEC_CX_FRAME_PKT) continue;
            if (out->size || p->data.frame.pts != index) return -1;
            out->data = p->data.frame.buf;
            out->size = p->data.frame.sz;
            out->key = !!(p->data.frame.flags & AOM_FRAME_IS_KEY);
        }
    } else {
        const vpx_codec_enc_cfg_t *cfg = s->ctx.vpx.config.enc;
        vpx_image_t image;
        if (!vpx_img_wrap(&image, VPX_IMG_FMT_I420, cfg->g_w, cfg->g_h, 1, (uint8_t *)input)) return -1;
        if (vpx_codec_encode(&s->ctx.vpx, &image, index, 1, cut ? VPX_EFLAG_FORCE_KF : 0, VPX_DL_REALTIME)) return -1;
        vpx_codec_iter_t iter = NULL;
        const vpx_codec_cx_pkt_t *p;
        while ((p = vpx_codec_get_cx_data(&s->ctx.vpx, &iter))) {
            if (p->kind != VPX_CODEC_CX_FRAME_PKT) continue;
            if (out->size || p->data.frame.pts != index) return -1;
            out->data = p->data.frame.buf;
            out->size = p->data.frame.sz;
            out->key = !!(p->data.frame.flags & VPX_FRAME_IS_KEY);
        }
    }
    return 0;
}

struct session *desktop_av1_decoder(void) {
    struct session *s = calloc(1, sizeof *s);
    if (!s) return NULL;
    s->family = AV1;
    aom_codec_dec_cfg_t cfg = {0};
    cfg.threads = 4;
    cfg.allow_lowbitdepth = 1;
    if (!aom_codec_dec_init(&s->ctx.aom, aom_codec_av1_dx(), &cfg, 0)) return s;
    free(s);
    return NULL;
}

int desktop_decode(struct session *s, const uint8_t *data, unsigned size) {
    return aom_codec_decode(&s->ctx.aom, data, size, NULL);
}

int desktop_picture(struct session *s, const void **iter, struct picture *out) {
    aom_image_t *img = aom_codec_get_frame(&s->ctx.aom, iter);
    if (!img) return 0;
    if (img->fmt != AOM_IMG_FMT_I420 || img->bit_depth != 8 || img->monochrome) return -1;
    out->matrix = img->mc;
    out->full = img->range == AOM_CR_FULL_RANGE;
    out->width = img->d_w;
    out->height = img->d_h;
    for (int i = 0; i < 3; ++i) {
        out->planes[i] = img->planes[i];
        out->strides[i] = img->stride[i];
    }
    return 1;
}
