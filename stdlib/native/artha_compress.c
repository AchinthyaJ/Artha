/*
 * Artha Standard Library — zlib Compression Shim (artha_compress.c)
 *
 * Wraps zlib / zlib-ng for raw DEFLATE, zlib, and gzip compression and
 * streaming/bounded decompression (defends against decompression bombs).
 */

#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <zlib.h>

#define ARTHA_COMP_OK          0
#define ARTHA_COMP_ERR_INVALID -1
#define ARTHA_COMP_ERR_LIMIT   -2
#define ARTHA_COMP_ERR_DATA    -3
#define ARTHA_COMP_ERR_OOM     -4
#define ARTHA_COMP_ERR_IO      -5

/* format: 0 = raw deflate, 1 = zlib, 2 = gzip */
static int window_bits_for_format(int32_t format) {
    if (format == 0) return -MAX_WBITS;
    if (format == 1) return MAX_WBITS;
    if (format == 2) return MAX_WBITS + 16;
    return 0;
}

uint32_t artha_crc32(uint32_t crc, const uint8_t *buf, size_t len) {
    if (!buf && len > 0) return crc;
    /* Process in chunks to avoid uInt truncation on large buffers. */
    uLong c = (uLong)crc;
    size_t off = 0;
    while (off < len) {
        size_t chunk = len - off;
        if (chunk > (size_t)UINT32_MAX) chunk = (size_t)UINT32_MAX;
        c = crc32(c, buf + off, (uInt)chunk);
        off += chunk;
    }
    return (uint32_t)c;
}

/* One-shot compress into caller-provided buffer (or query via *out_len). */
int32_t artha_compress_buf(
    const uint8_t *src, size_t src_len,
    uint8_t *dst, size_t dst_cap,
    size_t *out_len, int32_t level, int32_t format)
{
    if (!out_len || (!src && src_len > 0) || (!dst && dst_cap > 0)) {
        return ARTHA_COMP_ERR_INVALID;
    }
    int wb = window_bits_for_format(format);
    if (wb == 0) return ARTHA_COMP_ERR_INVALID;
    if (level < -1 || level > 9) return ARTHA_COMP_ERR_INVALID;

    z_stream strm;
    memset(&strm, 0, sizeof(strm));
    int rc = deflateInit2(&strm, level, Z_DEFLATED, wb, 8, Z_DEFAULT_STRATEGY);
    if (rc != Z_OK) {
        return (rc == Z_MEM_ERROR) ? ARTHA_COMP_ERR_OOM : ARTHA_COMP_ERR_IO;
    }

    size_t in_off = 0;
    size_t out_off = 0;
    int flush = Z_NO_FLUSH;
    for (;;) {
        if (strm.avail_in == 0) {
            size_t rem = src_len - in_off;
            uInt take = (rem > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)rem;
            strm.next_in = (Bytef *)(src + in_off);
            strm.avail_in = take;
            in_off += take;
            flush = (in_off >= src_len) ? Z_FINISH : Z_NO_FLUSH;
        }
        size_t orem = dst_cap - out_off;
        if (orem == 0) {
            deflateEnd(&strm);
            return ARTHA_COMP_ERR_LIMIT;
        }
        uInt ocap = (orem > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)orem;
        strm.next_out = dst + out_off;
        strm.avail_out = ocap;
        rc = deflate(&strm, flush);
        out_off += (size_t)(ocap - strm.avail_out);
        if (rc == Z_STREAM_END) {
            break;
        }
        if (rc != Z_OK) {
            deflateEnd(&strm);
            return (rc == Z_MEM_ERROR) ? ARTHA_COMP_ERR_OOM : ARTHA_COMP_ERR_IO;
        }
    }
    deflateEnd(&strm);
    *out_len = out_off;
    return ARTHA_COMP_OK;
}

