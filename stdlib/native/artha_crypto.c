/*
 * Artha Standard Library — Audited OpenSSL Cryptography Shim (artha_crypto.c)
 *
 * Uses OpenSSL libcrypto (EVP / RAND / CRYPTO) exclusively.
 * Zero custom cryptographic algorithms or protocols.
 */

#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <openssl/crypto.h>
#include <openssl/evp.h>
#include <openssl/hmac.h>
#include <openssl/rand.h>

#define ARTHA_CRYPTO_OK          0
#define ARTHA_CRYPTO_ERR_INVALID -1
#define ARTHA_CRYPTO_ERR_FAILED  -2
#define ARTHA_CRYPTO_ERR_VERIFY  -3

int32_t artha_crypto_random_bytes(uint8_t *buf, size_t len) {
    if (len == 0) return ARTHA_CRYPTO_OK;
    if (!buf || len > (size_t)INT32_MAX) return ARTHA_CRYPTO_ERR_INVALID;
    return (RAND_bytes(buf, (int)len) == 1) ? ARTHA_CRYPTO_OK : ARTHA_CRYPTO_ERR_FAILED;
}

int32_t artha_crypto_ct_eq(const uint8_t *a, const uint8_t *b, size_t len) {
    if (len == 0) return 1;
    if (!a || !b) return 0;
    return (CRYPTO_memcmp(a, b, len) == 0) ? 1 : 0;
}

void artha_crypto_zeroize(uint8_t *buf, size_t len) {
    if (buf && len > 0) OPENSSL_cleanse(buf, len);
}

int32_t artha_crypto_sha256(const uint8_t *data, size_t len, uint8_t *out32) {
    if (!out32 || (!data && len > 0)) return ARTHA_CRYPTO_ERR_INVALID;
    unsigned int olen = 0;
    if (EVP_Digest(data, len, out32, &olen, EVP_sha256(), NULL) != 1 || olen != 32) {
        return ARTHA_CRYPTO_ERR_FAILED;
    }
    return ARTHA_CRYPTO_OK;
}

int32_t artha_crypto_sha512(const uint8_t *data, size_t len, uint8_t *out64) {
    if (!out64 || (!data && len > 0)) return ARTHA_CRYPTO_ERR_INVALID;
    unsigned int olen = 0;
    if (EVP_Digest(data, len, out64, &olen, EVP_sha512(), NULL) != 1 || olen != 64) {
        return ARTHA_CRYPTO_ERR_FAILED;
    }
    return ARTHA_CRYPTO_OK;
}

int32_t artha_crypto_hmac_sha256(
    const uint8_t *key, size_t key_len,
    const uint8_t *data, size_t data_len,
    uint8_t *out32)
{
    if (!out32 || (!key && key_len > 0) || (!data && data_len > 0) || key_len > (size_t)INT32_MAX) {
        return ARTHA_CRYPTO_ERR_INVALID;
    }
    unsigned int olen = 0;
    if (!HMAC(EVP_sha256(), key, (int)key_len, data, data_len, out32, &olen) || olen != 32) {
        return ARTHA_CRYPTO_ERR_FAILED;
    }
    return ARTHA_CRYPTO_OK;
}

