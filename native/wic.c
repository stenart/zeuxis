/* SPDX-License-Identifier: MPL-2.0
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */

/* Windows Imaging Component adapters. All streams and transformed pixels are
   memory-backed; the caller initializes COM for the capture worker. */
#define COBJMACROS
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <wincodec.h>
#include <windows.h>

typedef struct {
  uint8_t *data;
  size_t size;
} Bytes;
#define CHECK(call)                                                            \
  do {                                                                         \
    hr = (call);                                                               \
    if (FAILED(hr))                                                            \
      goto done;                                                               \
  } while (0)
#define RELEASE(p)                                                             \
  do {                                                                         \
    if (p)                                                                     \
      IUnknown_Release((IUnknown *)(p));                                       \
  } while (0)

static HRESULT factory(IWICImagingFactory **out) {
  return CoCreateInstance(&CLSID_WICImagingFactory, NULL, CLSCTX_INPROC_SERVER,
                          &IID_IWICImagingFactory, (void **)out);
}

/* Transform straight RGBA16 so unassociation and ICC conversion do not
   quantize colors to 8 bits ahead of the requested output depth. */
HRESULT zx_to_srgb(const uint8_t *rgba, UINT w, UINT h, const uint8_t *icc,
                   UINT icc_size, uint8_t *result) {
  HRESULT hr;
  IWICImagingFactory *fac = NULL;
  IWICColorContext *src = NULL, *dst = NULL;
  IWICBitmap *bitmap = NULL;
  IWICColorTransform *transform = NULL;
  if (!w || !h || (uint64_t)w * h * 8 > UINT_MAX)
    return E_INVALIDARG;
  CHECK(factory(&fac));
  CHECK(IWICImagingFactory_CreateColorContext(fac, &src));
  CHECK(IWICColorContext_InitializeFromMemory(src, (BYTE *)icc, icc_size));
  CHECK(IWICImagingFactory_CreateColorContext(fac, &dst));
  CHECK(IWICColorContext_InitializeFromExifColorSpace(dst, 1));
  CHECK(IWICImagingFactory_CreateBitmapFromMemory(
      fac, w, h, &GUID_WICPixelFormat64bppRGBA, w * 8, w * h * 8, (BYTE *)rgba,
      &bitmap));
  CHECK(IWICImagingFactory_CreateColorTransformer(fac, &transform));
  CHECK(IWICColorTransform_Initialize(transform, (IWICBitmapSource *)bitmap,
                                      src, dst, &GUID_WICPixelFormat64bppRGBA));
  CHECK(
      IWICColorTransform_CopyPixels(transform, NULL, w * 8, w * h * 8, result));
done:
  RELEASE(transform);
  RELEASE(bitmap);
  RELEASE(dst);
  RELEASE(src);
  RELEASE(fac);
  return hr;
}

HRESULT zx_jpeg(const uint8_t *bgr, UINT w, UINT h, UINT quality,
                BYTE subsampling, const uint8_t *icc, UINT icc_size,
                Bytes *out) {
  HRESULT hr;
  IWICImagingFactory *fac = NULL;
  IWICBitmapEncoder *encoder = NULL;
  IWICBitmapFrameEncode *frame = NULL;
  IWICColorContext *profile = NULL;
  IStream *stream = NULL;
  IPropertyBag2 *options = NULL;
  WICPixelFormatGUID format = GUID_WICPixelFormat24bppBGR;
  PROPBAG2 properties[2] = {0};
  VARIANT values[2] = {0};
  STATSTG stat;
  HGLOBAL memory;
  if (!w || !h || (uint64_t)w * h * 3 > UINT_MAX)
    return E_INVALIDARG;
  CHECK(factory(&fac));
  CHECK(CreateStreamOnHGlobal(NULL, TRUE, &stream));
  CHECK(IWICImagingFactory_CreateEncoder(fac, &GUID_ContainerFormatJpeg, NULL,
                                         &encoder));
  CHECK(IWICBitmapEncoder_Initialize(encoder, stream, WICBitmapEncoderNoCache));
  CHECK(IWICBitmapEncoder_CreateNewFrame(encoder, &frame, &options));
  properties[0].pstrName = L"ImageQuality";
  values[0].vt = VT_R4;
  values[0].fltVal = (float)quality / 100.0f;
  properties[1].pstrName = L"JpegYCrCbSubsampling";
  values[1].vt = VT_UI1;
  values[1].bVal = subsampling;
  CHECK(IPropertyBag2_Write(options, 2, properties, values));
  CHECK(IWICBitmapFrameEncode_Initialize(frame, options));
  CHECK(IWICBitmapFrameEncode_SetSize(frame, w, h));
  CHECK(IWICBitmapFrameEncode_SetPixelFormat(frame, &format));
  if (!IsEqualGUID(&format, &GUID_WICPixelFormat24bppBGR)) {
    hr = E_FAIL;
    goto done;
  }
  if (icc_size) {
    CHECK(IWICImagingFactory_CreateColorContext(fac, &profile));
    CHECK(
        IWICColorContext_InitializeFromMemory(profile, (BYTE *)icc, icc_size));
    CHECK(IWICBitmapFrameEncode_SetColorContexts(frame, 1, &profile));
  }
  CHECK(IWICBitmapFrameEncode_WritePixels(frame, h, w * 3, w * h * 3,
                                          (BYTE *)bgr));
  CHECK(IWICBitmapFrameEncode_Commit(frame));
  CHECK(IWICBitmapEncoder_Commit(encoder));
  CHECK(IStream_Stat(stream, &stat, STATFLAG_NONAME));
  CHECK(GetHGlobalFromStream(stream, &memory));
  if (stat.cbSize.QuadPart > SIZE_MAX ||
      stat.cbSize.QuadPart > GlobalSize(memory)) {
    hr = E_FAIL;
    goto done;
  }
  out->size = (size_t)stat.cbSize.QuadPart;
  const void *data = GlobalLock(memory);
  if (!data) {
    hr = E_OUTOFMEMORY;
    goto done;
  }
  out->data = (uint8_t *)malloc(out->size);
  if (out->data)
    memcpy(out->data, data, out->size);
  else
    hr = E_OUTOFMEMORY;
  GlobalUnlock(memory);
done:
  RELEASE(profile);
  RELEASE(options);
  RELEASE(frame);
  RELEASE(encoder);
  RELEASE(stream);
  RELEASE(fac);
  return hr;
}

