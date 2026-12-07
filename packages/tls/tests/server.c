/* One-shot TLS server fixture for the tls package tests.
 *
 * Binds 127.0.0.1:<port>, accepts one connection, hand-shakes with ALPN
 * offered as h2 first, reads one application message and writes it straight
 * back, then closes. The Yashy client in client.ya is the other half; the
 * harness (crates/yashy-driver/tests/tls.rs) compiles both sides against the
 * same vendored mbedTLS, so the fixture proves the library, not a stub.
 *
 * usage: server <port> <cert.pem> <key.pem>
 */
#include <stdio.h>
#include <string.h>

#include "mbedtls/ctr_drbg.h"
#include "mbedtls/entropy.h"
#include "mbedtls/error.h"
#include "mbedtls/net_sockets.h"
#include "mbedtls/ssl.h"
#include "mbedtls/x509_crt.h"

#if defined(_WIN32)
#include <winsock2.h>
#else
#include <sys/socket.h>
#include <sys/time.h>
#endif

/* Bound the close-notify exchange so a vanished peer cannot hang the
 * fixture: mbedTLS 3.x removed its own socket-timeout helper. */
static void set_timeout(mbedtls_net_context *fd, int millis) {
#if defined(_WIN32)
    DWORD ms = (DWORD)millis;
    setsockopt(fd->fd, SOL_SOCKET, SO_RCVTIMEO, (const char *)&ms, sizeof ms);
#else
    struct timeval tv;
    tv.tv_sec = millis / 1000;
    tv.tv_usec = (millis % 1000) * 1000;
    setsockopt(fd->fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
#endif
}

int main(int argc, char **argv) {
    if (argc != 4) {
        fprintf(stderr, "usage: server <port> <cert.pem> <key.pem>\n");
        return 2;
    }
    const char *port = argv[1];
    const char *cert_file = argv[2];
    const char *key_file = argv[3];

    mbedtls_entropy_context entropy;
    mbedtls_ctr_drbg_context ctr;
    mbedtls_x509_crt cert;
    mbedtls_pk_context pk;
    mbedtls_ssl_context ssl;
    mbedtls_ssl_config conf;
    mbedtls_net_context listen_fd;
    mbedtls_net_context client_fd;
    int ret;
    int exit_code = 1;

    mbedtls_entropy_init(&entropy);
    mbedtls_ctr_drbg_init(&ctr);
    mbedtls_x509_crt_init(&cert);
    mbedtls_pk_init(&pk);
    mbedtls_ssl_init(&ssl);
    mbedtls_ssl_config_init(&conf);
    mbedtls_net_init(&listen_fd);
    mbedtls_net_init(&client_fd);

    ret = mbedtls_ctr_drbg_seed(&ctr, mbedtls_entropy_func, &entropy, NULL, 0);
    if (ret != 0) {
        goto cleanup;
    }
    ret = mbedtls_x509_crt_parse_file(&cert, cert_file);
    if (ret != 0) {
        fprintf(stderr, "server: cannot load certificate (%d)\n", ret);
        goto cleanup;
    }
    ret = mbedtls_pk_parse_keyfile(&pk, key_file, NULL, NULL, NULL);
    if (ret != 0) {
        fprintf(stderr, "server: cannot load key (%d)\n", ret);
        goto cleanup;
    }
    ret = mbedtls_ssl_config_defaults(&conf, MBEDTLS_SSL_IS_SERVER,
                                      MBEDTLS_SSL_TRANSPORT_STREAM,
                                      MBEDTLS_SSL_PRESET_DEFAULT);
    if (ret != 0) {
        goto cleanup;
    }
    mbedtls_ssl_conf_rng(&conf, mbedtls_ctr_drbg_random, &ctr);
    ret = mbedtls_ssl_conf_own_cert(&conf, &cert, &pk);
    if (ret != 0) {
        goto cleanup;
    }
    mbedtls_ssl_conf_authmode(&conf, MBEDTLS_SSL_VERIFY_NONE);
    {
        static const char *alpn[] = {"h2", "http/1.1", NULL};
        mbedtls_ssl_conf_alpn_protocols(&conf, alpn);
    }
    ret = mbedtls_net_bind(&listen_fd, "127.0.0.1", port, MBEDTLS_NET_PROTO_TCP);
    if (ret != 0) {
        fprintf(stderr, "server: cannot bind (%d)\n", ret);
        goto cleanup;
    }
    printf("ready\n");
    fflush(stdout);
    ret = mbedtls_net_accept(&listen_fd, &client_fd, NULL, 0, NULL);
    if (ret != 0) {
        goto cleanup;
    }
    ret = mbedtls_ssl_setup(&ssl, &conf);
    if (ret != 0) {
        goto cleanup;
    }
    mbedtls_ssl_set_bio(&ssl, &client_fd, mbedtls_net_send, mbedtls_net_recv, NULL);
    do {
        ret = mbedtls_ssl_handshake(&ssl);
    } while (ret == MBEDTLS_ERR_SSL_WANT_READ || ret == MBEDTLS_ERR_SSL_WANT_WRITE);
    if (ret != 0) {
        fprintf(stderr, "server: handshake failed (%d)\n", ret);
        goto cleanup;
    }
    {
        unsigned char buf[1024];
        int got = 0;
        while (got == 0) {
            got = mbedtls_ssl_read(&ssl, buf, sizeof buf);
            if (got == MBEDTLS_ERR_SSL_WANT_READ || got == MBEDTLS_ERR_SSL_WANT_WRITE) {
                got = 0;
            }
        }
        if (got < 0) {
            fprintf(stderr, "server: read failed (%d)\n", got);
            goto cleanup;
        }
        int sent = 0;
        while (sent < got) {
            int n = mbedtls_ssl_write(&ssl, buf + sent, (size_t)(got - sent));
            if (n == MBEDTLS_ERR_SSL_WANT_READ || n == MBEDTLS_ERR_SSL_WANT_WRITE) {
                continue;
            }
            if (n <= 0) {
                fprintf(stderr, "server: write failed (%d)\n", n);
                goto cleanup;
            }
            sent += n;
        }
    }
    set_timeout(&client_fd, 250);
    (void)mbedtls_ssl_close_notify(&ssl);
    exit_code = 0;

cleanup:
    mbedtls_net_free(&client_fd);
    mbedtls_net_free(&listen_fd);
    mbedtls_ssl_free(&ssl);
    mbedtls_ssl_config_free(&conf);
    mbedtls_pk_free(&pk);
    mbedtls_x509_crt_free(&cert);
    mbedtls_ctr_drbg_free(&ctr);
    mbedtls_entropy_free(&entropy);
    return exit_code;
}
