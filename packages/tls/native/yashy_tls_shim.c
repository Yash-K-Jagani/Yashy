/* Yashy-facing shim over the vendored mbedTLS sources.
 *
 * mbedTLS is compiled from the pinned sources in `mbedtls/library/` (see
 * VENDOR.md); this file owns the only raw pointers. A Yashy program sees an
 * opaque integer handle, strings and a failure *code* — never a sentinel:
 * connect answers 0 with `yashy_tls_last_error()` naming why, read answers a
 * status-prefixed string (0 = EOF, 1 = data, 2 = error) exactly the way the
 * runtime's TCP read does, and write answers the byte count or -1.
 *
 * Verification is not optional and not configurable away: the context always
 * requires a valid chain to the configured CA file, always checks the
 * hostname the caller named, and loads a CRL when the caller names one. The
 * classification order below is the order a user would name them in: revoked
 * first (the CA withdrew this certificate on purpose), then the validity
 * window, then the name, then the chain of trust.
 */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "mbedtls/ctr_drbg.h"
#include "mbedtls/entropy.h"
#include "mbedtls/error.h"
#include "mbedtls/net_sockets.h"
#include "mbedtls/ssl.h"
#include "mbedtls/x509_crl.h"
#include "mbedtls/x509_crt.h"

#if defined(_WIN32)
#include <winsock2.h>
#else
#include <sys/socket.h>
#include <sys/time.h>
#endif

/* The string ABI stays opaque: its layout lives in the runtime, as in every
 * other shim. */
typedef struct yashy_str yashy_str;
extern yashy_str *yashy_str_from_bytes(const uint8_t *bytes, long long len);

/* Failure codes, mirrored by `TlsError` in tls.ya (0 is "nothing failed"). */
enum {
    TLS_OK = 0,
    TLS_EXPIRED = 1,
    TLS_REVOKED = 2,
    TLS_HOSTNAME_MISMATCH = 3,
    TLS_UNTRUSTED = 4,
    TLS_HANDSHAKE = 5,
    TLS_IO = 6,
    TLS_OTHER = 7
};

static int yashy_tls_error_code = TLS_OK;

typedef struct {
    mbedtls_ssl_context ssl;
    mbedtls_ssl_config conf;
    mbedtls_net_context fd;
    mbedtls_entropy_context entropy;
    mbedtls_ctr_drbg_context ctr;
    mbedtls_x509_crt cacert;
    mbedtls_x509_crl crl;
    mbedtls_x509_crt cert;
    mbedtls_pk_context pk;
    char *alpn_storage;
    const char **alpn_list;
} yashy_tls_handle;

static void yashy_tls_destroy(yashy_tls_handle *handle) {
    if (handle == NULL) {
        return;
    }
    mbedtls_ssl_free(&handle->ssl);
    mbedtls_ssl_config_free(&handle->conf);
    mbedtls_net_free(&handle->fd);
    mbedtls_ctr_drbg_free(&handle->ctr);
    mbedtls_entropy_free(&handle->entropy);
    mbedtls_x509_crt_free(&handle->cacert);
    mbedtls_x509_crl_free(&handle->crl);
    mbedtls_x509_crt_free(&handle->cert);
    mbedtls_pk_free(&handle->pk);
    free(handle->alpn_storage);
    free(handle->alpn_list);
    free(handle);
}

static int yashy_tls_classify(yashy_tls_handle *handle, int ret) {
    uint32_t verify = mbedtls_ssl_get_verify_result(&handle->ssl);
    /* 0xFFFFFFFF is mbedTLS's "nothing was verified" sentinel (the
     * hand-shake died before a certificate arrived), not a flag set: every
     * bit, including REVOKED, is set in it. */
    if (verify != 0xFFFFFFFF) {
        if (verify & MBEDTLS_X509_BADCERT_REVOKED) {
            return TLS_REVOKED;
        }
        if (verify & (MBEDTLS_X509_BADCERT_EXPIRED | MBEDTLS_X509_BADCERT_FUTURE)) {
            return TLS_EXPIRED;
        }
        if (verify & MBEDTLS_X509_BADCERT_CN_MISMATCH) {
            return TLS_HOSTNAME_MISMATCH;
        }
        if (verify & MBEDTLS_X509_BADCERT_NOT_TRUSTED) {
            return TLS_UNTRUSTED;
        }
    }
    if (ret == MBEDTLS_ERR_X509_CERT_VERIFY_FAILED) {
        return TLS_UNTRUSTED;
    }
    return TLS_HANDSHAKE;
}