/* AES-256-GCM authenticated encryption: key=32 bytes, nonce=12 bytes, tag=16 bytes */
int32_t artha_crypto_aead_seal(
    const uint8_t *key32,
    const uint8_t *nonce12,
    const uint8_t *aad, size_t aad_len,
    const uint8_t *pt, size_t pt_len,
    uint8_t *ct_out,
    uint8_t *tag16_out)
{
    if (!key32 || !nonce12 || !tag16_out || (!pt && pt_len > 0) || (!ct_out && pt_len > 0) ||
        pt_len > (size_t)INT32_MAX || aad_len > (size_t)INT32_MAX) {
        return ARTHA_CRYPTO_ERR_INVALID;
    }
    EVP_CIPHER_CTX *ctx = EVP_CIPHER_CTX_new();
    if (!ctx) return ARTHA_CRYPTO_ERR_FAILED;
    int len = 0;
    int ok = EVP_EncryptInit_ex(ctx, EVP_aes_256_gcm(), NULL, NULL, NULL) == 1
        && EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_SET_IVLEN, 12, NULL) == 1
        && EVP_EncryptInit_ex(ctx, NULL, NULL, key32, nonce12) == 1;
    if (ok && aad_len > 0) {
        ok = EVP_EncryptUpdate(ctx, NULL, &len, aad, (int)aad_len) == 1;
    }
    if (ok && pt_len > 0) {
        ok = EVP_EncryptUpdate(ctx, ct_out, &len, pt, (int)pt_len) == 1;
    }
    int fin_len = 0;
    if (ok) ok = EVP_EncryptFinal_ex(ctx, ct_out ? (ct_out + len) : NULL, &fin_len) == 1;
    if (ok) ok = EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_GET_TAG, 16, tag16_out) == 1;
    EVP_CIPHER_CTX_free(ctx);
    return ok ? ARTHA_CRYPTO_OK : ARTHA_CRYPTO_ERR_FAILED;
}

int32_t artha_crypto_aead_open(
    const uint8_t *key32,
    const uint8_t *nonce12,
    const uint8_t *aad, size_t aad_len,
    const uint8_t *ct, size_t ct_len,
    const uint8_t *tag16,
    uint8_t *pt_out)
{
    if (!key32 || !nonce12 || !tag16 || (!ct && ct_len > 0) || (!pt_out && ct_len > 0) ||
        ct_len > (size_t)INT32_MAX || aad_len > (size_t)INT32_MAX) {
        return ARTHA_CRYPTO_ERR_INVALID;
    }
    EVP_CIPHER_CTX *ctx = EVP_CIPHER_CTX_new();
    if (!ctx) return ARTHA_CRYPTO_ERR_FAILED;
    int len = 0;
    int ok = EVP_DecryptInit_ex(ctx, EVP_aes_256_gcm(), NULL, NULL, NULL) == 1
        && EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_SET_IVLEN, 12, NULL) == 1
        && EVP_DecryptInit_ex(ctx, NULL, NULL, key32, nonce12) == 1;
    if (ok && aad_len > 0) {
        ok = EVP_DecryptUpdate(ctx, NULL, &len, aad, (int)aad_len) == 1;
    }
    if (ok && ct_len > 0) {
        ok = EVP_DecryptUpdate(ctx, pt_out, &len, ct, (int)ct_len) == 1;
    }
    if (ok) {
        ok = EVP_CIPHER_CTX_ctrl(ctx, EVP_CTRL_GCM_SET_TAG, 16, (void *)tag16) == 1;
    }
    int fin_len = 0;
    int verified = ok && (EVP_DecryptFinal_ex(ctx, pt_out ? (pt_out + len) : NULL, &fin_len) > 0);
    EVP_CIPHER_CTX_free(ctx);
    if (!verified) {
        if (pt_out && ct_len > 0) OPENSSL_cleanse(pt_out, ct_len);
        return ARTHA_CRYPTO_ERR_VERIFY;
    }
    return ARTHA_CRYPTO_OK;
}

/* Password hashing via PBKDF2-HMAC-SHA256 (default >= 210_000 iterations recommended). */
int32_t artha_crypto_pbkdf2_sha256(
    const uint8_t *password, size_t pass_len,
    const uint8_t *salt, size_t salt_len,
    uint32_t iterations,
    uint8_t *out_key, size_t key_len)
{
    if ((!password && pass_len > 0) || (!salt && salt_len > 0) || !out_key ||
        iterations == 0 || pass_len > (size_t)INT32_MAX ||
        salt_len > (size_t)INT32_MAX || key_len > (size_t)INT32_MAX) {
        return ARTHA_CRYPTO_ERR_INVALID;
    }
    int rc = PKCS5_PBKDF2_HMAC(
        (const char *)password, (int)pass_len,
        salt, (int)salt_len,
        (int)iterations, EVP_sha256(),
        (int)key_len, out_key);
    return (rc == 1) ? ARTHA_CRYPTO_OK : ARTHA_CRYPTO_ERR_FAILED;
}

