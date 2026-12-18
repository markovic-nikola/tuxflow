package com.tuxflow.android

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.media.ExifInterface
import android.net.Uri
import android.os.Build
import java.io.ByteArrayOutputStream
import kotlin.math.max
import kotlin.math.roundToInt

/** An image as `tuxflow-agents --upload` takes it: the bytes and `png` or `jpg`. */
class PreparedImage(val bytes: ByteArray, val ext: String)

/**
 * Images on their way from the phone to an agent. Every one is decoded and
 * encoded again, never sent as picked: a phone photo carries its GPS
 * position in its EXIF, which a re-encode leaves behind, and a 12 MP camera
 * shot is ~4 MB where the agent scales anything past ~1.5k px down anyway.
 */
object Images {
    /** The long side an image is shrunk to. */
    const val MAX_SIDE = 2000

    /** How many images one share or pick sends. */
    const val MAX_COUNT = 5

    private const val JPEG_QUALITY = 88

    /**
     * [uri] shrunk to [MAX_SIDE] and re-encoded: a PNG stays PNG (a
     * screenshot's text stays sharp), anything with transparency becomes
     * one, everything else JPEG. Blocking; throws when it is not an image.
     */
    fun prepare(context: Context, uri: Uri): PreparedImage {
        val mime = context.contentResolver.getType(uri)
        val bitmap = decode(context, uri)
        val png = mime == "image/png" || bitmap.hasAlpha()
        val out = ByteArrayOutputStream()
        val format = if (png) Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG
        check(bitmap.compress(format, if (png) 100 else JPEG_QUALITY, out)) { "The image could not be encoded." }
        bitmap.recycle()
        return PreparedImage(out.toByteArray(), if (png) "png" else "jpg")
    }

    private fun decode(context: Context, uri: Uri): Bitmap {
        if (Build.VERSION.SDK_INT >= 28) {
            // Turns the picture upright by its EXIF itself.
            return ImageDecoder.decodeBitmap(ImageDecoder.createSource(context.contentResolver, uri)) { decoder, info, _ ->
                decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                val (w, h) = fitted(info.size.width, info.size.height)
                if (w != info.size.width) decoder.setTargetSize(w, h)
            }
        }
        val resolver = context.contentResolver
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        resolver.openInputStream(uri).use { BitmapFactory.decodeStream(it, null, bounds) }
        require(bounds.outWidth > 0) { "That is not an image." }
        var sample = 1
        while (max(bounds.outWidth, bounds.outHeight) / (sample * 2) >= MAX_SIDE) sample *= 2
        val raw = resolver.openInputStream(uri).use {
            BitmapFactory.decodeStream(it, null, BitmapFactory.Options().apply { inSampleSize = sample })
        } ?: throw IllegalArgumentException("That is not an image.")
        val (w, h) = fitted(raw.width, raw.height)
        val degrees = resolver.openInputStream(uri).use { s ->
            when (s?.let { ExifInterface(it).getAttributeInt(ExifInterface.TAG_ORIENTATION, 0) }) {
                ExifInterface.ORIENTATION_ROTATE_90 -> 90
                ExifInterface.ORIENTATION_ROTATE_180 -> 180
                ExifInterface.ORIENTATION_ROTATE_270 -> 270
                else -> 0
            }
        }
        val m = Matrix().apply {
            postScale(w.toFloat() / raw.width, h.toFloat() / raw.height)
            postRotate(degrees.toFloat())
        }
        return Bitmap.createBitmap(raw, 0, 0, raw.width, raw.height, m, true)
    }

    /** [w]×[h] shrunk to fit [MAX_SIDE], aspect kept; never enlarged. */
    internal fun fitted(w: Int, h: Int): Pair<Int, Int> {
        val long = max(w, h)
        if (long <= MAX_SIDE) return w to h
        val scale = MAX_SIDE.toDouble() / long
        return (w * scale).roundToInt().coerceAtLeast(1) to (h * scale).roundToInt().coerceAtLeast(1)
    }
}