/* Split "h2,http/1.1" into a NULL-terminated protocol list owned by the
 * handle. An empty string means no ALPN offer. */
static int yashy_tls_split_alpn(yashy_tls_handle *handle, const char *csv) {
    if (csv == NULL || csv[0] == '\0') {
        return 0;
    }
    size_t count = 1;
    for (const char *p = csv; *p != '\0'; p++) {
        if (*p == ',') {
            count++;
        }
    }
    handle->alpn_storage = strdup(csv);
    handle->alpn_list = calloc(count + 1, sizeof(char *));
    if (handle->alpn_storage == NULL || handle->alpn_list == NULL) {
        return -1;
    }
    size_t index = 0;
    char *cursor = handle->alpn_storage;
    handle->alpn_list[index++] = cursor;
    while ((cursor = strchr(cursor, ',')) != NULL) {
        *cursor = '\0';
        handle->alpn_list[index++] = cursor + 1;
    }
    handle->alpn_list[index] = NULL;
    return 0;
}

/** Client hand-shake core shared by `yashy_tls_connect` (which dials) and
 * `yashy_tls_connect_fd` (which upgrades an already-connected socket, for
 * STARTTLS). `fd_value < 0` means dial `host:port`; otherwise the descriptor
 * is taken over (a failure closes it, `yashy_tls_close` closes it after a
 * successful hand-shake). */
static long long yashy_tls_connect_internal(long long fd_value, const char *host,
                                            long long port, const char *ca_file,
                                            const char *crl_file, const char *alpn_csv) {
    yashy_tls_error_code = TLS_OK;
    if (host == NULL || host[0] == '\0' || ca_file == NULL || ca_file[0] == '\0' ||
        (fd_value < 0 && port <= 0)) {
        yashy_tls_error_code = TLS_OTHER;
        return 0;
    }
    yashy_tls_handle *handle = calloc(1, sizeof(yashy_tls_handle));
    if (handle == NULL) {
        yashy_tls_error_code = TLS_OTHER;
        return 0;
    }
    mbedtls_ssl_init(&handle->ssl);
    mbedtls_ssl_config_init(&handle->conf);
    mbedtls_net_init(&handle->fd);
    mbedtls_entropy_init(&handle->entropy);
    mbedtls_ctr_drbg_init(&handle->ctr);
    mbedtls_x509_crt_init(&handle->cacert);
    mbedtls_x509_crl_init(&handle->crl);
    mbedtls_x509_crt_init(&handle->cert);
    mbedtls_pk_init(&handle->pk);
    if (fd_value >= 0) {
        handle->fd.fd = (int)fd_value;
    }

    int ret = mbedtls_ctr_drbg_seed(&handle->ctr, mbedtls_entropy_func, &handle->entropy, NULL, 0);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    ret = mbedtls_ssl_config_defaults(&handle->conf, MBEDTLS_SSL_IS_CLIENT,
                                      MBEDTLS_SSL_TRANSPORT_STREAM, MBEDTLS_SSL_PRESET_DEFAULT);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    mbedtls_ssl_conf_rng(&handle->conf, mbedtls_ctr_drbg_random, &handle->ctr);
    mbedtls_ssl_conf_authmode(&handle->conf, MBEDTLS_SSL_VERIFY_REQUIRED);

    ret = mbedtls_x509_crt_parse_file(&handle->cacert, ca_file);
    if (ret != 0) {
        yashy_tls_error_code = TLS_IO;
        goto fail;
    }
    if (crl_file != NULL && crl_file[0] != '\0') {
        ret = mbedtls_x509_crl_parse_file(&handle->crl, crl_file);
        if (ret != 0) {
            yashy_tls_error_code = TLS_IO;
            goto fail;
        }
        mbedtls_ssl_conf_ca_chain(&handle->conf, &handle->cacert, &handle->crl);
    } else {
        mbedtls_ssl_conf_ca_chain(&handle->conf, &handle->cacert, NULL);
    }

    if (yashy_tls_split_alpn(handle, alpn_csv) != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    if (handle->alpn_list != NULL) {
        mbedtls_ssl_conf_alpn_protocols(&handle->conf, handle->alpn_list);
    }

    if (fd_value < 0) {
        char port_text[16];
        snprintf(port_text, sizeof port_text, "%lld", port);
        ret = mbedtls_net_connect(&handle->fd, host, port_text, MBEDTLS_NET_PROTO_TCP);
        if (ret != 0) {
            yashy_tls_error_code = TLS_IO;
            goto fail;
        }
    }

    ret = mbedtls_ssl_setup(&handle->ssl, &handle->conf);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    mbedtls_ssl_set_bio(&handle->ssl, &handle->fd, mbedtls_net_send, mbedtls_net_recv, NULL);
    ret = mbedtls_ssl_set_hostname(&handle->ssl, host);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }

    do {
        ret = mbedtls_ssl_handshake(&handle->ssl);
    } while (ret == MBEDTLS_ERR_SSL_WANT_READ || ret == MBEDTLS_ERR_SSL_WANT_WRITE);
    if (ret != 0) {
        yashy_tls_error_code = yashy_tls_classify(handle, ret);
        goto fail;
    }
    return (long long)(intptr_t)handle;

fail:
    yashy_tls_destroy(handle);
    return 0;
}