/* One-shot bounded decompress into caller-provided buffer. */
int32_t artha_decompress_buf(
    const uint8_t *src, size_t src_len,
    uint8_t *dst, size_t dst_cap,
    size_t *out_len, int32_t format)
{
    if (!out_len || (!src && src_len > 0) || (!dst && dst_cap > 0)) {
        return ARTHA_COMP_ERR_INVALID;
    }
    int wb = window_bits_for_format(format);
    if (wb == 0) return ARTHA_COMP_ERR_INVALID;

    z_stream strm;
    memset(&strm, 0, sizeof(strm));
    int rc = inflateInit2(&strm, wb);
    if (rc != Z_OK) {
        return (rc == Z_MEM_ERROR) ? ARTHA_COMP_ERR_OOM : ARTHA_COMP_ERR_IO;
    }

    size_t in_off = 0;
    size_t out_off = 0;
    for (;;) {
        if (strm.avail_in == 0 && in_off < src_len) {
            size_t rem = src_len - in_off;
            uInt take = (rem > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)rem;
            strm.next_in = (Bytef *)(src + in_off);
            strm.avail_in = take;
            in_off += take;
        }
        size_t orem = dst_cap - out_off;
        uInt ocap = (orem > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)orem;
        uint8_t probe = 0;
        strm.next_out = (ocap > 0) ? (dst + out_off) : &probe;
        strm.avail_out = (ocap > 0) ? ocap : 1u;
        rc = inflate(&strm, Z_NO_FLUSH);
        if (ocap > 0) {
            out_off += (size_t)(ocap - strm.avail_out);
        } else if (strm.avail_out == 0) {
            inflateEnd(&strm);
            return ARTHA_COMP_ERR_LIMIT;
        }
        if (rc == Z_STREAM_END) {
            break;
        }
        if (rc == Z_BUF_ERROR && in_off >= src_len) {
            inflateEnd(&strm);
            return ARTHA_COMP_ERR_DATA;
        }
        if (rc != Z_OK) {
            inflateEnd(&strm);
            if (rc == Z_MEM_ERROR) return ARTHA_COMP_ERR_OOM;
            return ARTHA_COMP_ERR_DATA;
        }
    }
    inflateEnd(&strm);
    *out_len = out_off;
    return ARTHA_COMP_OK;
}

/* Streaming deflate handle */
typedef struct ArthaDeflater {
    z_stream strm;
    int active;
} ArthaDeflater;

void *artha_deflater_new(int32_t level, int32_t format, int32_t *out_err) {
    int wb = window_bits_for_format(format);
    if (wb == 0 || level < -1 || level > 9) {
        if (out_err) *out_err = ARTHA_COMP_ERR_INVALID;
        return NULL;
    }
    ArthaDeflater *d = (ArthaDeflater *)calloc(1, sizeof(ArthaDeflater));
    if (!d) {
        if (out_err) *out_err = ARTHA_COMP_ERR_OOM;
        return NULL;
    }
    int rc = deflateInit2(&d->strm, level, Z_DEFLATED, wb, 8, Z_DEFAULT_STRATEGY);
    if (rc != Z_OK) {
        free(d);
        if (out_err) *out_err = (rc == Z_MEM_ERROR) ? ARTHA_COMP_ERR_OOM : ARTHA_COMP_ERR_IO;
        return NULL;
    }
    d->active = 1;
    if (out_err) *out_err = ARTHA_COMP_OK;
    return d;
}

int32_t artha_deflater_step(
    void *handle,
    const uint8_t *src, size_t src_len, size_t *consumed,
    uint8_t *dst, size_t dst_cap, size_t *produced,
    int32_t finish, int32_t *out_done)
{
    ArthaDeflater *d = (ArthaDeflater *)handle;
    if (!d || !d->active || !consumed || !produced || !out_done) return ARTHA_COMP_ERR_INVALID;
    uInt in_take = (src_len > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)src_len;
    uInt out_take = (dst_cap > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)dst_cap;
    d->strm.next_in = (Bytef *)src;
    d->strm.avail_in = in_take;
    d->strm.next_out = dst;
    d->strm.avail_out = out_take;
    int rc = deflate(&d->strm, finish ? Z_FINISH : Z_NO_FLUSH);
    *consumed = (size_t)(in_take - d->strm.avail_in);
    *produced = (size_t)(out_take - d->strm.avail_out);
    *out_done = (rc == Z_STREAM_END) ? 1 : 0;
    if (rc == Z_OK || rc == Z_STREAM_END || rc == Z_BUF_ERROR) return ARTHA_COMP_OK;
    return ARTHA_COMP_ERR_IO;
}

