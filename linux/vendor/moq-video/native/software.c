#include <aom/aom_decoder.h>
#include <aom/aomcx.h>
#include <aom/aomdx.h>
#include <stdint.h>
#include <stdlib.h>

// Only this translation unit owns native codec contexts and ABI-specific structures.
struct session { aom_codec_ctx_t ctx; };
struct packet { const uint8_t *data; size_t size; int key; };
struct picture { const uint8_t *planes[3]; int strides[3]; unsigned width, height; int matrix, full; };

void desktop_codec_close(struct session *s) {
    aom_codec_destroy(&s->ctx);
    free(s);
}

struct session *desktop_encoder(unsigned width, unsigned height, int fps_num,
                               int fps_den, unsigned kbps, unsigned interval, int matrix, int full) {
    struct session *s = calloc(1, sizeof *s);
    if (!s) return NULL;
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
    if (aom_codec_enc_init(&s->ctx, api, &cfg, 0)) goto failed;
    if (aom_codec_control(&s->ctx, AV1E_SET_COLOR_PRIMARIES, matrix) ||
        aom_codec_control(&s->ctx, AV1E_SET_TRANSFER_CHARACTERISTICS, matrix) ||
        aom_codec_control(&s->ctx, AV1E_SET_MATRIX_COEFFICIENTS, matrix) ||
        aom_codec_control(&s->ctx, AV1E_SET_COLOR_RANGE, full) ||
        aom_codec_control(&s->ctx, AOME_SET_CPUUSED, 8)) goto control_failed;
    return s;
control_failed:
    desktop_codec_close(s);
    return NULL;
failed:
    free(s);
    return NULL;
}

int desktop_bitrate(struct session *s, unsigned kbps) {
    aom_codec_enc_cfg_t cfg = *s->ctx.config.enc;
    cfg.rc_target_bitrate = kbps;
    return aom_codec_enc_config_set(&s->ctx, &cfg);
}

int desktop_encode(struct session *s, const uint8_t *input, int64_t index, int cut, struct packet *out) {
    const aom_codec_enc_cfg_t *cfg = s->ctx.config.enc;
    aom_image_t image;
    if (!aom_img_wrap(&image, AOM_IMG_FMT_I420, cfg->g_w, cfg->g_h, 1, (uint8_t *)input)) return -1;
    if (aom_codec_encode(&s->ctx, &image, index, 1, cut ? AOM_EFLAG_FORCE_KF : 0)) return -1;
    aom_codec_iter_t iter = NULL;
    const aom_codec_cx_pkt_t *p;
    while ((p = aom_codec_get_cx_data(&s->ctx, &iter))) {
        if (p->kind != AOM_CODEC_CX_FRAME_PKT) continue;
        if (out->size || p->data.frame.pts != index) return -1;
        out->data = p->data.frame.buf;
        out->size = p->data.frame.sz;
        out->key = !!(p->data.frame.flags & AOM_FRAME_IS_KEY);
    }
    return 0;
}

struct session *desktop_av1_decoder(void) {
    struct session *s = calloc(1, sizeof *s);
    if (!s) return NULL;
    aom_codec_dec_cfg_t cfg = {0};
    cfg.threads = 4;
    cfg.allow_lowbitdepth = 1;
    if (!aom_codec_dec_init(&s->ctx, aom_codec_av1_dx(), &cfg, 0)) return s;
    free(s);
    return NULL;
}

int desktop_decode(struct session *s, const uint8_t *data, unsigned size) {
    return aom_codec_decode(&s->ctx, data, size, NULL);
}

int desktop_picture(struct session *s, const void **iter, struct picture *out) {
    aom_image_t *img = aom_codec_get_frame(&s->ctx, iter);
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