/** Connect and hand-shake. Returns an opaque handle, or 0 with
 * `yashy_tls_last_error()` set. `crl_file` may be "" (or NULL); `alpn_csv`
 * may be "" for no ALPN offer. */
long long yashy_tls_connect(const char *host, long long port, const char *ca_file,
                            const char *crl_file, const char *alpn_csv) {
    return yashy_tls_connect_internal(-1, host, port, ca_file, crl_file, alpn_csv);
}

/** Hand-shake as a client on an already-connected socket (STARTTLS).
 * Ownership transfers exactly as in `yashy_tls_accept_fd`. Verification is
 * the same as `yashy_tls_connect`: chain to `ca_file`, hostname `host`. */
long long yashy_tls_connect_fd(long long fd_value, const char *host, const char *ca_file,
                               const char *crl_file, const char *alpn_csv) {
    if (fd_value < 0) {
        yashy_tls_error_code = TLS_OTHER;
        return 0;
    }
    return yashy_tls_connect_internal(fd_value, host, 0, ca_file, crl_file, alpn_csv);
}

/** Hand-shake a server-side TLS session on an already-accepted socket.
 *
 * Ownership transfers: the descriptor becomes the handle's socket, a failure
 * closes it, and `yashy_tls_close` closes it after a successful hand-shake.
 * The caller must not use or close the descriptor again. Client certificates
 * are not requested (`VERIFY_NONE`): this is the server-termination endpoint
 * the HTTP package layers its handler on. */
