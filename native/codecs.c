/* SPDX-License-Identifier: MPL-2.0
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

/* Bridges the two codec ABIs. Rust owns the input and copies each result
   before releasing it through zx_free, including on Windows static CRTs. */
#include <jxl/decode.h>
#include <jxl/encode.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <webp/decode.h>
#include <webp/encode.h>
#include <webp/mux.h>

typedef struct {
  uint8_t *data;
  size_t size;
} Bytes;
void zx_free(uint8_t *p) { free(p); }

int zx_webp(const uint8_t *bgra, int width, int height, const uint8_t *icc,
            size_t icc_size, int lossless, float quality, int effort, int with_alpha,
            Bytes *out) {
  WebPConfig config;
  WebPPicture pic;
  WebPMemoryWriter writer;
  if (!WebPConfigInit(&config) || !WebPPictureInit(&pic))
    return 0;
  config.lossless = lossless;
  config.quality = quality;
  config.exact = 1;
  config.method = effort;
  pic.use_argb = 1;
  pic.width = width;
  pic.height = height;
  WebPMemoryWriterInit(&writer);
  pic.writer = WebPMemoryWrite;
  pic.custom_ptr = &writer;
  int ok =
      WebPPictureImportBGRA(&pic, bgra, width * 4) && WebPEncode(&config, &pic);
  WebPData encoded = {writer.mem, writer.size}, packed = {0};
  WebPBitstreamFeatures features;
  ok = ok &&
       WebPGetFeatures(encoded.bytes, encoded.size, &features) == VP8_STATUS_OK &&
       features.has_alpha == with_alpha;
  WebPMux *mux = NULL;
  if (ok && icc_size) {
    WebPData profile = {icc, icc_size};
    mux = WebPMuxCreate(&encoded, 0);
    ok = mux && WebPMuxSetChunk(mux, "ICCP", &profile, 0) == WEBP_MUX_OK &&
         WebPMuxAssemble(mux, &packed) == WEBP_MUX_OK;
    encoded = packed;
  }
  if (ok) {
    out->data = (uint8_t *)malloc(encoded.size);
    ok = out->data != NULL;
    if (ok) {
      memcpy(out->data, encoded.bytes, encoded.size);
      out->size = encoded.size;
    }
  }
  WebPDataClear(&packed);
  WebPMuxDelete(mux);
  WebPMemoryWriterClear(&writer);
  WebPPictureFree(&pic);
  return ok;
}

int zx_check_webp(const uint8_t *file, size_t len, const uint8_t *src, int w,
                  int h, const uint8_t *icc, size_t icc_size, int with_alpha) {
  WebPBitstreamFeatures features;
  if (WebPGetFeatures(file, len, &features) != VP8_STATUS_OK ||
      features.has_alpha != with_alpha)
    return 0;
  int actual_w, actual_h;
  uint8_t *decoded = WebPDecodeBGRA(file, len, &actual_w, &actual_h);
  int ok = decoded && actual_w == w && actual_h == h &&
           (!src || memcmp(decoded, src, (size_t)w * h * 4) == 0);
  WebPFree(decoded);
  WebPData encoded = {file, len}, profile = {0};
  WebPMux *mux = WebPMuxCreate(&encoded, 0);
  if (!mux)
    return 0;
  WebPMuxError status = WebPMuxGetChunk(mux, "ICCP", &profile);
  ok = ok && (icc_size ? status == WEBP_MUX_OK && profile.size == icc_size &&
                             !memcmp(icc, profile.bytes, icc_size)
                       : status == WEBP_MUX_NOT_FOUND);
  WebPMuxDelete(mux);
  return ok;
}

