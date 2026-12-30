/*
 * Artha Standard Library — OpenSSL TLS 1.2/1.3 Client Shim (artha_tls.c)
 *
 * Strict defaults: TLS >= 1.2, system trust store, SNI, hostname verification.
 */

#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <openssl/ssl.h>
#include <openssl/x509v3.h>

#define ARTHA_TLS_OK          0
#define ARTHA_TLS_ERR_INVALID -1
#define ARTHA_TLS_ERR_HANDSHAKE -2
#define ARTHA_TLS_ERR_IO      -3

typedef struct ArthaTls {
    SSL_CTX *ctx;
    SSL *ssl;
} ArthaTls;

void *artha_tls_connect_fd(int32_t fd, const uint8_t *hostname, size_t host_len, int32_t verify_peer, int32_t *out_err) {
    if (fd < 0 || host_len == 0 || !hostname || host_len >= 1024) {
        if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
        return NULL;
    }
    char chost[1024];
    for (size_t i = 0; i < host_len; i++) {
        if (hostname[i] == 0) {
            if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
            return NULL;
        }
        chost[i] = (char)hostname[i];
    }
    chost[host_len] = '\0';

    ArthaTls *t = (ArthaTls *)calloc(1, sizeof(ArthaTls));
    if (!t) {
        if (out_err) *out_err = ARTHA_TLS_ERR_IO;
        return NULL;
    }
    t->ctx = SSL_CTX_new(TLS_client_method());
    if (!t->ctx) {
        free(t);
        if (out_err) *out_err = ARTHA_TLS_ERR_HANDSHAKE;
        return NULL;
    }
    SSL_CTX_set_min_proto_version(t->ctx, TLS1_2_VERSION);
    if (verify_peer) {
        if (SSL_CTX_set_default_verify_paths(t->ctx) != 1) {
            SSL_CTX_free(t->ctx);
            free(t);
            if (out_err) *out_err = ARTHA_TLS_ERR_HANDSHAKE;
            return NULL;
        }
        SSL_CTX_set_verify(t->ctx, SSL_VERIFY_PEER, NULL);
    } else {
        SSL_CTX_set_verify(t->ctx, SSL_VERIFY_NONE, NULL);
    }
    t->ssl = SSL_new(t->ctx);
    if (!t->ssl) {
        SSL_CTX_free(t->ctx);
        free(t);
        if (out_err) *out_err = ARTHA_TLS_ERR_HANDSHAKE;
        return NULL;
    }
    SSL_set_tlsext_host_name(t->ssl, chost);
    if (verify_peer) {
        X509_VERIFY_PARAM *param = SSL_get0_param(t->ssl);
        X509_VERIFY_PARAM_set_hostflags(param, X509_CHECK_FLAG_NO_PARTIAL_WILDCARDS);
        if (X509_VERIFY_PARAM_set1_host(param, chost, host_len) != 1) {
            SSL_free(t->ssl);
            SSL_CTX_free(t->ctx);
            free(t);
            if (out_err) *out_err = ARTHA_TLS_ERR_HANDSHAKE;
            return NULL;
        }
    }
    if (SSL_set_fd(t->ssl, fd) != 1 || SSL_connect(t->ssl) != 1) {
        SSL_free(t->ssl);
        SSL_CTX_free(t->ctx);
        free(t);
        if (out_err) *out_err = ARTHA_TLS_ERR_HANDSHAKE;
        return NULL;
    }
    if (out_err) *out_err = ARTHA_TLS_OK;
    return t;
}

int64_t artha_tls_write(void *handle, const uint8_t *buf, size_t len, int32_t *out_err) {
    ArthaTls *t = (ArthaTls *)handle;
    if (!t || !t->ssl) {
        if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
        return -1;
    }
    if (len == 0) { if (out_err) *out_err = ARTHA_TLS_OK; return 0; }
    size_t written = 0;
    if (SSL_write_ex(t->ssl, buf, len, &written) != 1) {
        if (out_err) *out_err = ARTHA_TLS_ERR_IO;
        return -1;
    }
    if (out_err) *out_err = ARTHA_TLS_OK;
    return (int64_t)written;
}

int64_t artha_tls_read(void *handle, uint8_t *buf, size_t len, int32_t *out_err) {
    ArthaTls *t = (ArthaTls *)handle;
    if (!t || !t->ssl) {
        if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
        return -1;
    }
    if (len == 0) { if (out_err) *out_err = ARTHA_TLS_OK; return 0; }
    size_t nread = 0;
    int rc = SSL_read_ex(t->ssl, buf, len, &nread);
    if (rc != 1) {
        int err = SSL_get_error(t->ssl, rc);
        if (err == SSL_ERROR_ZERO_RETURN) {
            if (out_err) *out_err = ARTHA_TLS_OK;
            return 0;
        }
        if (out_err) *out_err = ARTHA_TLS_ERR_IO;
        return -1;
    }
    if (out_err) *out_err = ARTHA_TLS_OK;
    return (int64_t)nread;
}

void artha_tls_free(void *handle) {
    ArthaTls *t = (ArthaTls *)handle;
    if (!t) return;
    if (t->ssl) {
        SSL_shutdown(t->ssl);
        SSL_free(t->ssl);
    }
    if (t->ctx) SSL_CTX_free(t->ctx);
    free(t);
}
