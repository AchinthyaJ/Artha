/*
 * Artha Standard Library — OpenSSL TLS 1.2/1.3 Client Shim (artha_tls.c)
 *
 * Strict defaults: TLS >= 1.2, system trust store (including Windows ROOT store
 * via CryptoAPI on Win32), SNI, and hostname verification (no partial wildcards).
 *
 * Uses a custom OpenSSL BIO wrapping `artha_net_res_send` / `artha_net_res_recv`
 * so full 64-bit Win32 SOCKET values are NEVER truncated to int.
 */

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
#include <wincrypt.h>
#endif

#include "artha_sys.h"

#include <limits.h>
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <openssl/bio.h>
#include <openssl/err.h>
#include <openssl/ssl.h>
#include <openssl/x509.h>
#include <openssl/x509v3.h>

#define ARTHA_TLS_OK            0
#define ARTHA_TLS_ERR_INVALID  -1
#define ARTHA_TLS_ERR_HANDSHAKE -2
#define ARTHA_TLS_ERR_IO       -3

typedef struct ArthaTls {
    SSL_CTX *ctx;
    SSL *ssl;
} ArthaTls;

/* ---- Custom OpenSSL BIO over borrowed ArthaResource(ARTHA_RES_SOCKET) ---- */

static int artha_bio_create(BIO *b) {
    BIO_set_init(b, 1);
    BIO_set_data(b, NULL);
    return 1;
}

static int artha_bio_destroy(BIO *b) {
    ArthaResource *r = (ArthaResource *)BIO_get_data(b);
    if (r) {
        free(r);
        BIO_set_data(b, NULL);
    }
    return 1;
}

static int artha_bio_write(BIO *b, const char *buf, int len) {
    ArthaResource *r = (ArthaResource *)BIO_get_data(b);
    if (!r || !buf || len <= 0) return 0;
    BIO_clear_retry_flags(b);
    int32_t err = ARTHA_OK;
    int64_t n = artha_net_res_send(r, (const uint8_t *)buf, (size_t)len, &err);
    if (n < 0) {
        if (err == ARTHA_ERR_WOULD_BLOCK || err == ARTHA_ERR_INTERRUPTED) {
            BIO_set_retry_write(b);
        }
        return -1;
    }
    return (int)n;
}

static int artha_bio_read(BIO *b, char *buf, int len) {
    ArthaResource *r = (ArthaResource *)BIO_get_data(b);
    if (!r || !buf || len <= 0) return 0;
    BIO_clear_retry_flags(b);
    int32_t err = ARTHA_OK;
    int64_t n = artha_net_res_recv(r, (uint8_t *)buf, (size_t)len, &err);
    if (n < 0) {
        if (err == ARTHA_ERR_WOULD_BLOCK || err == ARTHA_ERR_INTERRUPTED) {
            BIO_set_retry_read(b);
        }
        return -1;
    }
    return (int)n;
}

static long artha_bio_ctrl(BIO *b, int cmd, long num, void *ptr) {
    (void)b; (void)num; (void)ptr;
    if (cmd == BIO_CTRL_FLUSH) return 1;
    return 0;
}

static CRYPTO_ONCE g_bio_meth_once = CRYPTO_ONCE_STATIC_INIT;
static BIO_METHOD *g_bio_meth = NULL;

static void init_artha_bio_meth(void) {
    BIO_METHOD *meth = BIO_meth_new(BIO_TYPE_SOURCE_SINK | 0x42, "artha_res_sock");
    if (!meth) return;
    BIO_meth_set_create(meth, artha_bio_create);
    BIO_meth_set_destroy(meth, artha_bio_destroy);
    BIO_meth_set_write(meth, artha_bio_write);
    BIO_meth_set_read(meth, artha_bio_read);
    BIO_meth_set_ctrl(meth, artha_bio_ctrl);
    g_bio_meth = meth;
}

static BIO *new_artha_res_bio(const ArthaResource *sock) {
    CRYPTO_THREAD_run_once(&g_bio_meth_once, init_artha_bio_meth);
    if (!g_bio_meth) return NULL;

    /* Borrowed copy: SSL_free frees the ArthaResource struct, never closing the socket. */
    ArthaResource *copy = (ArthaResource *)malloc(sizeof(ArthaResource));
    if (!copy) return NULL;
    copy->raw = sock->raw;
    copy->kind = sock->kind;
    copy->flags = ARTHA_RES_BORROWED;

    BIO *bio = BIO_new(g_bio_meth);
    if (!bio) {
        free(copy);
        return NULL;
    }
    BIO_set_data(bio, copy);
    BIO_set_shutdown(bio, 0);
    return bio;
}