int zx_jxl(const uint8_t *pixels, size_t size, uint32_t w, uint32_t h, int depth,
           int associated, int with_alpha, const uint8_t *icc, size_t icc_size,
           int lossless, float distance, int effort, Bytes *out) {
  const int fp16 = depth == 1;
  JxlEncoder *enc = JxlEncoderCreate(NULL);
  if (!enc)
    return 0;
  int ok = 0;
  uint8_t *buffer = NULL;
  JxlBasicInfo b;
  JxlEncoderInitBasicInfo(&b);
  b.xsize = w;
  b.ysize = h;
  b.uses_original_profile = JXL_TRUE;
  b.bits_per_sample = depth ? 16 : 8;
  b.exponent_bits_per_sample = fp16 ? 5 : 0;
  if (with_alpha) {
    b.num_extra_channels = 1;
    b.alpha_bits = b.bits_per_sample;
    b.alpha_exponent_bits = b.exponent_bits_per_sample;
    b.alpha_premultiplied = associated;
  }
  if (fp16)
    b.intensity_target = 80.f;
  if (JxlEncoderSetBasicInfo(enc, &b) != JXL_ENC_SUCCESS)
    goto done;
  if (with_alpha) {
    JxlExtraChannelInfo alpha;
    JxlEncoderInitExtraChannelInfo(JXL_CHANNEL_ALPHA, &alpha);
    alpha.bits_per_sample = b.alpha_bits;
    alpha.exponent_bits_per_sample = b.alpha_exponent_bits;
    alpha.alpha_premultiplied = associated;
    if (JxlEncoderSetExtraChannelInfo(enc, 0, &alpha) != JXL_ENC_SUCCESS)
      goto done;
  }
  if (icc_size) {
    if (JxlEncoderSetICCProfile(enc, icc, icc_size) != JXL_ENC_SUCCESS)
      goto done;
  } else {
    JxlColorEncoding color;
    if (fp16)
      JxlColorEncodingSetToLinearSRGB(&color, JXL_FALSE);
    else
      JxlColorEncodingSetToSRGB(&color, JXL_FALSE);
    if (JxlEncoderSetColorEncoding(enc, &color) != JXL_ENC_SUCCESS)
      goto done;
  }
  // libjxl accepts efforts 1–10 directly. Only lossless 11 needs expert mode.
  if (lossless && effort == 11)
    JxlEncoderAllowExpertOptions(enc);
  JxlEncoderFrameSettings *frame = JxlEncoderFrameSettingsCreate(enc, NULL);
  JxlPixelFormat format = {
      with_alpha ? 4u : 3u,
      fp16 ? JXL_TYPE_FLOAT16 : (depth ? JXL_TYPE_UINT16 : JXL_TYPE_UINT8),
      JXL_NATIVE_ENDIAN, 0};
  if (!frame ||
      (lossless
           ? JxlEncoderSetFrameLossless(frame, JXL_TRUE)
           : JxlEncoderSetFrameDistance(frame, distance)) != JXL_ENC_SUCCESS ||
      JxlEncoderFrameSettingsSetOption(
          frame, JXL_ENC_FRAME_SETTING_KEEP_INVISIBLE, 1) != JXL_ENC_SUCCESS ||
      JxlEncoderFrameSettingsSetOption(frame, JXL_ENC_FRAME_SETTING_EFFORT,
                                       effort) != JXL_ENC_SUCCESS ||
      JxlEncoderAddImageFrame(frame, &format, pixels, size) != JXL_ENC_SUCCESS)
    goto done;
  JxlEncoderCloseInput(enc);
  size_t cap = 65536, used = 0;
  for (;;) {
    uint8_t *grown = (uint8_t *)realloc(buffer, cap);
    if (!grown)
      goto done;
    buffer = grown;
    uint8_t *next = buffer + used;
    size_t available = cap - used;
    JxlEncoderStatus status = JxlEncoderProcessOutput(enc, &next, &available);
    used = cap - available;
    if (status == JXL_ENC_SUCCESS)
      break;
    if (status != JXL_ENC_NEED_MORE_OUTPUT || cap > SIZE_MAX / 2)
      goto done;
    cap *= 2;
  }
  // Lossy coding may elide constant alpha. Fall through to the next
  // configured encoder if the file would lose an explicitly requested plane.
  if (with_alpha && !lossless) {
    JxlDecoder *probe = JxlDecoderCreate(NULL);
    JxlBasicInfo info;
    int retained = probe && JxlDecoderSubscribeEvents(probe, JXL_DEC_BASIC_INFO) == JXL_DEC_SUCCESS &&
        JxlDecoderSetInput(probe, buffer, used) == JXL_DEC_SUCCESS &&
        JxlDecoderProcessInput(probe) == JXL_DEC_BASIC_INFO &&
        JxlDecoderGetBasicInfo(probe, &info) == JXL_DEC_SUCCESS && info.alpha_bits != 0;
    if (probe) JxlDecoderDestroy(probe);
    if (!retained) goto done;
  }
  out->data = buffer;
  out->size = used;
  buffer = NULL;
  ok = 1;
done:
  free(buffer);
  JxlEncoderDestroy(enc);
  return ok;
}

