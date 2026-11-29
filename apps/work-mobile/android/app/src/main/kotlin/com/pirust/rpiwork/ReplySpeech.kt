package com.pirust.rpiwork

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.speech.tts.TextToSpeech
import android.speech.tts.UtteranceProgressListener
import io.flutter.plugin.common.MethodChannel
import java.util.Locale

internal class ReplySpeech(context: Context, private val channel: MethodChannel) {
    private val appContext = context.applicationContext
    private val preferences = appContext.getSharedPreferences("reply_read_aloud", Context.MODE_PRIVATE)
    private val main = Handler(Looper.getMainLooper())
    private var engine: TextToSpeech? = null
    private var ready = false
    private var foreground = false
    private var nextId = 0L
    private var pending: Utterance? = null

    private data class Utterance(
        val id: String,
        val text: String,
        val locale: Locale,
        val result: MethodChannel.Result,
    )

    init {
        channel.setMethodCallHandler { call, result ->
            when (call.method) {
                "speak" -> {
                    val text = call.argument<String>("text")
                    val language = call.argument<String>("language")
                    if (text.isNullOrBlank() || text.length > TextToSpeech.getMaxSpeechInputLength() ||
                        (language != "zh-CN" && language != "en-US")
                    ) {
                        result.error("invalid_utterance", null, null)
                    } else if (!foreground) {
                        result.success(false)
                    } else {
                        cancel()
                        pending = Utterance((++nextId).toString(), text, Locale.forLanguageTag(language), result)
                        if (engine == null) {
                            // Post even when an unavailable engine reports failure from its constructor.
                            engine = TextToSpeech(appContext) { status -> main.post { initialized(status) } }
                        } else if (ready) {
                            speak()
                        }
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
        engine?.shutdown()
        engine = null
        ready = false
    }

    private fun initialized(status: Int) {
        val tts = engine ?: return
        if (status != TextToSpeech.SUCCESS || tts.setOnUtteranceProgressListener(listener) != TextToSpeech.SUCCESS) {
            engine = null
            tts.shutdown()
            val request = pending ?: return
            pending = null
            request.result.error("engine_unavailable", null, null)
            return
        }
        ready = true
        speak()
    }

    private val listener = object : UtteranceProgressListener() {
        override fun onStart(utteranceId: String) = Unit

        override fun onDone(utteranceId: String) {
            complete(utteranceId, finished = true)
        }

        @Deprecated("Legacy text-to-speech engine callback")
        override fun onError(utteranceId: String) {
            complete(utteranceId, error = "speech_failed")
        }

        override fun onError(utteranceId: String, errorCode: Int) {
            val error = if (errorCode == TextToSpeech.ERROR_NOT_INSTALLED_YET) "voice_unavailable" else "speech_failed"
            complete(utteranceId, error = error)
        }

        override fun onStop(utteranceId: String, interrupted: Boolean) {
            complete(utteranceId)
        }
    }

    private fun speak() {
        val request = pending ?: return
        val tts = engine ?: return
        // Use an installed voice so reply text can be spoken without a network voice.
        val voice = tts.voices.orEmpty()
            .filter {
                it.locale.language == request.locale.language &&
                    !it.isNetworkConnectionRequired &&
                    TextToSpeech.Engine.KEY_FEATURE_NOT_INSTALLED !in it.features.orEmpty()
            }
            .maxWithOrNull(compareBy({ it.locale.country == request.locale.country }, { it.quality }))
        val error = when {
            voice == null || tts.setVoice(voice) != TextToSpeech.SUCCESS -> "voice_unavailable"
            tts.speak(request.text, TextToSpeech.QUEUE_FLUSH, null, request.id) != TextToSpeech.SUCCESS -> "speech_failed"
            else -> return
        }
        complete(request.id, error = error)
    }

    private fun complete(id: String, finished: Boolean = false, error: String? = null) {
        main.post {
            val request = pending?.takeIf { it.id == id } ?: return@post
            pending = null
            if (error == null) request.result.success(finished) else request.result.error(error, null, null)
        }
    }

    private fun cancel() {
        val request = pending ?: return
        pending = null
        if (ready) engine?.stop()
        request.result.success(false)
    }
}