void artha_deflater_free(void *handle) {
    ArthaDeflater *d = (ArthaDeflater *)handle;
    if (!d) return;
    if (d->active) deflateEnd(&d->strm);
    free(d);
}

/* Streaming inflate handle with built-in max output enforcement */
typedef struct ArthaInflater {
    z_stream strm;
    uint64_t total_out;
    uint64_t max_out;
    int active;
} ArthaInflater;

void *artha_inflater_new(int32_t format, uint64_t max_out, int32_t *out_err) {
    int wb = window_bits_for_format(format);
    if (wb == 0) {
        if (out_err) *out_err = ARTHA_COMP_ERR_INVALID;
        return NULL;
    }
    ArthaInflater *inf = (ArthaInflater *)calloc(1, sizeof(ArthaInflater));
    if (!inf) {
        if (out_err) *out_err = ARTHA_COMP_ERR_OOM;
        return NULL;
    }
    int rc = inflateInit2(&inf->strm, wb);
    if (rc != Z_OK) {
        free(inf);
        if (out_err) *out_err = (rc == Z_MEM_ERROR) ? ARTHA_COMP_ERR_OOM : ARTHA_COMP_ERR_IO;
        return NULL;
    }
    inf->max_out = max_out;
    inf->active = 1;
    if (out_err) *out_err = ARTHA_COMP_OK;
    return inf;
}

int32_t artha_inflater_step(
    void *handle,
    const uint8_t *src, size_t src_len, size_t *consumed,
    uint8_t *dst, size_t dst_cap, size_t *produced,
    int32_t *out_done)
{
    ArthaInflater *inf = (ArthaInflater *)handle;
    if (!inf || !inf->active || !consumed || !produced || !out_done) return ARTHA_COMP_ERR_INVALID;
    uInt in_take = (src_len > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)src_len;
    size_t allow = dst_cap;
    if (inf->max_out > 0) {
        if (inf->total_out >= inf->max_out) {
            uint8_t probe = 0;
            inf->strm.next_in = (Bytef *)src;
            inf->strm.avail_in = in_take;
            inf->strm.next_out = &probe;
            inf->strm.avail_out = 1;
            int rc = inflate(&inf->strm, Z_NO_FLUSH);
            *consumed = (size_t)(in_take - inf->strm.avail_in);
            *produced = 0;
            if (rc == Z_STREAM_END && inf->strm.avail_out == 1) {
                *out_done = 1;
                return ARTHA_COMP_OK;
            }
            if (inf->strm.avail_out == 0) return ARTHA_COMP_ERR_LIMIT;
            if (rc == Z_OK || rc == Z_BUF_ERROR) {
                *out_done = 0;
                return ARTHA_COMP_OK;
            }
            return ARTHA_COMP_ERR_DATA;
        }
        uint64_t rem = inf->max_out - inf->total_out;
        if (rem < (uint64_t)allow) allow = (size_t)rem;
    }
    uInt out_take = (allow > (size_t)UINT32_MAX) ? UINT32_MAX : (uInt)allow;
    inf->strm.next_in = (Bytef *)src;
    inf->strm.avail_in = in_take;
    inf->strm.next_out = dst;
    inf->strm.avail_out = out_take;
    int rc = inflate(&inf->strm, Z_NO_FLUSH);
    *consumed = (size_t)(in_take - inf->strm.avail_in);
    *produced = (size_t)(out_take - inf->strm.avail_out);
    inf->total_out += (uint64_t)(*produced);
    *out_done = (rc == Z_STREAM_END) ? 1 : 0;
    if (rc == Z_OK || rc == Z_STREAM_END || rc == Z_BUF_ERROR) return ARTHA_COMP_OK;
    return ARTHA_COMP_ERR_DATA;
}

void artha_inflater_free(void *handle) {
    ArthaInflater *inf = (ArthaInflater *)handle;
    if (!inf) return;
    if (inf->active) inflateEnd(&inf->strm);
    free(inf);
}