#ifdef _WIN32
static int load_windows_root_certs(SSL_CTX *ctx) {
    X509_STORE *store = SSL_CTX_get_cert_store(ctx);
    if (!store) return 0;
    HCERTSTORE hStore = CertOpenSystemStoreW(0, L"ROOT");
    if (!hStore) return 0;
    int added = 0;
    PCCERT_CONTEXT pCert = NULL;
    while ((pCert = CertEnumCertificatesInStore(hStore, pCert)) != NULL) {
        const unsigned char *der = pCert->pbCertEncoded;
        X509 *x = d2i_X509(NULL, &der, (long)pCert->cbCertEncoded);
        if (x) {
            if (X509_STORE_add_cert(store, x) == 1) {
                added++;
            } else {
                /* Ignore duplicate cert entries cleanly. */
                unsigned long e = ERR_peek_last_error();
                if (ERR_GET_REASON(e) == X509_R_CERT_ALREADY_IN_HASH_TABLE) {
                    ERR_clear_error();
                    added++;
                } else {
                    ERR_clear_error();
                }
            }
            X509_free(x);
        }
    }
    CertCloseStore(hStore, 0);
    return added > 0;
}
#endif

static int configure_trust_store(SSL_CTX *ctx, const uint8_t *ca_pem, size_t ca_len) {
    if (ca_pem && ca_len > 0) {
        if (ca_len > (size_t)INT_MAX) return 0;
        BIO *cbio = BIO_new_mem_buf(ca_pem, (int)ca_len);
        if (!cbio) return 0;
        X509_STORE *store = SSL_CTX_get_cert_store(ctx);
        int loaded = 0;
        X509 *cert = NULL;
        while ((cert = PEM_read_bio_X509(cbio, NULL, NULL, NULL)) != NULL) {
            if (X509_STORE_add_cert(store, cert) == 1) loaded++;
            X509_free(cert);
        }
        ERR_clear_error();
        BIO_free(cbio);
        return loaded > 0;
    }
#ifdef _WIN32
    int win_ok = load_windows_root_certs(ctx);
    int def_ok = (SSL_CTX_set_default_verify_paths(ctx) == 1);
    return win_ok || def_ok;
#else
    return SSL_CTX_set_default_verify_paths(ctx) == 1;
#endif
}

static void *tls_connect_impl(
    int use_res, const ArthaResource *sock, int32_t fd,
    const uint8_t *hostname, size_t host_len,
    int32_t verify_peer, const uint8_t *ca_pem, size_t ca_len,
    int32_t *out_err)
{
    if (host_len == 0 || !hostname || host_len >= 1024) {
        if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
        return NULL;
    }
    if (use_res) {
        if (!sock || sock->kind != ARTHA_RES_SOCKET || sock->raw == ARTHA_INVALID_HANDLE_VALUE) {
            if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
            return NULL;
        }
    } else if (fd < 0) {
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
        if (!configure_trust_store(t->ctx, ca_pem, ca_len)) {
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
    if (use_res) {
        BIO *bio = new_artha_res_bio(sock);
        if (!bio) {
            SSL_free(t->ssl);
            SSL_CTX_free(t->ctx);
            free(t);
            if (out_err) *out_err = ARTHA_TLS_ERR_IO;
            return NULL;
        }
        SSL_set_bio(t->ssl, bio, bio);
    } else {
        if (SSL_set_fd(t->ssl, fd) != 1) {
            SSL_free(t->ssl);
            SSL_CTX_free(t->ctx);
            free(t);
            if (out_err) *out_err = ARTHA_TLS_ERR_HANDSHAKE;
            return NULL;
        }
    }
    if (SSL_connect(t->ssl) != 1) {
        SSL_free(t->ssl);
        SSL_CTX_free(t->ctx);
        free(t);
        if (out_err) *out_err = ARTHA_TLS_ERR_HANDSHAKE;
        return NULL;
    }
    if (out_err) *out_err = ARTHA_TLS_OK;
    return t;
}

void *artha_tls_connect_res(const ArthaResource *sock, const uint8_t *hostname, size_t host_len,
                            int32_t verify_peer, int32_t *out_err) {
    return tls_connect_impl(1, sock, -1, hostname, host_len, verify_peer, NULL, 0, out_err);
}

void *artha_tls_connect_res_with_ca(const ArthaResource *sock, const uint8_t *hostname, size_t host_len,
                                    const uint8_t *ca_pem, size_t ca_len, int32_t *out_err) {
    if (!ca_pem || ca_len == 0) {
        if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
        return NULL;
    }
    return tls_connect_impl(1, sock, -1, hostname, host_len, 1, ca_pem, ca_len, out_err);
}

void *artha_tls_connect_fd(int32_t fd, const uint8_t *hostname, size_t host_len,
                           int32_t verify_peer, int32_t *out_err) {
#ifdef _WIN32
    (void)fd; (void)hostname; (void)host_len; (void)verify_peer;
    if (out_err) *out_err = ARTHA_TLS_ERR_INVALID;
    return NULL;
#else
    return tls_connect_impl(0, NULL, fd, hostname, host_len, verify_peer, NULL, 0, out_err);
#endif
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
