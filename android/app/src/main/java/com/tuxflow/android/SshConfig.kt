package com.tuxflow.android

import com.hierynomus.sshj.key.KeyAlgorithms
import net.schmizz.sshj.Config
import net.schmizz.sshj.DefaultConfig
import net.schmizz.sshj.common.Buffer
import net.schmizz.sshj.common.Factory
import net.schmizz.sshj.common.KeyType
import net.schmizz.sshj.signature.Signature
import net.schmizz.sshj.signature.SignatureECDSA
import org.bouncycastle.jce.provider.BouncyCastleProvider
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.PublicKey
import java.security.Security

/**
 * ecdsa-sha2-nistp256 with the private half in the Android Keystore. sshj's
 * own signer hands the key to whatever engine SecurityUtils picked
 * (BouncyCastle), which cannot use a Keystore handle; here signing goes
 * through a provider-less `Signature.getInstance`, which Android routes to
 * the Keystore, while sshj's class still does the wire encoding and host-key
 * verification.
 */
class KeystoreEcdsaSignature : Signature {
    private val sshj = SignatureECDSA.Factory256().create()
    private var signer: java.security.Signature? = null

    override fun getSignatureName(): String = sshj.signatureName
    override fun initVerify(pubkey: PublicKey) = sshj.initVerify(pubkey)
    override fun initSign(prvkey: PrivateKey) {
        signer = java.security.Signature.getInstance("SHA256withECDSA").apply { initSign(prvkey) }
    }
    override fun update(H: ByteArray) = update(H, 0, H.size)
    override fun update(H: ByteArray, off: Int, len: Int) {
        signer?.update(H, off, len) ?: sshj.update(H, off, len)
    }
    override fun sign(): ByteArray = signer!!.sign()
    override fun encode(sig: ByteArray): ByteArray = sshj.encode(sig)
    override fun verify(sig: ByteArray): Boolean = sshj.verify(sig)

    object Factory256 : Factory.Named<Signature> {
        override fun create(): Signature = KeystoreEcdsaSignature()
        override fun getName(): String = KeyType.ECDSA256.toString()
    }
}

/** sshj's defaults with the Keystore signer for our key type. */
fun sshConfig(): Config {
    // Android's own "BC" is a stripped copy; sshj wants the real one.
    if (Security.getProvider("BC")?.javaClass != BouncyCastleProvider::class.java) {
        Security.removeProvider("BC")
        Security.addProvider(BouncyCastleProvider())
    }
    return DefaultConfig().apply {
        keyAlgorithms = keyAlgorithms.map {
            if (it.name == KeyType.ECDSA256.toString()) {
                KeyAlgorithms.Factory(it.name, KeystoreEcdsaSignature.Factory256, KeyType.ECDSA256)
            } else {
                it
            }
        }
    }
}

/** OpenSSH's fingerprint: `SHA256:<base64, no padding>` of the key's wire form. */
fun fingerprint(key: PublicKey): String {
    val blob = Buffer.PlainBuffer().putPublicKey(key).compactData
    val digest = MessageDigest.getInstance("SHA-256").digest(blob)
    return "SHA256:" + android.util.Base64.encodeToString(digest, android.util.Base64.NO_WRAP or android.util.Base64.NO_PADDING)
}
