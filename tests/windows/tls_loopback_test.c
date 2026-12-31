/*
 * Deterministic loopback TLS 1.2/1.3 verification test (Step 4E).
 * Generates an ephemeral RSA/EC self-signed cert for CN/SAN=localhost in memory
 * (zero external internet or committed private keys!), runs a 1-thread OpenSSL
 * server on 127.0.0.1, and verifies `artha_tls.c`:
 *   1. Default `artha_tls_connect_res(..., verify_peer=1)` REJECTS untrusted cert.
 *   2. `artha_tls_connect_res_with_ca(..., "wrong.host", ...)` REJECTS hostname mismatch.
 *   3. `artha_tls_connect_res_with_ca(..., "localhost", ca_pem)` SUCCEEDS, exchanges
 *      encrypted echo payload, and closes cleanly with zero socket truncation.
 */

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <winsock2.h>
#include <windows.h>
#else
#include <pthread.h>
#endif

#include "artha_sys.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <openssl/bio.h>
#include <openssl/evp.h>
#include <openssl/pem.h>
#include <openssl/rsa.h>
#include <openssl/ssl.h>
#include <openssl/x509.h>
#include <openssl/x509v3.h>

void *artha_tls_connect_res(const ArthaResource *sock, const uint8_t *hostname, size_t host_len,
                            int32_t verify_peer, int32_t *out_err);
void *artha_tls_connect_res_with_ca(const ArthaResource *sock, const uint8_t *hostname, size_t host_len,
                                    const uint8_t *ca_pem, size_t ca_len, int32_t *out_err);
int64_t artha_tls_write(void *handle, const uint8_t *buf, size_t len, int32_t *out_err);
int64_t artha_tls_read(void *handle, uint8_t *buf, size_t len, int32_t *out_err);
void artha_tls_free(void *handle);

typedef struct ServerCfg {
    ArthaResource listener;
    SSL_CTX *ctx;
    int rounds;
} ServerCfg;

static int generate_self_signed(SSL_CTX *srv_ctx, char **out_pem, size_t *out_pem_len) {
    EVP_PKEY *pkey = EVP_PKEY_Q_keygen(NULL, NULL, "EC", "prime256v1");
    if (!pkey) return 0;

    X509 *x = X509_new();
    X509_set_version(x, 2);
    ASN1_INTEGER_set(X509_get_serialNumber(x), 1);
    X509_gmtime_adj(X509_getm_notBefore(x), 0);
    X509_gmtime_adj(X509_getm_notAfter(x), 3600);
    X509_set_pubkey(x, pkey);

    X509_NAME *name = X509_NAME_new();
    X509_NAME_add_entry_by_txt(name, "CN", MBSTRING_ASC, (const unsigned char *)"localhost", -1, -1, 0);
    X509_set_subject_name(x, name);
    X509_set_issuer_name(x, name);
    X509_NAME_free(name);

    X509V3_CTX vctx;
    X509V3_set_ctx_nodb(&vctx);
    X509V3_set_ctx(&vctx, x, x, NULL, NULL, 0);
    X509_EXTENSION *ext = X509V3_EXT_conf_nid(NULL, &vctx, NID_subject_alt_name, "DNS:localhost");
    if (!ext) { X509_free(x); EVP_PKEY_free(pkey); return 0; }
    X509_add_ext(x, ext, -1);
    X509_EXTENSION_free(ext);

    X509_EXTENSION *bc = X509V3_EXT_conf_nid(NULL, &vctx, NID_basic_constraints, "critical,CA:TRUE");
    if (bc) { X509_add_ext(x, bc, -1); X509_EXTENSION_free(bc); }

    if (!X509_sign(x, pkey, EVP_sha256())) {
        X509_free(x); EVP_PKEY_free(pkey); return 0;
    }

    int ok = (SSL_CTX_use_certificate(srv_ctx, x) == 1) && (SSL_CTX_use_PrivateKey(srv_ctx, pkey) == 1);
    BIO *mem = BIO_new(BIO_s_mem());
    if (ok && PEM_write_bio_X509(mem, x) == 1) {
        char *data = NULL;
        long len = BIO_get_mem_data(mem, &data);
        *out_pem = (char *)malloc((size_t)len);
        memcpy(*out_pem, data, (size_t)len);
        *out_pem_len = (size_t)len;
    } else {
        ok = 0;
    }
    BIO_free(mem);
    X509_free(x);
    EVP_PKEY_free(pkey);
    return ok;
}

static int srv_bio_write(BIO *b, const char *buf, int len) {
    ArthaResource *r = (ArthaResource *)BIO_get_data(b);
    int32_t err = 0;
    int64_t n = artha_net_res_send(r, (const uint8_t *)buf, (size_t)len, &err);
    return (n < 0) ? -1 : (int)n;
}
static int srv_bio_read(BIO *b, char *buf, int len) {
    ArthaResource *r = (ArthaResource *)BIO_get_data(b);
    int32_t err = 0;
    int64_t n = artha_net_res_recv(r, (uint8_t *)buf, (size_t)len, &err);
    return (n < 0) ? -1 : (int)n;
}
static long srv_bio_ctrl(BIO *b, int cmd, long num, void *ptr) {
    (void)b; (void)num; (void)ptr;
    return (cmd == BIO_CTRL_FLUSH) ? 1 : 0;
}

