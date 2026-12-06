/* Yashy-facing shim over the vendored Monocypher sources.
 *
 * The generated program passes and returns Yashy strings, whose C shape is
 * `yashy_str`. Keeping that boundary here means the Yashy wrapper never has
 * to name a raw byte pointer or a C allocation. Every returned string is a
 * fresh Yashy string the caller owns; a failure is reported by a separate
 * status function, never by an empty or zero value.
 *
 * Monocypher supplies the S-boxes, field arithmetic, constant-time tag checks
 * and key derivation. This file only moves bytes between Yashy strings and
 * those functions, and spells the hex form the Yashy API uses.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "monocypher.h"
#include "optional/monocypher-ed25519.h"
#include "sha3/sha3.h"
#include "zstd/zstd.h"

/* The driver compiles link inputs without the runtime include path, so the
 * string ABI facts the shim needs are stated here. The shim holds pointers and
 * reads them through the runtime's accessors, so the record stays opaque: its
 * layout, including the inline buffer a short string uses, lives in
 * `crates/yashy-runtime/runtime.c` and is not copied here. */
typedef struct yashy_str yashy_str;

extern yashy_str *yashy_str_from_bytes(const uint8_t *bytes, long long len);
extern long long yashy_str_len(const yashy_str *s);
extern const char *yashy_str_ptr(const yashy_str *s);