HRESULT zx_read_jpeg(const uint8_t *data, UINT size, UINT w, UINT h,
                     const uint8_t *icc, UINT icc_size) {
  HRESULT hr;
  IWICImagingFactory *fac = NULL;
  IWICStream *stream = NULL;
  IWICBitmapDecoder *decoder = NULL;
  IWICBitmapFrameDecode *frame = NULL;
  IWICFormatConverter *converter = NULL;
  IWICColorContext *profile = NULL;
  UINT width, height;
  BYTE *row = NULL;
  BYTE *profile_bytes = NULL;
  CHECK(factory(&fac));
  CHECK(IWICImagingFactory_CreateStream(fac, &stream));
  CHECK(IWICStream_InitializeFromMemory(stream, (BYTE *)data, size));
  CHECK(IWICImagingFactory_CreateDecoderFromStream(
      fac, (IStream *)stream, NULL, WICDecodeMetadataCacheOnDemand, &decoder));
  CHECK(IWICBitmapDecoder_GetFrame(decoder, 0, &frame));
  if (icc_size) {
    UINT count = 0, bytes = 0;
    CHECK(IWICImagingFactory_CreateColorContext(fac, &profile));
    CHECK(IWICBitmapFrameDecode_GetColorContexts(frame, 1, &profile, &count));
    if (count != 1) {
      hr = E_FAIL;
      goto done;
    }
    profile_bytes = (BYTE *)malloc(icc_size);
    if (!profile_bytes) {
      hr = E_OUTOFMEMORY;
      goto done;
    }
    CHECK(IWICColorContext_GetProfileBytes(profile, icc_size, profile_bytes,
                                           &bytes));
    if (bytes != icc_size || memcmp(icc, profile_bytes, icc_size) != 0) {
      hr = E_FAIL;
      goto done;
    }
  }
  CHECK(IWICBitmapFrameDecode_GetSize(frame, &width, &height));
  if (!w || width != w || height != h || w > INT_MAX / 3 || h > INT_MAX) {
    hr = E_INVALIDARG;
    goto done;
  }
  CHECK(IWICImagingFactory_CreateFormatConverter(fac, &converter));
  CHECK(IWICFormatConverter_Initialize(
      converter, (IWICBitmapSource *)frame, &GUID_WICPixelFormat24bppBGR,
      WICBitmapDitherTypeNone, NULL, 0, WICBitmapPaletteTypeCustom));
  row = (BYTE *)malloc((size_t)w * 3);
  if (!row) {
    hr = E_OUTOFMEMORY;
    goto done;
  }
  for (UINT y = 0; y < h; y++) {
    WICRect rect = {0, (INT)y, (INT)w, 1};
    CHECK(IWICFormatConverter_CopyPixels(converter, &rect, w * 3, w * 3, row));
  }
done:
  free(profile_bytes);
  free(row);
  RELEASE(profile);
  RELEASE(converter);
  RELEASE(frame);
  RELEASE(decoder);
  RELEASE(stream);
  RELEASE(fac);
  return hr;
}
