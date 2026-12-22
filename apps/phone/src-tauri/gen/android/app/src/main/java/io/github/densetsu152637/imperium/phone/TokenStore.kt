package io.github.densetsu152637.imperium.phone

import android.app.Activity
import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.Base64
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.security.KeyStore
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

@InvokeArg
class SaveArgs {
  var computer: String = ""
  var token: String = ""
}

@InvokeArg
class ComputerArgs {
  var computer: String = ""
}

/**
 * The device tokens, one per paired computer (`src/credential/android.rs`, its only caller). Each is
 * encrypted with an AES-256-GCM key made inside the Android Keystore, which cannot be exported; the
 * app's private preferences hold the ciphertext only. The computer's id is authenticated with it,
 * so one computer's token cannot be read as another's. Failures say which step failed and never
 * what they were given: an exception's text can repeat the arguments.
 */
@TauriPlugin
class TokenStore(private val activity: Activity) : Plugin(activity) {
  private val preferences
    get() = activity.getSharedPreferences("device-tokens", Context.MODE_PRIVATE)

  @Command
  fun save(invoke: Invoke) = answer(invoke, "save") {
    val args = invoke.parseArgs(SaveArgs::class.java)
    val cipher = Cipher.getInstance(TRANSFORMATION)
    cipher.init(Cipher.ENCRYPT_MODE, storedKey() ?: newKey())
    cipher.updateAAD(args.computer.toByteArray(Charsets.UTF_8))
    val ciphertext = cipher.doFinal(args.token.toByteArray(Charsets.UTF_8))
    val saved = preferences.edit()
      .putString(args.computer, "${encode(cipher.iv)}.${encode(ciphertext)}")
      .commit()
    check(saved)
    null
  }

  /** Resolves with no token when there is none, or when its key is gone: the phone must pair again. */
  @Command
  fun load(invoke: Invoke) = answer(invoke, "load") {
    val computer = invoke.parseArgs(ComputerArgs::class.java).computer
    val result = JSObject()
    val stored = preferences.getString(computer, null)
    val key = storedKey()
    if (stored != null && key != null) {
      decrypt(stored, key, computer)?.let { result.put("token", it) }
    }
    result
  }

  @Command
  fun remove(invoke: Invoke) = answer(invoke, "remove") {
    val computer = invoke.parseArgs(ComputerArgs::class.java).computer
    check(preferences.edit().remove(computer).commit())
    null
  }

  private fun decrypt(stored: String, key: SecretKey, computer: String): String? {
    val (iv, ciphertext) = stored.split('.').map { Base64.decode(it, Base64.NO_WRAP) }
    return try {
      val cipher = Cipher.getInstance(TRANSFORMATION)
      cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BITS, iv))
      cipher.updateAAD(computer.toByteArray(Charsets.UTF_8))
      String(cipher.doFinal(ciphertext), Charsets.UTF_8)
    } catch (_: AEADBadTagException) {
      null
    } catch (_: KeyPermanentlyInvalidatedException) {
      null
    }
  }

  private fun storedKey(): SecretKey? {
    val keystore = KeyStore.getInstance(KEYSTORE).apply { load(null) }
    return keystore.getKey(KEY_ALIAS, null) as SecretKey?
  }

  private fun newKey(): SecretKey {
    val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE)
    val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
    generator.init(
      KeyGenParameterSpec.Builder(KEY_ALIAS, purposes)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .setKeySize(256)
        .build()
    )
    return generator.generateKey()
  }

  private fun encode(bytes: ByteArray): String = Base64.encodeToString(bytes, Base64.NO_WRAP)

  private fun answer(invoke: Invoke, step: String, body: () -> JSObject?) {
    val result = try {
      body()
    } catch (_: Exception) {
      invoke.reject("the token store failed to $step")
      return
    }
    if (result == null) invoke.resolve() else invoke.resolve(result)
  }

  private companion object {
    const val KEYSTORE = "AndroidKeyStore"
    const val KEY_ALIAS = "imperium.phone.device-tokens"
    const val TRANSFORMATION = "AES/GCM/NoPadding"
    const val TAG_BITS = 128
  }
}