static int yashy_hex_value(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static const char yashy_hex_digits[] = "0123456789abcdef";

static yashy_str *yashy_hex_string(const uint8_t *bytes, size_t len) {
    char *out = (char *)malloc(len * 2 + 1);
    if (out == NULL) return NULL;
    for (size_t i = 0; i < len; i++) {
        out[i * 2] = yashy_hex_digits[bytes[i] >> 4];
        out[i * 2 + 1] = yashy_hex_digits[bytes[i] & 15];
    }
    out[len * 2] = '\0';
    yashy_str *result = yashy_str_from_bytes((const uint8_t *)out, (long long)(len * 2));
    free(out);
    return result;
}

/* Failure sentinel for the compress/decompress entry points: a
 * lone "!" can never be a valid hex answer, so wrappers can tell
 * failure from a legitimately empty plaintext (which answers "").
 * Returning NULL instead would materialize as an empty Yashy
 * string at the FFI boundary and read back as success. */
static yashy_str *yashy_crypto_fail(void) {
    return yashy_str_from_bytes((const uint8_t *)"!", 1);
}

/* Decode a fixed-width hex string into `out`, returning 1 only on a
 * well-formed input of exactly `len` bytes. */
static int yashy_hex_bytes(const yashy_str *text, uint8_t *out, size_t len) {
    if (text == NULL) return 0;
    long long size = yashy_str_len(text);
    if (size != (long long)(len * 2)) return 0;
    const char *data = yashy_str_ptr(text);
    for (size_t i = 0; i < len; i++) {
        int high = yashy_hex_value(data[i * 2]);
        int low = yashy_hex_value(data[i * 2 + 1]);
        if (high < 0 || low < 0) return 0;
        out[i] = (uint8_t)((high << 4) | low);
    }
    return 1;
}

/* Decode a variable-length hex string into a fresh byte buffer. */
static uint8_t *yashy_hex_alloc(const yashy_str *text, size_t *out_len) {
    if (text == NULL) return NULL;
    long long size = yashy_str_len(text);
    if (size <= 0 || size % 2 != 0) return NULL;
    uint8_t *bytes = (uint8_t *)malloc((size_t)(size / 2));
    if (bytes == NULL) return NULL;
    if (!yashy_hex_bytes(text, bytes, (size_t)(size / 2))) {
        free(bytes);
        return NULL;
    }
    *out_len = (size_t)(size / 2);
    return bytes;
}

static size_t yashy_text_size(const yashy_str *text) {
    return text == NULL ? 0 : (size_t)yashy_str_len(text);
}

static const uint8_t *yashy_text_data(const yashy_str *text) {
    return (const uint8_t *)(text == NULL ? NULL : yashy_str_ptr(text));
}

/* A C failure is a null string. The wrapper asks this before it turns the
 * answer into `Ok`, so a sentinel never crosses into Yashy. */
int yashy_crypto_ok(const yashy_str *value) {
    return value != NULL;
}

int yashy_crypto_valid_any_hex(const yashy_str *text) {
    if (text == NULL || yashy_str_len(text) <= 0 || yashy_str_len(text) % 2 != 0) return 0;
    const char *data = yashy_str_ptr(text);
    for (long long i = 0; i < yashy_str_len(text); i++) {
        if (yashy_hex_value(data[i]) < 0) return 0;
    }
    return 1;
}

int yashy_crypto_valid_hex(const yashy_str *text, long long bytes) {
    if (bytes <= 0 || text == NULL || yashy_str_len(text) != bytes * 2) return 0;
    const char *data = yashy_str_ptr(text);
    for (long long i = 0; i < bytes * 2; i++) {
        if (yashy_hex_value(data[i]) < 0) return 0;
    }
    return 1;
}

/* ---- Hashes and key derivation ------------------------------------------- */

yashy_str *yashy_crypto_sha512_hex(const yashy_str *message) {
    uint8_t digest[64];
    crypto_sha512(digest, yashy_text_data(message), yashy_text_size(message));
    return yashy_hex_string(digest, sizeof digest);
}

yashy_str *yashy_crypto_sha3_256_hex(const yashy_str *message) {
    uint8_t digest[32];
    sha3(yashy_text_data(message), yashy_text_size(message), digest, sizeof digest);
    return yashy_hex_string(digest, sizeof digest);
}

yashy_str *yashy_crypto_hmac_sha512_hex(const yashy_str *key, const yashy_str *message) {
    size_t key_size = 0;
    uint8_t *key_bytes = yashy_hex_alloc(key, &key_size);
    if (key_bytes == NULL) return NULL;
    uint8_t mac[64];
    crypto_sha512_hmac(mac, key_bytes, key_size,
                       yashy_text_data(message), yashy_text_size(message));
    yashy_str *result = yashy_hex_string(mac, sizeof mac);
    crypto_wipe(key_bytes, key_size);
    free(key_bytes);
    return result;
}

yashy_str *yashy_crypto_hkdf_sha512_hex(const yashy_str *ikm, const yashy_str *salt,
                                        const yashy_str *info, long long length) {
    if (length <= 0 || length > 256) return NULL;
    uint8_t *okm = (uint8_t *)malloc((size_t)length);
    if (okm == NULL) return NULL;
    size_t ikm_size = 0, salt_size = 0, info_size = 0;
    uint8_t *ikm_bytes = yashy_hex_alloc(ikm, &ikm_size);
    uint8_t *salt_bytes = yashy_hex_alloc(salt, &salt_size);
    uint8_t *info_bytes = yashy_hex_alloc(info, &info_size);
    if (ikm_bytes == NULL || salt_bytes == NULL || info_bytes == NULL) {
        free(ikm_bytes);
        free(salt_bytes);
        free(info_bytes);
        free(okm);
        return NULL;
    }
    crypto_sha512_hkdf(okm, (size_t)length, ikm_bytes, ikm_size,
                       salt_bytes, salt_size, info_bytes, info_size);
    yashy_str *result = yashy_hex_string(okm, (size_t)length);
    crypto_wipe(ikm_bytes, ikm_size);
    free(ikm_bytes);
    free(salt_bytes);
    free(info_bytes);
    free(okm);
    return result;
}

/* Argon2id (RFC 9106) over the password bytes with a hex-decoded salt.
 * Parameters are validated before any allocation: lanes and passes are
 * bounded, memory is at least 8 KiB per lane and at most 1 GiB, and the
 * tag length follows the RFC floor of 4 bytes (64 recommended max here).
 * The work area is freed (and the decoded salt wiped) on every path. */
yashy_str *yashy_crypto_argon2id_hex(const yashy_str *password, const yashy_str *salt_hex,
                                     long long iterations, long long lanes,
                                     long long memory_kib, long long hash_len) {
    if (iterations < 1 || iterations > 1000000 || lanes < 1 || lanes > 1024 ||
        memory_kib < 8 * lanes || memory_kib > 1048576 ||
        hash_len < 4 || hash_len > 64) {
        return NULL;
    }
    size_t salt_size = 0;
    uint8_t *salt = yashy_hex_alloc(salt_hex, &salt_size);
    if (salt == NULL) return NULL;
    uint8_t *hash = (uint8_t *)malloc((size_t)hash_len);
    void *work = malloc((size_t)memory_kib * 1024);
    if (hash == NULL || work == NULL) {
        free(hash);
        free(work);
        crypto_wipe(salt, salt_size);
        free(salt);
        return NULL;
    }
    long long pass_len = password == NULL ? 0 : yashy_str_len(password);
    const uint8_t *pass = pass_len > 0 ? (const uint8_t *)yashy_str_ptr(password)
                                       : (const uint8_t *)"";
    crypto_argon2_config config;
    config.algorithm = CRYPTO_ARGON2_ID;
    config.nb_blocks = (uint32_t)memory_kib;
    config.nb_passes = (uint32_t)iterations;
    config.nb_lanes = (uint32_t)lanes;
    crypto_argon2_inputs inputs;
    inputs.pass = pass;
    inputs.salt = salt;
    inputs.pass_size = (uint32_t)pass_len;
    inputs.salt_size = (uint32_t)salt_size;
    crypto_argon2(hash, (uint32_t)hash_len, work, config, inputs,
                  crypto_argon2_no_extras);
    yashy_str *result = yashy_hex_string(hash, (size_t)hash_len);
    crypto_wipe(salt, salt_size);
    free(salt);
    crypto_wipe(hash, (size_t)hash_len);
    free(hash);
    free(work);
    return result;
}

/* SHA-1 (FIPS 180-1), for the one protocol that still names it: the
 * WebSocket handshake accept key. Collision-broken and never used here
 * to protect data. The message is the string's raw bytes. */
static uint32_t yashy_rol32(uint32_t value, int bits) {
    return (value << bits) | (value >> (32 - bits));
}

static int yashy_sha1(const uint8_t *data, size_t len, uint8_t out[20]) {
    uint32_t h[5] = {0x67452301u, 0xEFCDAB89u, 0x98BADCFEu, 0x10325476u, 0xC3D2E1F0u};
    size_t padded = len + 1;
    while (padded % 64 != 56) padded++;
    padded += 8;
    uint8_t *buf = (uint8_t *)calloc(padded, 1);
    if (buf == NULL) return 0;
    if (len > 0) memcpy(buf, data, len);
    buf[len] = 0x80;
    uint64_t bitlen = (uint64_t)len * 8;
    for (int i = 0; i < 8; i++) {
        buf[padded - 1 - i] = (uint8_t)(bitlen >> (i * 8));
    }
    for (size_t base = 0; base < padded; base += 64) {
        uint32_t w[80];
        for (int i = 0; i < 16; i++) {
            w[i] = ((uint32_t)buf[base + i * 4] << 24)
                 | ((uint32_t)buf[base + i * 4 + 1] << 16)
                 | ((uint32_t)buf[base + i * 4 + 2] << 8)
                 | (uint32_t)buf[base + i * 4 + 3];
        }
        for (int i = 16; i < 80; i++) {
            w[i] = yashy_rol32(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
        }
        uint32_t a = h[0], b = h[1], c = h[2], d = h[3], e = h[4];
        for (int i = 0; i < 80; i++) {
            uint32_t f, k;
            if (i < 20) {
                f = (b & c) | (~b & d);
                k = 0x5A827999u;
            } else if (i < 40) {
                f = b ^ c ^ d;
                k = 0x6ED9EBA1u;
            } else if (i < 60) {
                f = (b & c) | (b & d) | (c & d);
                k = 0x8F1BBCDCu;
            } else {
                f = b ^ c ^ d;
                k = 0xCA62C1D6u;
            }
            uint32_t temp = yashy_rol32(a, 5) + f + e + k + w[i];
            e = d;
            d = c;
            c = yashy_rol32(b, 30);
            b = a;
            a = temp;
        }
        h[0] += a;
        h[1] += b;
        h[2] += c;
        h[3] += d;
        h[4] += e;
    }
    free(buf);
    for (int i = 0; i < 5; i++) {
        out[i * 4] = (uint8_t)(h[i] >> 24);
        out[i * 4 + 1] = (uint8_t)(h[i] >> 16);
        out[i * 4 + 2] = (uint8_t)(h[i] >> 8);
        out[i * 4 + 3] = (uint8_t)h[i];
    }
    return 1;
}

yashy_str *yashy_crypto_sha1_hex(const yashy_str *message) {
    size_t len = message == NULL ? 0 : (size_t)yashy_str_len(message);
    const uint8_t *data = len > 0 ? (const uint8_t *)yashy_str_ptr(message)
                                  : (const uint8_t *)"";
    uint8_t digest[20];
    if (!yashy_sha1(data, len, digest)) return NULL;
    return yashy_hex_string(digest, sizeof(digest));
}

/* ---- Compression (miniz) ------------------------------------------------- */

/* miniz.c is compiled from its own upstream source; these are its public
 * zlib-compatible entry points. `unsigned long` is deliberate: miniz uses it
 * for lengths on every target, including LLP64 Windows. */
typedef unsigned long mz_ulong;
extern int mz_compress2(unsigned char *dest, mz_ulong *dest_len,
                        const unsigned char *source, mz_ulong source_len, int level);
extern mz_ulong mz_compressBound(mz_ulong source_len);
extern int mz_uncompress(unsigned char *dest, mz_ulong *dest_len,
                         const unsigned char *source, mz_ulong source_len);
extern mz_ulong mz_crc32(mz_ulong crc, const unsigned char *ptr, size_t len);
extern void *tdefl_compress_mem_to_heap(const void *src, size_t src_len,
                                        size_t *out_len, int flags);
extern void *tinfl_decompress_mem_to_heap(const void *src, size_t src_len,
                                          size_t *out_len, int flags);

yashy_str *yashy_compress_zlib_hex(const yashy_str *plain_hex, int level) {
    size_t plain_size = 0;
    uint8_t *plain = NULL;
    if (plain_hex != NULL && yashy_str_len(plain_hex) == 0) {
        plain = (uint8_t *)malloc(1); /* empty input is still a value */
    } else {
        plain = yashy_hex_alloc(plain_hex, &plain_size);
    }
    if (plain == NULL) return yashy_crypto_fail();
    if (level < 0 || level > 9) level = 6;
    mz_ulong bound = mz_compressBound((mz_ulong)plain_size);
    uint8_t *packed = (uint8_t *)malloc((size_t)bound + 1);
    if (packed == NULL) {
        free(plain);
        return yashy_crypto_fail();
    }
    mz_ulong packed_size = bound;
    int ok = mz_compress2(packed, &packed_size, plain, (mz_ulong)plain_size, level);
    yashy_str *result = ok == 0 ? yashy_hex_string(packed, (size_t)packed_size) : NULL;
    free(packed);
    free(plain);
    return result;
}

yashy_str *yashy_decompress_zlib_hex(const yashy_str *packed_hex, long long max_bytes) {
    if (max_bytes <= 0 || max_bytes > 64 * 1024 * 1024) return yashy_crypto_fail();
    size_t packed_size = 0;
    uint8_t *packed = yashy_hex_alloc(packed_hex, &packed_size);
    if (packed == NULL) return yashy_crypto_fail();
    uint8_t *plain = (uint8_t *)malloc((size_t)max_bytes + 1);
    if (plain == NULL) {
        free(packed);
        return yashy_crypto_fail();
    }
    mz_ulong plain_size = (mz_ulong)max_bytes;
    int ok = mz_uncompress(plain, &plain_size, packed, (mz_ulong)packed_size);
    yashy_str *result = ok == 0 ? yashy_hex_string(plain, (size_t)plain_size) : NULL;
    free(plain);
    free(packed);
    return result;
}

/* ---- Zstandard ----------------------------------------------------------- */

yashy_str *yashy_compress_zstd_hex(const yashy_str *plain_hex, int level) {
    size_t plain_size = 0;
    uint8_t *plain = NULL;
    if (plain_hex != NULL && yashy_str_len(plain_hex) == 0) {
        plain = (uint8_t *)malloc(1);
    } else {
        plain = yashy_hex_alloc(plain_hex, &plain_size);
    }
    if (plain == NULL) return yashy_crypto_fail();
    if (level < 1 || level > 22) level = 3;
    size_t bound = ZSTD_compressBound(plain_size);
    uint8_t *packed = (uint8_t *)malloc(bound + 1);
    if (packed == NULL) {
        free(plain);
        return yashy_crypto_fail();
    }
    size_t packed_size = ZSTD_compress(packed, bound, plain, plain_size, level);
    yashy_str *result = ZSTD_isError(packed_size) ? NULL : yashy_hex_string(packed, packed_size);
    free(packed);
    free(plain);
    return result;
}

yashy_str *yashy_decompress_zstd_hex(const yashy_str *packed_hex, long long max_bytes) {
    if (max_bytes <= 0 || max_bytes > 64 * 1024 * 1024) return yashy_crypto_fail();
    size_t packed_size = 0;
    uint8_t *packed = yashy_hex_alloc(packed_hex, &packed_size);
    if (packed == NULL) return yashy_crypto_fail();
    unsigned long long declared = ZSTD_getFrameContentSize(packed, packed_size);
    if (declared == ZSTD_CONTENTSIZE_ERROR || declared == ZSTD_CONTENTSIZE_UNKNOWN
        || declared > (unsigned long long)max_bytes) {
        free(packed);
        return yashy_crypto_fail();
    }
    uint8_t *plain = (uint8_t *)malloc((size_t)declared + 1);
    if (plain == NULL) {
        free(packed);
        return yashy_crypto_fail();
    }
    size_t plain_size = ZSTD_decompress(plain, (size_t)declared, packed, packed_size);
    yashy_str *result = ZSTD_isError(plain_size) || plain_size != declared
                            ? NULL
                            : yashy_hex_string(plain, plain_size);
    free(plain);
    free(packed);
    return result;
}

/* Gzip framing around miniz's raw deflate. The 10-byte header and the
 * CRC32/ISIZE footer are the gzip wrapper; the compressor and decompressor
 * are miniz. ISIZE bounds the output before any allocation happens. */
static const uint8_t yashy_gzip_header[10] = {
    0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff
};

yashy_str *yashy_compress_gzip_hex(const yashy_str *plain_hex) {
    size_t plain_size = 0;
    uint8_t *plain = NULL;
    if (plain_hex != NULL && yashy_str_len(plain_hex) == 0) {
        plain = (uint8_t *)malloc(1);
    } else {
        plain = yashy_hex_alloc(plain_hex, &plain_size);
    }
    if (plain == NULL) return yashy_crypto_fail();
    size_t deflate_size = 0;
    void *deflate = tdefl_compress_mem_to_heap(plain, plain_size, &deflate_size, 128);
    if (deflate == NULL) {
        free(plain);
        return yashy_crypto_fail();
    }
    size_t total = 10 + deflate_size + 8;
    uint8_t *out = (uint8_t *)malloc(total);
    if (out == NULL) {
        free(deflate);
        free(plain);
        return yashy_crypto_fail();
    }
    memcpy(out, yashy_gzip_header, 10);
    memcpy(out + 10, deflate, deflate_size);
    uint32_t crc = (uint32_t)mz_crc32(0, plain, plain_size);
    uint32_t size32 = (uint32_t)plain_size;
    for (int i = 0; i < 4; i++) {
        out[10 + deflate_size + i] = (uint8_t)(crc >> (i * 8));
        out[14 + deflate_size + i] = (uint8_t)(size32 >> (i * 8));
    }
    yashy_str *result = yashy_hex_string(out, total);
    free(out);
    free(deflate);
    free(plain);
    return result;
}

yashy_str *yashy_decompress_gzip_hex(const yashy_str *packed_hex, long long max_bytes) {
    if (max_bytes <= 0 || max_bytes > 64 * 1024 * 1024) return yashy_crypto_fail();
    size_t packed_size = 0;
    uint8_t *packed = yashy_hex_alloc(packed_hex, &packed_size);
    if (packed == NULL || packed_size < 18) {
        free(packed);
        return yashy_crypto_fail();
    }
    /* Magic, method and FLG must match; MTIME/XFL/OS bytes are the
     * producer's business and vary (Python writes OS=10, ours 255). */
    if (packed[0] != yashy_gzip_header[0] || packed[1] != yashy_gzip_header[1] ||
        packed[2] != yashy_gzip_header[2] || packed[3] != 0) {
        free(packed);
        return yashy_crypto_fail();
    }
    uint32_t size32 = 0;
    for (int i = 0; i < 4; i++) {
        size32 |= (uint32_t)packed[packed_size - 4 + i] << (i * 8);
    }
    if ((long long)size32 > max_bytes) {
        free(packed);
        return yashy_crypto_fail();
    }
    size_t deflate_size = packed_size - 18;
    size_t plain_size = 0;
    void *plain = tinfl_decompress_mem_to_heap(packed + 10, deflate_size, &plain_size, 0);
    if (plain == NULL || plain_size != size32) {
        free(plain);
        free(packed);
        return yashy_crypto_fail();
    }
    uint32_t crc = (uint32_t)mz_crc32(0, (const unsigned char *)plain, plain_size);
    uint32_t expected = 0;
    for (int i = 0; i < 4; i++) {
        expected |= (uint32_t)packed[10 + deflate_size + i] << (i * 8);
    }
    yashy_str *result = crc == expected ? yashy_hex_string((const uint8_t *)plain, plain_size) : NULL;
    free(plain);
    free(packed);
    return result;
}

/* ---- Ed25519 ------------------------------------------------------------- */

yashy_str *yashy_crypto_ed25519_key_pair_hex(const yashy_str *seed_hex) {
    uint8_t seed[32], secret[64], public[32];
    if (!yashy_hex_bytes(seed_hex, seed, sizeof seed)) return NULL;
    crypto_ed25519_key_pair(secret, public, seed);
    uint8_t joined[96];
    memcpy(joined, secret, sizeof secret);
    memcpy(joined + sizeof secret, public, sizeof public);
    yashy_str *result = yashy_hex_string(joined, sizeof joined);
    crypto_wipe(secret, sizeof secret);
    return result;
}

yashy_str *yashy_crypto_ed25519_sign_hex(const yashy_str *secret_hex, const yashy_str *message) {
    uint8_t secret[64], signature[64];
    if (!yashy_hex_bytes(secret_hex, secret, sizeof secret)) return NULL;
    crypto_ed25519_sign(signature, secret, yashy_text_data(message), yashy_text_size(message));
    yashy_str *result = yashy_hex_string(signature, sizeof signature);
    crypto_wipe(secret, sizeof secret);
    return result;
}

int yashy_crypto_ed25519_check_hex(const yashy_str *signature_hex,
                                   const yashy_str *public_hex,
                                   const yashy_str *message) {
    uint8_t signature[64], public[32];
    if (!yashy_hex_bytes(signature_hex, signature, sizeof signature)) return 0;
    if (!yashy_hex_bytes(public_hex, public, sizeof public)) return 0;
    return crypto_ed25519_check(signature, public, yashy_text_data(message),
                                yashy_text_size(message)) == 0;
}

/* ---- X25519 -------------------------------------------------------------- */

yashy_str *yashy_crypto_x25519_public_hex(const yashy_str *secret_hex) {
    uint8_t secret[32], public[32];
    if (!yashy_hex_bytes(secret_hex, secret, sizeof secret)) return NULL;
    crypto_x25519_public_key(public, secret);
    yashy_str *result = yashy_hex_string(public, sizeof public);
    crypto_wipe(secret, sizeof secret);
    return result;
}

yashy_str *yashy_crypto_x25519_shared_hex(const yashy_str *secret_hex,
                                          const yashy_str *public_hex) {
    uint8_t secret[32], public[32], shared[32];
    if (!yashy_hex_bytes(secret_hex, secret, sizeof secret)) return NULL;
    if (!yashy_hex_bytes(public_hex, public, sizeof public)) return NULL;
    crypto_x25519(shared, secret, public);
    yashy_str *result = yashy_hex_string(shared, sizeof shared);
    crypto_wipe(secret, sizeof secret);
    crypto_wipe(shared, sizeof shared);
    return result;
}

/* ---- ChaCha20-Poly1305 --------------------------------------------------- */

/* The hex form is a 16-byte tag followed by the ciphertext. */
static int yashy_aead_parts(const yashy_str *combined, const yashy_str *key_hex,
                            const yashy_str *nonce_hex, uint8_t *key, uint8_t *nonce,
                            uint8_t **mac, uint8_t **cipher, size_t *text_size) {
    if (!yashy_hex_bytes(key_hex, key, 32)) return 0;
    if (!yashy_hex_bytes(nonce_hex, nonce, 24)) return 0;
    long long size = yashy_text_size(combined);
    if (size < 32 || size % 2 != 0) return 0;
    *text_size = (size_t)(size / 2) - 16;
    uint8_t *bytes = (uint8_t *)malloc((size_t)(size / 2));
    if (bytes == NULL) return 0;
    if (!yashy_hex_bytes(combined, bytes, (size_t)(size / 2))) {
        free(bytes);
        return 0;
    }
    *mac = bytes;
    *cipher = bytes + 16;
    return 1;
}

yashy_str *yashy_crypto_aead_lock_hex(const yashy_str *key_hex, const yashy_str *nonce_hex,
                                      const yashy_str *ad, const yashy_str *message) {
    uint8_t key[32], nonce[24], mac[16];
    if (!yashy_hex_bytes(key_hex, key, sizeof key)) return NULL;
    if (!yashy_hex_bytes(nonce_hex, nonce, sizeof nonce)) return NULL;
    size_t text_size = yashy_text_size(message);
    uint8_t *cipher = (uint8_t *)malloc(text_size + 1);
    if (cipher == NULL) return NULL;
    crypto_aead_lock(cipher, mac, key, nonce, yashy_text_data(ad), yashy_text_size(ad),
                     yashy_text_data(message), text_size);
    uint8_t *joined = (uint8_t *)malloc(text_size + 16);
    if (joined == NULL) {
        free(cipher);
        return NULL;
    }
    memcpy(joined, mac, 16);
    memcpy(joined + 16, cipher, text_size);
    yashy_str *result = yashy_hex_string(joined, text_size + 16);
    free(joined);
    free(cipher);
    crypto_wipe(key, sizeof key);
    return result;
}

int yashy_crypto_aead_unlock_ok(const yashy_str *key_hex, const yashy_str *nonce_hex,
                                const yashy_str *ad, const yashy_str *combined) {
    uint8_t key[32], nonce[24], *mac = NULL, *cipher = NULL;
    size_t text_size = 0;
    if (!yashy_aead_parts(combined, key_hex, nonce_hex, key, nonce,
                          &mac, &cipher, &text_size)) {
        return 0;
    }
    uint8_t *plain = (uint8_t *)malloc(text_size + 1);
    if (plain == NULL) {
        free(mac);
        return 0;
    }
    int ok = crypto_aead_unlock(plain, mac, key, nonce, yashy_text_data(ad),
                                yashy_text_size(ad), cipher, text_size) == 0;
    free(plain);
    free(mac);
    crypto_wipe(key, sizeof key);
    return ok;
}

yashy_str *yashy_crypto_aead_unlock_hex(const yashy_str *key_hex, const yashy_str *nonce_hex,
                                        const yashy_str *ad, const yashy_str *combined) {
    uint8_t key[32], nonce[24], *mac = NULL, *cipher = NULL;
    size_t text_size = 0;
    if (!yashy_aead_parts(combined, key_hex, nonce_hex, key, nonce,
                          &mac, &cipher, &text_size)) {
        return NULL;
    }
    uint8_t *plain = (uint8_t *)malloc(text_size + 1);
    if (plain == NULL) {
        free(mac);
        return NULL;
    }
    if (crypto_aead_unlock(plain, mac, key, nonce, yashy_text_data(ad),
                           yashy_text_size(ad), cipher, text_size) != 0) {
        free(plain);
        free(mac);
        return NULL;
    }
    yashy_str *result = yashy_hex_string(plain, text_size);
    free(plain);
    free(mac);
    crypto_wipe(key, sizeof key);
    return result;
}

int yashy_crypto_verify16_hex(const yashy_str *left_hex, const yashy_str *right_hex) {
    uint8_t left[16], right[16];
    if (!yashy_hex_bytes(left_hex, left, sizeof left)) return 0;
    if (!yashy_hex_bytes(right_hex, right, sizeof right)) return 0;
    return crypto_verify16(left, right) == 0;
}

/* Timing smoke test used by the crypto test suite, not part of the language
 * surface. It compares CPU time for a mismatching and a matching tag over the
 * same number of calls and returns the ratio in hundredths. A gross leak in
 * the library's constant-time primitive shows up as a large ratio. */
long long yashy_crypto_verify_timing(int iterations) {
    if (iterations <= 0) return -1;
    uint8_t left[16] = {0};
    uint8_t different[16] = {0};
    different[15] = 1;
    /* `clock()` can be coarse: a 16-byte tag scan is a few nanoseconds, so a
     * million calls may round to zero ticks on a fast or loaded host and the
     * probe would answer its -1 sentinel instead of a ratio. Grow the count
     * until both scans are measurable; the two loops always do the same
     * amount of work, so the ratio stays comparable. */
    for (;;) {
        clock_t start = clock();
        for (int i = 0; i < iterations; i++) {
            volatile int result = crypto_verify16(left, different);
            (void)result;
        }
        clock_t mismatch_end = clock();
        for (int i = 0; i < iterations; i++) {
            volatile int result = crypto_verify16(left, left);
            (void)result;
        }
        clock_t equal_end = clock();
        if (mismatch_end != start && equal_end != mismatch_end) {
            double ratio =
                (double)(mismatch_end - start) / (double)(equal_end - mismatch_end);
            return (long long)(ratio * 100.0);
        }
        if (iterations > 128000000) return -1;
        iterations *= 2;
    }
}
