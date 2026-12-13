package app.tauri.securestore

import android.app.Activity
import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyInfo
import android.security.keystore.KeyProperties
import android.util.Base64
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.GCMParameterSpec

@InvokeArg
class RoundtripArgs {
    var alias: String = ""
    var secret: String = ""
}

/**
 * PH/0 spike: AES-256-GCM key generated inside AndroidKeyStore (never exported); the secret is
 * stored only as ciphertext in app-private preferences.
 */
@TauriPlugin
class SecureStorePlugin(private val activity: Activity) : Plugin(activity) {
    private val prefsName = "ph0_securestore"

    @Command
    fun roundtrip(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(RoundtripArgs::class.java)
            val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            if (ks.containsAlias(args.alias)) ks.deleteEntry(args.alias)

            val gen = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
            gen.init(
                KeyGenParameterSpec.Builder(
                    args.alias,
                    KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
                )
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build()
            )
            gen.generateKey()

            // Write: encrypt with the Keystore key, persist ciphertext and IV only.
            val wKey = (ks.getEntry(args.alias, null) as KeyStore.SecretKeyEntry).secretKey
            val enc = Cipher.getInstance("AES/GCM/NoPadding")
            enc.init(Cipher.ENCRYPT_MODE, wKey)
            val ct = enc.doFinal(args.secret.toByteArray(Charsets.UTF_8))
            val prefs = activity.getSharedPreferences(prefsName, Context.MODE_PRIVATE)
            prefs.edit()
                .putString(args.alias + ".ct", Base64.encodeToString(ct, Base64.NO_WRAP))
                .putString(args.alias + ".iv", Base64.encodeToString(enc.iv, Base64.NO_WRAP))
                .commit()

            // Read: a fresh Keystore handle and the persisted ciphertext.
            val ks2 = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            val rKey = (ks2.getEntry(args.alias, null) as KeyStore.SecretKeyEntry).secretKey
            val ct2 = Base64.decode(prefs.getString(args.alias + ".ct", ""), Base64.NO_WRAP)
            val iv2 = Base64.decode(prefs.getString(args.alias + ".iv", ""), Base64.NO_WRAP)
            val dec = Cipher.getInstance("AES/GCM/NoPadding")
            dec.init(Cipher.DECRYPT_MODE, rKey, GCMParameterSpec(128, iv2))
            val pt = String(dec.doFinal(ct2), Charsets.UTF_8)

            val info = keyInfo(rKey)
            val ret = JSObject()
            ret.put("value", pt)
            ret.put("ciphertextLen", ct2.size)
            ret.put("securityLevel", if (Build.VERSION.SDK_INT >= 31) info.securityLevel else -2)
            @Suppress("DEPRECATION")
            ret.put("insideSecureHardware", info.isInsideSecureHardware)
            invoke.resolve(ret)
        } catch (e: Exception) {
            invoke.reject(e.toString())
        }
    }

    private fun keyInfo(key: SecretKey): KeyInfo {
        val factory = SecretKeyFactory.getInstance(key.algorithm, "AndroidKeyStore")
        return factory.getKeySpec(key, KeyInfo::class.java) as KeyInfo
    }
}