static void run_tls_server(ServerCfg *cfg) {
    BIO_METHOD *meth = BIO_meth_new(BIO_TYPE_SOURCE_SINK | 0x43, "srv_artha_sock");
    BIO_meth_set_write(meth, srv_bio_write);
    BIO_meth_set_read(meth, srv_bio_read);
    BIO_meth_set_ctrl(meth, srv_bio_ctrl);

    for (int i = 0; i < cfg->rounds; i++) {
        ArthaResource cs = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
        if (artha_net_res_tcp_accept(&cfg->listener, NULL, 0, NULL, NULL, &cs) != ARTHA_OK) break;
        SSL *ssl = SSL_new(cfg->ctx);
        BIO *bio = BIO_new(meth);
        BIO_set_init(bio, 1);
        BIO_set_data(bio, &cs);
        BIO_set_shutdown(bio, 0);
        SSL_set_bio(ssl, bio, bio);
        if (SSL_accept(ssl) == 1) {
            uint8_t buf[128];
            int n = SSL_read(ssl, buf, (int)sizeof(buf));
            if (n > 0) (void)SSL_write(ssl, buf, n);
            SSL_shutdown(ssl);
        }
        SSL_free(ssl);
        artha_net_res_close(&cs);
    }
    BIO_meth_free(meth);
}

#ifdef _WIN32
static DWORD WINAPI server_proc(LPVOID p) { run_tls_server((ServerCfg *)p); return 0; }
#else
static void *server_proc(void *p) { run_tls_server((ServerCfg *)p); return NULL; }
#endif

int main(void) {
    SSL_CTX *srv_ctx = SSL_CTX_new(TLS_server_method());
    if (!srv_ctx) return 1;
    SSL_CTX_set_min_proto_version(srv_ctx, TLS1_2_VERSION);

    char *ca_pem = NULL;
    size_t ca_len = 0;
    if (!generate_self_signed(srv_ctx, &ca_pem, &ca_len)) {
        fprintf(stderr, "FAIL: generate_self_signed\n");
        SSL_CTX_free(srv_ctx);
        return 2;
    }

    const char *host = "127.0.0.1";
    ArthaResource listener = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
    if (artha_net_res_tcp_listen((const uint8_t *)host, strlen(host), 0, 8, &listener) != ARTHA_OK) return 3;
    uint16_t port = 0;
    artha_net_res_local_port(&listener, &port);

    ServerCfg cfg = { listener, srv_ctx, 3 };
#ifdef _WIN32
    HANDLE th = CreateThread(NULL, 0, server_proc, &cfg, 0, NULL);
#else
    pthread_t th;
    pthread_create(&th, NULL, server_proc, &cfg);
#endif

    /* 1. Default system trust store MUST reject untrusted self-signed cert. */
    {
        ArthaResource c = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
        if (artha_net_res_tcp_connect((const uint8_t *)host, strlen(host), port, 2000, &c) != ARTHA_OK) return 4;
        int32_t err = 0;
        void *tls = artha_tls_connect_res(&c, (const uint8_t *)"localhost", 9, 1, &err);
        artha_net_res_close(&c);
        if (tls != NULL) {
            fprintf(stderr, "FAIL: system trust store accepted self-signed cert!\n");
            artha_tls_free(tls);
            return 5;
        }
    }

    /* 2. Pinned CA with wrong hostname MUST reject hostname mismatch. */
    {
        ArthaResource c = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
        if (artha_net_res_tcp_connect((const uint8_t *)host, strlen(host), port, 2000, &c) != ARTHA_OK) return 6;
        int32_t err = 0;
        void *tls = artha_tls_connect_res_with_ca(&c, (const uint8_t *)"wrong.example", 13,
                                                  (const uint8_t *)ca_pem, ca_len, &err);
        artha_net_res_close(&c);
        if (tls != NULL) {
            fprintf(stderr, "FAIL: TLS accepted hostname mismatch!\n");
            artha_tls_free(tls);
            return 7;
        }
    }

    /* 3. Pinned CA with matching hostname MUST succeed and echo encrypted payload. */
    {
        ArthaResource c = { ARTHA_INVALID_HANDLE_VALUE, ARTHA_RES_NONE, ARTHA_RES_BORROWED };
        if (artha_net_res_tcp_connect((const uint8_t *)host, strlen(host), port, 2000, &c) != ARTHA_OK) return 8;
        int32_t err = 0;
        void *tls = artha_tls_connect_res_with_ca(&c, (const uint8_t *)"localhost", 9,
                                                  (const uint8_t *)ca_pem, ca_len, &err);
        if (!tls) {
            fprintf(stderr, "FAIL: valid pinned-CA TLS handshake failed err=%d\n", err);
            artha_net_res_close(&c);
            return 9;
        }
        const char *msg = "artha-tls-loopback-ok";
        int64_t wn = artha_tls_write(tls, (const uint8_t *)msg, strlen(msg), &err);
        uint8_t buf[64];
        memset(buf, 0, sizeof(buf));
        int64_t rn = artha_tls_read(tls, buf, sizeof(buf), &err);
        artha_tls_free(tls);
        artha_net_res_close(&c);
        if (wn != (int64_t)strlen(msg) || rn != (int64_t)strlen(msg) ||
            memcmp(buf, msg, strlen(msg)) != 0) {
            fprintf(stderr, "FAIL: TLS echo mismatch wn=%lld rn=%lld\n", (long long)wn, (long long)rn);
            return 10;
        }
    }

#ifdef _WIN32
    WaitForSingleObject(th, INFINITE);
    CloseHandle(th);
#else
    pthread_join(th, NULL);
#endif
    artha_net_res_close(&listener);
    free(ca_pem);
    SSL_CTX_free(srv_ctx);
    printf("tls_loopback_test PASSED (untrusted rejected, hostname mismatch rejected, pinned CA echoed)\n");
    return 0;
}