long long yashy_tls_accept_fd(long long fd_value, const char *cert_file,
                              const char *key_file, const char *alpn_csv) {
    yashy_tls_error_code = TLS_OK;
    if (fd_value < 0 || cert_file == NULL || cert_file[0] == '\0' || key_file == NULL
        || key_file[0] == '\0') {
        yashy_tls_error_code = TLS_OTHER;
        return 0;
    }
    yashy_tls_handle *handle = calloc(1, sizeof(yashy_tls_handle));
    if (handle == NULL) {
        yashy_tls_error_code = TLS_OTHER;
        return 0;
    }
    mbedtls_ssl_init(&handle->ssl);
    mbedtls_ssl_config_init(&handle->conf);
    mbedtls_net_init(&handle->fd);
    mbedtls_entropy_init(&handle->entropy);
    mbedtls_ctr_drbg_init(&handle->ctr);
    mbedtls_x509_crt_init(&handle->cacert);
    mbedtls_x509_crl_init(&handle->crl);
    mbedtls_x509_crt_init(&handle->cert);
    mbedtls_pk_init(&handle->pk);
    handle->fd.fd = (int)fd_value;

    int ret = mbedtls_ctr_drbg_seed(&handle->ctr, mbedtls_entropy_func, &handle->entropy, NULL, 0);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    ret = mbedtls_x509_crt_parse_file(&handle->cert, cert_file);
    if (ret != 0) {
        yashy_tls_error_code = TLS_IO;
        goto fail;
    }
    ret = mbedtls_pk_parse_keyfile(&handle->pk, key_file, NULL, NULL, NULL);
    if (ret != 0) {
        yashy_tls_error_code = TLS_IO;
        goto fail;
    }
    ret = mbedtls_ssl_config_defaults(&handle->conf, MBEDTLS_SSL_IS_SERVER,
                                      MBEDTLS_SSL_TRANSPORT_STREAM, MBEDTLS_SSL_PRESET_DEFAULT);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    mbedtls_ssl_conf_rng(&handle->conf, mbedtls_ctr_drbg_random, &handle->ctr);
    ret = mbedtls_ssl_conf_own_cert(&handle->conf, &handle->cert, &handle->pk);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    mbedtls_ssl_conf_authmode(&handle->conf, MBEDTLS_SSL_VERIFY_NONE);

    if (yashy_tls_split_alpn(handle, alpn_csv) != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    if (handle->alpn_list != NULL) {
        mbedtls_ssl_conf_alpn_protocols(&handle->conf, handle->alpn_list);
    }

    ret = mbedtls_ssl_setup(&handle->ssl, &handle->conf);
    if (ret != 0) {
        yashy_tls_error_code = TLS_OTHER;
        goto fail;
    }
    mbedtls_ssl_set_bio(&handle->ssl, &handle->fd, mbedtls_net_send, mbedtls_net_recv, NULL);

    do {
        ret = mbedtls_ssl_handshake(&handle->ssl);
    } while (ret == MBEDTLS_ERR_SSL_WANT_READ || ret == MBEDTLS_ERR_SSL_WANT_WRITE);
    if (ret != 0) {
        yashy_tls_error_code = TLS_HANDSHAKE;
        goto fail;
    }
    return (long long)(intptr_t)handle;

fail:
    yashy_tls_destroy(handle);
    return 0;
}

/** The failure code of the last failed call, cleared by reading it. */
int yashy_tls_last_error(void) {
    int code = yashy_tls_error_code;
    yashy_tls_error_code = TLS_OK;
    return code;
}

/** Read once: a status-prefixed string — 0 EOF, 1 data follows, 2 error. */
yashy_str *yashy_tls_read(long long handle_value) {
    yashy_tls_handle *handle = (yashy_tls_handle *)(intptr_t)handle_value;
    uint8_t buffer[4097];
    if (handle == NULL) {
        yashy_tls_error_code = TLS_IO;
        buffer[0] = 2;
        return yashy_str_from_bytes(buffer, 1);
    }
    unsigned char payload[4096];
    int ret;
    do {
        ret = mbedtls_ssl_read(&handle->ssl, payload, sizeof payload);
    } while (ret == MBEDTLS_ERR_SSL_WANT_READ || ret == MBEDTLS_ERR_SSL_WANT_WRITE);
    if (ret == MBEDTLS_ERR_SSL_PEER_CLOSE_NOTIFY || ret == 0) {
        buffer[0] = 0;
        return yashy_str_from_bytes(buffer, 1);
    }
    if (ret < 0) {
        yashy_tls_error_code = TLS_IO;
        buffer[0] = 2;
        return yashy_str_from_bytes(buffer, 1);
    }
    buffer[0] = 1;
    memcpy(buffer + 1, payload, (size_t)ret);
    return yashy_str_from_bytes(buffer, (long long)ret + 1);
}

/** Write every byte. Returns the count written, or -1 (`yashy_tls_last_error`). */
long long yashy_tls_write(long long handle_value, const char *buf, long long len) {
    yashy_tls_handle *handle = (yashy_tls_handle *)(intptr_t)handle_value;
    if (handle == NULL || buf == NULL || len < 0) {
        yashy_tls_error_code = TLS_IO;
        return -1;
    }
    long long sent = 0;
    while (sent < len) {
        int ret = mbedtls_ssl_write(&handle->ssl, (const unsigned char *)buf + sent,
                                    (size_t)(len - sent));
        if (ret == MBEDTLS_ERR_SSL_WANT_READ || ret == MBEDTLS_ERR_SSL_WANT_WRITE) {
            continue;
        }
        if (ret <= 0) {
            yashy_tls_error_code = TLS_IO;
            return -1;
        }
        sent += ret;
    }
    return sent;
}

/** The ALPN protocol the peer selected, or "" when none was negotiated. */
yashy_str *yashy_tls_alpn(long long handle_value) {
    yashy_tls_handle *handle = (yashy_tls_handle *)(intptr_t)handle_value;
    const char *protocol =
        handle != NULL ? mbedtls_ssl_get_alpn_protocol(&handle->ssl) : NULL;
    if (protocol == NULL) {
        protocol = "";
    }
    return yashy_str_from_bytes((const uint8_t *)protocol, (long long)strlen(protocol));
}

/* Bound the close-notify exchange so a vanished peer cannot hang the
 * caller: mbedTLS 3.x removed its own socket-timeout helper, so the receive
 * timeout is the socket's own. */
static void yashy_tls_receive_timeout(yashy_tls_handle *handle, int millis) {
#if defined(_WIN32)
    DWORD ms = (DWORD)millis;
    setsockopt(handle->fd.fd, SOL_SOCKET, SO_RCVTIMEO, (const char *)&ms, sizeof ms);
#else
    struct timeval tv;
    tv.tv_sec = millis / 1000;
    tv.tv_usec = (millis % 1000) * 1000;
    setsockopt(handle->fd.fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
#endif
}

static int yashy_tls_send_timeout(yashy_tls_handle *handle, int millis) {
#if defined(_WIN32)
    DWORD ms = (DWORD)millis;
    return setsockopt(handle->fd.fd, SOL_SOCKET, SO_SNDTIMEO, (const char *)&ms, sizeof ms);
#else
    struct timeval tv;
    tv.tv_sec = millis / 1000;
    tv.tv_usec = (millis % 1000) * 1000;
    return setsockopt(handle->fd.fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
#endif
}

/** Best-effort close-notify under a short socket timeout, then free. */
void yashy_tls_close(long long handle_value) {
    yashy_tls_handle *handle = (yashy_tls_handle *)(intptr_t)handle_value;
    if (handle == NULL) {
        return;
    }
    yashy_tls_receive_timeout(handle, 250);
    (void)mbedtls_ssl_close_notify(&handle->ssl);
    yashy_tls_destroy(handle);
}

/** Bound reads and writes on the underlying socket. Returns 0, or -1. */
long long yashy_tls_set_timeout(long long handle_value, long long millis) {
    yashy_tls_handle *handle = (yashy_tls_handle *)(intptr_t)handle_value;
    if (handle == NULL || millis < 0) {
        yashy_tls_error_code = TLS_IO;
        return -1;
    }
    yashy_tls_receive_timeout(handle, (int)millis);
    if (yashy_tls_send_timeout(handle, (int)millis) != 0) {
        yashy_tls_error_code = TLS_IO;
        return -1;
    }
    return 0;
}
