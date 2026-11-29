package com.pirust.rpiwork

import android.content.Context
import android.media.AudioAttributes
import android.media.MediaDataSource
import android.media.MediaPlayer
import io.flutter.plugin.common.MethodChannel

internal class ReplySpeech(context: Context, private val channel: MethodChannel) {
    private val preferences = context.applicationContext.getSharedPreferences("reply_read_aloud", Context.MODE_PRIVATE)
    private var foreground = false
    private var pending: Playback? = null

    private data class Playback(val player: MediaPlayer, val result: MethodChannel.Result)

    init {
        channel.setMethodCallHandler { call, result ->
            when (call.method) {
                "play" -> {
                    val audio = call.arguments as? ByteArray
                    if (audio == null || audio.isEmpty() || audio.size > 2 * 1024 * 1024) {
                        result.error("invalid_audio", null, null)
                    } else if (!foreground) {
                        result.success(false)
                    } else {
                        play(audio, result)
                    }
                }
                "stop" -> {
                    cancel()
                    result.success(null)
                }
                "getAutoReadEnabled" -> result.success(preferences.getBoolean("auto_read_enabled", false))
                "setAutoReadEnabled" -> {
                    val enabled = call.argument<Boolean>("enabled")
                    if (enabled == null) {
                        result.error("invalid_preference", null, null)
                    } else {
                        preferences.edit().putBoolean("auto_read_enabled", enabled).apply()
                        result.success(null)
                    }
                }
                else -> result.notImplemented()
            }
        }
    }

    fun setForeground(value: Boolean) {
        foreground = value
        if (!value) cancel()
    }

    fun close() {
        channel.setMethodCallHandler(null)
        setForeground(false)
    }

    private fun play(audio: ByteArray, result: MethodChannel.Result) {
        cancel()
        val player = MediaPlayer()
        pending = Playback(player, result)
        try {
            player.setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                    .build(),
            )
            player.setDataSource(object : MediaDataSource() {
                override fun getSize(): Long = audio.size.toLong()
                override fun close() = Unit
                override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
                    if (size == 0) return 0
                    if (position < 0 || position >= audio.size) return -1
                    val start = position.toInt()
                    val count = minOf(size, audio.size - start)
                    audio.copyInto(buffer, offset, start, start + count)
                    return count
                }
            })
            player.setOnPreparedListener {
                if (pending?.player === it) {
                    try {
                        it.start()
                    } catch (_: IllegalStateException) {
                        finish(it, failed = true)
                    }
                }
            }
            player.setOnCompletionListener { finish(it, completed = true) }
            player.setOnErrorListener { failed, _, _ ->
                finish(failed, failed = true)
                true
            }
            player.prepareAsync()
        } catch (_: Exception) {
            finish(player, failed = true)
        }
    }

    private fun finish(player: MediaPlayer, completed: Boolean = false, failed: Boolean = false) {
        val request = pending?.takeIf { it.player === player } ?: return
        pending = null
        player.release()
        if (failed) request.result.error("playback_failed", null, null) else request.result.success(completed)
    }

    private fun cancel() {
        pending?.let { finish(it.player) }
    }
}
