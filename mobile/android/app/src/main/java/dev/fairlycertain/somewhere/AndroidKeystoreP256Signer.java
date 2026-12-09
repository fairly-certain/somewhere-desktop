package dev.fairlycertain.somewhere;

import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyInfo;
import android.security.keystore.KeyProperties;
import android.security.keystore.StrongBoxUnavailableException;

import java.io.IOException;
import java.security.GeneralSecurityException;
import java.security.KeyFactory;
import java.security.KeyPairGenerator;
import java.security.KeyStore;
import java.security.MessageDigest;
import java.security.PrivateKey;
import java.security.SecureRandom;
import java.security.Signature;
import java.security.cert.Certificate;
import java.security.spec.ECGenParameterSpec;

import uniffi.sw_client_remote.HardwareP256SignerFfi;

/**
 * Hardware-bound {@code P-256} controller identity (ADR-006 §1), handed to Rust as the
 * {@link HardwareP256SignerFfi} behind {@code RemoteSomewhereController.newWithHardwareSigner}.
 * Rust builds and signs every seat request, pairing redemption, lockdown and RFC 9266 exporter
 * binding; this class only returns the SPKI and signs the bytes it is given.
 *
 * <p>The key is generated inside Android Keystore with {@link KeyGenParameterSpec} (EC
 * {@code secp256r1}, {@code PURPOSE_SIGN}, {@code SHA-256}). It prefers StrongBox and falls back
 * to the TEE when the device has no StrongBox. The legacy {@code KeyPairGeneratorSpec} API is not
 * used because it cannot request EC keys or StrongBox, and this app targets API 30+.
 *
 * <p>Controller id: {@code p256:<64-hex sha256(SubjectPublicKeyInfo DER)>}.
 */
public final class AndroidKeystoreP256Signer implements HardwareP256SignerFfi {
    /** Where the private key lives. */
    public enum Custody {
        STRONGBOX("strongbox"),
        TEE("tee"),
        SOFTWARE("software");

        public final String wire;

        Custody(String wire) {
            this.wire = wire;
        }
    }

    public static final String DEFAULT_ALIAS = "somewhere-controller-p256-v1";
    private static final String KEYSTORE = "AndroidKeyStore";
    private static final SecureRandom RANDOM = new SecureRandom();

    private final PrivateKey privateKey;
    private final byte[] spki;
    private final Custody custody;

    private AndroidKeystoreP256Signer(PrivateKey privateKey, byte[] spki, Custody custody) {
        this.privateKey = privateKey;
        this.spki = spki;
        this.custody = custody;
    }

    /** Load the controller key for {@code alias}, generating it on first use. */
    public static AndroidKeystoreP256Signer loadOrCreate(String alias)
            throws GeneralSecurityException, IOException {
        KeyStore ks = KeyStore.getInstance(KEYSTORE);
        ks.load(null);
        if (!ks.containsAlias(alias)) {
            try {
                generate(alias, true);
            } catch (StrongBoxUnavailableException e) {
                generate(alias, false);
            }
        }
        PrivateKey key = (PrivateKey) ks.getKey(alias, null);
        Certificate cert = ks.getCertificate(alias);
        if (key == null || cert == null) {
            throw new GeneralSecurityException("Keystore alias " + alias + " has no key pair");
        }
        return new AndroidKeystoreP256Signer(key, cert.getPublicKey().getEncoded(), custodyOf(key));
    }

    private static void generate(String alias, boolean strongBox) throws GeneralSecurityException {
        KeyPairGenerator kpg =
                KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, KEYSTORE);
        kpg.initialize(new KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
                .setAlgorithmParameterSpec(new ECGenParameterSpec("secp256r1"))
                .setDigests(KeyProperties.DIGEST_SHA256)
                .setUserAuthenticationRequired(false)
                .setIsStrongBoxBacked(strongBox)
                .build());
        kpg.generateKeyPair();
    }

    private static Custody custodyOf(PrivateKey key) {
        try {
            KeyFactory factory = KeyFactory.getInstance(key.getAlgorithm(), KEYSTORE);
            KeyInfo info = factory.getKeySpec(key, KeyInfo.class);
            switch (info.getSecurityLevel()) {
                case KeyProperties.SECURITY_LEVEL_STRONGBOX:
                    return Custody.STRONGBOX;
                case KeyProperties.SECURITY_LEVEL_TRUSTED_ENVIRONMENT:
                    return Custody.TEE;
                default:
                    return Custody.SOFTWARE;
            }
        } catch (GeneralSecurityException e) {
            return Custody.SOFTWARE;
        }
    }

    public Custody custody() {
        return custody;
    }

    /** DER-encoded {@code SubjectPublicKeyInfo}. */
    public byte[] publicKeySpki() {
        return spki.clone();
    }

    /** {@code p256:<sha256(SPKI)>}. */
    public String controllerId() {
        try {
            return "p256:" + hex(MessageDigest.getInstance("SHA-256").digest(spki));
        } catch (GeneralSecurityException e) {
            throw new IllegalStateException("SHA-256 unavailable", e);
        }
    }

    /** ECDSA-P256-SHA256 signature (DER). */
    public byte[] sign(byte[] payload) throws GeneralSecurityException {
        Signature sig = Signature.getInstance("SHA256withECDSA");
        sig.initSign(privateKey);
        sig.update(payload);
        return sig.sign();
    }

    /** {@link HardwareP256SignerFfi}: the public key as SPKI DER. */
    @Override
    public byte[] spkiDer() {
        return publicKeySpki();
    }

    /**
     * {@link HardwareP256SignerFfi}: ECDSA-P256-SHA256 over {@code message}; the Keystore hashes.
     * A failure surfaces in Rust as {@code RemoteFfiError::Signer}.
     */
    @Override
    public byte[] signMessage(byte[] message) {
        try {
            return sign(message);
        } catch (GeneralSecurityException e) {
            throw new IllegalStateException("Android Keystore signing failed: " + e.getMessage(), e);
        }
    }

    public static String randomHex(int bytes) {
        byte[] buf = new byte[bytes];
        RANDOM.nextBytes(buf);
        return hex(buf);
    }

    static String hex(byte[] bytes) {
        StringBuilder sb = new StringBuilder(bytes.length * 2);
        for (byte b : bytes) {
            sb.append(String.format("%02x", b & 0xff));
        }
        return sb.toString();
    }
}
