package com.tuxflow.android

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import android.util.Base64
import net.schmizz.sshj.common.Buffer
import net.schmizz.sshj.common.KeyType
import net.schmizz.sshj.userauth.keyprovider.KeyProvider
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.PrivateKey
import java.security.PublicKey
import java.security.spec.ECGenParameterSpec

/**
 * This device's SSH key: ECDSA P-256, made in the Android Keystore (StrongBox
 * where the phone has one) and never leaving it. The app holds a handle that
 * can sign, not the key; a backup, another app or a stolen APK data dir gets
 * nothing. Signing goes through [KeystoreEcdsaSignature].
 */
object DeviceKey {
    private const val ALIAS = "tuxflow-ssh"

    private fun store(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun entry(): KeyStore.PrivateKeyEntry {
        val ks = store()
        if (!ks.containsAlias(ALIAS)) generate()
        return store().getEntry(ALIAS, null) as KeyStore.PrivateKeyEntry
    }

    private fun generate() {
        fun spec(strongBox: Boolean) = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN)
            .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
            .setDigests(KeyProperties.DIGEST_SHA256)
            .apply { if (strongBox && Build.VERSION.SDK_INT >= 28) setIsStrongBoxBacked(true) }
            .build()
        val kpg = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore")
        try {
            kpg.initialize(spec(strongBox = true))
            kpg.generateKeyPair()
        } catch (e: StrongBoxUnavailableException) {
            kpg.initialize(spec(strongBox = false))
            kpg.generateKeyPair()
        }
    }

    val publicKey: PublicKey get() = entry().certificate.publicKey

    /** Whether the key lives in a separate secure chip rather than the TEE. */
    val strongBox: Boolean
        get() = runCatching {
            val factory = java.security.KeyFactory.getInstance(entry().privateKey.algorithm, "AndroidKeyStore")
            val info = factory.getKeySpec(entry().privateKey, android.security.keystore.KeyInfo::class.java)
            Build.VERSION.SDK_INT >= 31 && info.securityLevel == KeyProperties.SECURITY_LEVEL_STRONGBOX
        }.getOrDefault(false)

    /** The line for authorized_keys, without options. */
    fun publicLine(comment: String): String {
        val blob = Buffer.PlainBuffer().putPublicKey(publicKey).compactData
        return "${KeyType.ECDSA256} ${Base64.encodeToString(blob, Base64.NO_WRAP)} $comment"
    }

    val provider: KeyProvider = object : KeyProvider {
        override fun getPrivate(): PrivateKey = entry().privateKey
        override fun getPublic(): PublicKey = publicKey
        override fun getType(): KeyType = KeyType.ECDSA256
    }
}