/* Ed25519 keygen, sign, verify (32-byte priv/pub, 64-byte sig) */
int32_t artha_crypto_ed25519_keygen(uint8_t *priv32, uint8_t *pub32) {
    if (!priv32 || !pub32) return ARTHA_CRYPTO_ERR_INVALID;
    EVP_PKEY_CTX *kctx = EVP_PKEY_CTX_new_id(EVP_PKEY_ED25519, NULL);
    if (!kctx) return ARTHA_CRYPTO_ERR_FAILED;
    EVP_PKEY *pkey = NULL;
    int ok = EVP_PKEY_keygen_init(kctx) == 1 && EVP_PKEY_keygen(kctx, &pkey) == 1;
    EVP_PKEY_CTX_free(kctx);
    if (!ok || !pkey) {
        if (pkey) EVP_PKEY_free(pkey);
        return ARTHA_CRYPTO_ERR_FAILED;
    }
    size_t pl = 32, pbl = 32;
    ok = EVP_PKEY_get_raw_private_key(pkey, priv32, &pl) == 1 && pl == 32
        && EVP_PKEY_get_raw_public_key(pkey, pub32, &pbl) == 1 && pbl == 32;
    EVP_PKEY_free(pkey);
    return ok ? ARTHA_CRYPTO_OK : ARTHA_CRYPTO_ERR_FAILED;
}

int32_t artha_crypto_ed25519_sign(const uint8_t *priv32, const uint8_t *msg, size_t msg_len, uint8_t *sig64) {
    if (!priv32 || !sig64 || (!msg && msg_len > 0)) return ARTHA_CRYPTO_ERR_INVALID;
    EVP_PKEY *pkey = EVP_PKEY_new_raw_private_key(EVP_PKEY_ED25519, NULL, priv32, 32);
    if (!pkey) return ARTHA_CRYPTO_ERR_FAILED;
    EVP_MD_CTX *mctx = EVP_MD_CTX_new();
    size_t slen = 64;
    int ok = mctx != NULL
        && EVP_DigestSignInit(mctx, NULL, NULL, NULL, pkey) == 1
        && EVP_DigestSign(mctx, sig64, &slen, msg, msg_len) == 1
        && slen == 64;
    if (mctx) EVP_MD_CTX_free(mctx);
    EVP_PKEY_free(pkey);
    return ok ? ARTHA_CRYPTO_OK : ARTHA_CRYPTO_ERR_FAILED;
}

int32_t artha_crypto_ed25519_verify(const uint8_t *pub32, const uint8_t *msg, size_t msg_len, const uint8_t *sig64) {
    if (!pub32 || !sig64 || (!msg && msg_len > 0)) return ARTHA_CRYPTO_ERR_INVALID;
    EVP_PKEY *pkey = EVP_PKEY_new_raw_public_key(EVP_PKEY_ED25519, NULL, pub32, 32);
    if (!pkey) return ARTHA_CRYPTO_ERR_FAILED;
    EVP_MD_CTX *mctx = EVP_MD_CTX_new();
    int ok = mctx != NULL
        && EVP_DigestVerifyInit(mctx, NULL, NULL, NULL, pkey) == 1
        && EVP_DigestVerify(mctx, sig64, 64, msg, msg_len) == 1;
    if (mctx) EVP_MD_CTX_free(mctx);
    EVP_PKEY_free(pkey);
    return ok ? ARTHA_CRYPTO_OK : ARTHA_CRYPTO_ERR_VERIFY;
}