int zx_check_jxl(const uint8_t *file, size_t len, const uint8_t *src,
                 size_t size, uint32_t w, uint32_t h, int depth, int associated,
                 const uint8_t *icc, size_t icc_size, int with_alpha) {
  const int fp16 = depth == 1;
  JxlDecoder *dec = JxlDecoderCreate(NULL);
  uint8_t *pixels = (uint8_t *)malloc(size);
  int ok = 0, basic = 0, color = 0, full = 0;
  JxlPixelFormat fmt = {
      4, fp16 ? JXL_TYPE_FLOAT16 : (depth ? JXL_TYPE_UINT16 : JXL_TYPE_UINT8),
      JXL_NATIVE_ENDIAN, 0};
  if (!pixels || !dec ||
      JxlDecoderSubscribeEvents(dec,
                                JXL_DEC_BASIC_INFO | JXL_DEC_COLOR_ENCODING |
                                    JXL_DEC_FULL_IMAGE) != JXL_DEC_SUCCESS ||
      JxlDecoderSetInput(dec, file, len) != JXL_DEC_SUCCESS)
    goto done;
  JxlDecoderCloseInput(dec);
  for (;;) {
    JxlDecoderStatus status = JxlDecoderProcessInput(dec);
    if (status == JXL_DEC_BASIC_INFO) {
      JxlBasicInfo b;
      basic = JxlDecoderGetBasicInfo(dec, &b) == JXL_DEC_SUCCESS &&
              b.xsize == w && b.ysize == h &&
              b.bits_per_sample == (depth ? 16u : 8u) &&
              b.exponent_bits_per_sample == (fp16 ? 5u : 0u) &&
              (with_alpha ? (b.alpha_bits == b.bits_per_sample &&
                b.alpha_exponent_bits == b.exponent_bits_per_sample &&
                b.alpha_premultiplied == associated) : b.alpha_bits == 0) &&
              (!fp16 || b.intensity_target == 80.f);
      if (!basic && getenv("ZEUXIS_TRACE"))
        fprintf(stderr,
                "JXL verify metadata: dimensions=%ux%u depth=%u/%u alpha=%u/%u "
                "assoc=%d, intensity=%f\n",
                b.xsize, b.ysize, b.bits_per_sample, b.exponent_bits_per_sample,
                b.alpha_bits, b.alpha_exponent_bits, b.alpha_premultiplied,
                b.intensity_target);
    } else if (status == JXL_DEC_COLOR_ENCODING) {
      if (icc_size) {
        size_t n = 0;
        if (JxlDecoderGetICCProfileSize(dec, JXL_COLOR_PROFILE_TARGET_ORIGINAL,
                                        &n) == JXL_DEC_SUCCESS &&
            n == icc_size) {
          uint8_t *p = (uint8_t *)malloc(n);
          color = p &&
                  JxlDecoderGetColorAsICCProfile(
                      dec, JXL_COLOR_PROFILE_TARGET_ORIGINAL, p, n) ==
                      JXL_DEC_SUCCESS &&
                  !memcmp(icc, p, n);
          free(p);
        }
      } else {
        JxlColorEncoding c;
        color = JxlDecoderGetColorAsEncodedProfile(
                    dec, JXL_COLOR_PROFILE_TARGET_ORIGINAL, &c) ==
                    JXL_DEC_SUCCESS &&
                c.primaries == JXL_PRIMARIES_SRGB &&
                c.white_point == JXL_WHITE_POINT_D65 &&
                c.transfer_function == (fp16 ? JXL_TRANSFER_FUNCTION_LINEAR
                                             : JXL_TRANSFER_FUNCTION_SRGB);
      }
    } else if (status == JXL_DEC_NEED_IMAGE_OUT_BUFFER) {
      if (JxlDecoderSetImageOutBuffer(dec, &fmt, pixels, size) !=
          JXL_DEC_SUCCESS)
        break;
    } else if (status == JXL_DEC_FULL_IMAGE)
      full = 1;
    else {
      ok = status == JXL_DEC_SUCCESS && basic && color && full &&
           (!src || !memcmp(src, pixels, size));
      if (!ok && getenv("ZEUXIS_TRACE"))
        fprintf(stderr,
                "JXL verify: status=%d metadata=%d color=%d decoded=%d\n",
                status, basic, color, full);
      break;
    }
  }
done:
  free(pixels);
  if (dec)
    JxlDecoderDestroy(dec);
  return ok;
}
