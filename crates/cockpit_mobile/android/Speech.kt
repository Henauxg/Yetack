package dev.dioxus.main

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.speech.ModelDownloadListener
import android.speech.RecognitionListener
import android.speech.RecognitionSupport
import android.speech.RecognitionSupportCallback
import android.speech.RecognizerIntent
import android.speech.SpeechRecognizer
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.annotation.RequiresApi
import androidx.lifecycle.Lifecycle
import java.util.Locale
import org.json.JSONArray
import org.json.JSONObject

// The phone's speech recognizer, which the page's ui/dictation.js calls as `window.yetackSpeech`.
// It answers through `window.yetackHeard`, with the events of speech.rs. The page calls from a
// thread of its own, and the recognizer answers and takes calls on the main one.
class Speech(private val activity: MainActivity, private val page: WebView) {
    private val main = Handler(Looper.getMainLooper())

    // What waits for the user's answer about the microphone.
    private var asked: Request? = null
    private var listening: Listening? = null

    private class Request(val session: Int, val onDevice: Boolean, val language: String)

    @JavascriptInterface
    fun recognizes(): Boolean = recognizesAlone() || SpeechRecognizer.isRecognitionAvailable(activity)

    @JavascriptInterface
    fun support(mayAskService: Boolean) {
        main.post { Support(mayAskService).ask() }
    }

    @JavascriptInterface
    fun listen(session: Int, engine: String, language: String) {
        main.post {
            // A question that shows already answers for the last request.
            val isAsking = asked != null
            end()
            val request = Request(session, engine == ON_DEVICE, language)
            if (mayRecord()) {
                begin(request)
            } else {
                asked = request
                if (!isAsking) activity.requestPermissions(arrayOf(MICROPHONE), MICROPHONE_REQUEST)
            }
        }
    }

    @JavascriptInterface
    fun stop() {
        main.post { listening?.stop() }
    }

    @JavascriptInterface
    fun cancel() {
        main.post { end() }
    }

    @JavascriptInterface
    fun download(language: String) {
        main.post {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) startDownload(language)
        }
    }

    @JavascriptInterface
    fun openSettings() {
        val app = Uri.fromParts("package", activity.packageName, null)
        activity.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, app))
    }

    // The user answered about the microphone.
    fun permissionAnswered() {
        val request = asked ?: return
        asked = null
        if (mayRecord()) begin(request) else fail(request.session, "refused")
    }

    // The app went behind, where it may not listen.
    fun leave() {
        val left = listening ?: return
        end()
        say("ended", left.session)
    }

    private fun end() {
        asked = null
        listening?.close()
        listening = null
    }

    private fun mayRecord() =
        activity.checkSelfPermission(MICROPHONE) == PackageManager.PERMISSION_GRANTED

    private fun recognizesAlone() =
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
            SpeechRecognizer.isOnDeviceRecognitionAvailable(activity)

    private fun recognizer(onDevice: Boolean): SpeechRecognizer =
        if (onDevice && Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            SpeechRecognizer.createOnDeviceSpeechRecognizer(activity)
        } else {
            SpeechRecognizer.createSpeechRecognizer(activity)
        }

    private fun begin(request: Request) {
        // The user left while the phone said what it recognizes.
        if (!activity.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) {
            return say("ended", request.session)
        }
        listening = Listening(request).also { it.start() }
    }

    private fun intent(language: String) =
        Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
            .putExtra(RecognizerIntent.EXTRA_LANGUAGE, language)

    private fun fail(session: Int, problem: String) {
        tell(event("failed", session).put("problem", problem))
    }

    private fun say(type: String, session: Int, text: String? = null) {
        tell(event(type, session).put("text", text))
    }

    private fun event(type: String, session: Int) =
        JSONObject().put("type", type).put("session", session)

    private fun tell(event: JSONObject) {
        page.evaluateJavascript("window.yetackHeard?.($event)", null)
    }

    private fun named(tag: String): JSONObject {
        val locale = Locale.forLanguageTag(tag)
        return JSONObject()
            .put("tag", tag)
            .put("name", locale.getDisplayLanguage(Locale.ENGLISH))
            .put("region", locale.getDisplayCountry(Locale.ENGLISH))
    }

    @RequiresApi(Build.VERSION_CODES.TIRAMISU)
    private fun startDownload(language: String) {
        val recognizer = recognizer(onDevice = true)
        val name = named(language).getString("name")
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            recognizer.triggerModelDownload(intent(language))
            // It takes the call only once it is connected, and never says that it did.
            main.postDelayed({ recognizer.destroy() }, DOWNLOAD_ASKED_MS)
            return
        }
        val listener = object : ModelDownloadListener {
            override fun onProgress(completedPercent: Int) {}

            override fun onSuccess() = done("downloaded")

            // Android downloads it later, such as on Wi-Fi.
            override fun onScheduled() = recognizer.destroy()

            override fun onError(error: Int) = done("download_failed")

            private fun done(type: String) {
                recognizer.destroy()
                tell(JSONObject().put("type", type).put("language", name))
            }
        }
        recognizer.triggerModelDownload(intent(language), activity.mainExecutor, listener)
    }

    // What the phone recognizes: its own languages, then the service's when it may be asked.
    private inner class Support(private val mayAskService: Boolean) {
        private val onDevice = recognizesAlone()
        private val service = SpeechRecognizer.isRecognitionAvailable(activity)
        private var own: RecognitionSupport? = null
        private var online: List<String> = emptyList()

        fun ask() {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return answer()
            if (!onDevice) return askService()
            query(onDevice = true) { support ->
                own = support
                askService()
            }
        }

        @RequiresApi(Build.VERSION_CODES.TIRAMISU)
        private fun askService() {
            if (!service || !mayAskService) return answer()
            query(onDevice = false) { support ->
                online = support?.onlineLanguages ?: emptyList()
                answer()
            }
        }

        // `null`: the recognizer does not say, or takes too long to.
        @RequiresApi(Build.VERSION_CODES.TIRAMISU)
        private fun query(onDevice: Boolean, then: (RecognitionSupport?) -> Unit) {
            val recognizer = recognizer(onDevice)
            var isDone = false
            fun done(support: RecognitionSupport?) {
                if (isDone) return
                isDone = true
                recognizer.destroy()
                then(support)
            }
            val callback = object : RecognitionSupportCallback {
                override fun onSupportResult(support: RecognitionSupport) = done(support)

                override fun onError(error: Int) = done(null)
            }
            main.postDelayed({ done(null) }, SUPPORT_MS)
            val language = Locale.getDefault().toLanguageTag()
            recognizer.checkRecognitionSupport(intent(language), activity.mainExecutor, callback)
        }

        private fun answer() {
            var installed = emptyList<String>()
            var pending = emptyList<String>()
            var downloadable = emptyList<String>()
            val own = own
            if (own != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                installed = own.installedOnDeviceLanguages
                pending = own.pendingOnDeviceLanguages - installed.toSet()
                downloadable = own.supportedOnDeviceLanguages - installed.toSet() - pending.toSet()
            }
            val listed = { tags: List<String> -> JSONArray(tags.map(::named)) }
            tell(
                JSONObject()
                    .put("type", "support")
                    .put("phone_language", named(Locale.getDefault().toLanguageTag()))
                    .put("on_device", onDevice)
                    .put("service", service)
                    // A recognizer that lists nothing at all does not say either.
                    .put("is_listed", (installed + pending + downloadable).isNotEmpty())
                    .put("installed", listed(installed))
                    .put("pending", listed(pending))
                    .put("downloadable", listed(downloadable))
                    .put("online", listed(online)),
            )
        }
    }

    // Listens until the user is done. A recognizer ends after each sentence or silence, so it
    // starts again, until nothing is said for a while.
    private inner class Listening(request: Request) : RecognitionListener {
        val session = request.session
        private val recognizer = recognizer(request.onDevice)
        private val intent = intent(request.language)
            .putExtra(RecognizerIntent.EXTRA_PARTIAL_RESULTS, true)
            .putExtra(RecognizerIntent.EXTRA_PREFER_OFFLINE, request.onDevice)
        private var words = ""
        private var heardAt = SystemClock.elapsedRealtime()
        private var isStopping = false
        private var isClosed = false
        private var failures = 0

        init {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                val silence = RecognizerIntent.EXTRA_SPEECH_INPUT_COMPLETE_SILENCE_LENGTH_MILLIS
                intent
                    .putExtra(RecognizerIntent.EXTRA_SEGMENTED_SESSION, silence)
                    .putExtra(silence, SILENCE_MS)
                    .putExtra(
                        RecognizerIntent.EXTRA_ENABLE_FORMATTING,
                        RecognizerIntent.FORMATTING_OPTIMIZE_QUALITY,
                    )
                    .putExtra(RecognizerIntent.EXTRA_MASK_OFFENSIVE_WORDS, false)
            }
            recognizer.setRecognitionListener(this)
        }

        fun start() = recognizer.startListening(intent)

        fun stop() {
            isStopping = true
            recognizer.stopListening()
        }

        fun close() {
            isClosed = true
            recognizer.destroy()
        }

        override fun onReadyForSpeech(params: Bundle?) {
            if (!isClosed) say("ready", session)
        }

        override fun onRmsChanged(rmsdB: Float) {
            if (isClosed) return
            val level = ((rmsdB - QUIET_DB) / (LOUD_DB - QUIET_DB)).coerceIn(0f, 1f)
            tell(JSONObject().put("type", "level").put("level", level.toDouble()))
        }

        override fun onPartialResults(partialResults: Bundle?) {
            val text = text(partialResults)
            if (isClosed || text.isEmpty()) return
            hear(text)
            words = text
            say("words", session, text)
        }

        override fun onResults(results: Bundle?) {
            settle(text(results))
            goOn()
        }

        override fun onSegmentResults(segmentResults: Bundle) = settle(text(segmentResults))

        override fun onEndOfSegmentedSession() = goOn()

        override fun onError(error: Int) {
            if (isClosed) return
            val isSilence =
                error == SpeechRecognizer.ERROR_NO_MATCH || error == SpeechRecognizer.ERROR_SPEECH_TIMEOUT
            // One that just ended may not be ready to start again.
            val mayPass = error == SpeechRecognizer.ERROR_RECOGNIZER_BUSY ||
                error == SpeechRecognizer.ERROR_CLIENT
            if (isStopping || isSilence) {
                goOn()
            } else if (mayPass && failures < MAX_FAILURES) {
                failures += 1
                settle("")
                startSoon()
            } else {
                settle("")
                end()
                fail(session, problem(error))
            }
        }

        override fun onBeginningOfSpeech() {}

        override fun onBufferReceived(buffer: ByteArray?) {}

        override fun onEndOfSpeech() {}

        override fun onEvent(eventType: Int, params: Bundle?) {}

        private fun hear(text: String) {
            if (text.isEmpty()) return
            heardAt = SystemClock.elapsedRealtime()
            failures = 0
        }

        // The words stay as `text` says them, else as they were heard last.
        private fun settle(text: String) {
            if (isClosed) return
            hear(text)
            val settled = text.ifEmpty { words }
            words = ""
            if (settled.isNotEmpty()) say("settled", session, settled)
        }

        private fun goOn() {
            if (isClosed) return
            settle("")
            if (isStopping || SystemClock.elapsedRealtime() - heardAt >= QUIET_MS) {
                end()
                say("ended", session)
            } else {
                startSoon()
            }
        }

        private fun startSoon() {
            val again = {
                when {
                    isClosed -> Unit
                    // The user was done between two sessions.
                    isStopping -> goOn()
                    else -> start()
                }
            }
            main.postDelayed(again, AGAIN_MS)
        }

        // The likeliest words, with their punctuation where the recognizer writes it.
        private fun text(results: Bundle?) =
            results?.getStringArrayList(SpeechRecognizer.RESULTS_RECOGNITION)?.firstOrNull().orEmpty()
    }

    private fun problem(error: Int) = when (error) {
        SpeechRecognizer.ERROR_INSUFFICIENT_PERMISSIONS -> "refused"
        SpeechRecognizer.ERROR_NETWORK,
        SpeechRecognizer.ERROR_NETWORK_TIMEOUT,
        SpeechRecognizer.ERROR_SERVER,
        SpeechRecognizer.ERROR_SERVER_DISCONNECTED,
        -> "network"
        SpeechRecognizer.ERROR_RECOGNIZER_BUSY,
        SpeechRecognizer.ERROR_TOO_MANY_REQUESTS,
        -> "busy"
        SpeechRecognizer.ERROR_AUDIO -> "audio"
        SpeechRecognizer.ERROR_LANGUAGE_NOT_SUPPORTED,
        SpeechRecognizer.ERROR_LANGUAGE_UNAVAILABLE,
        -> "language"
        else -> "other"
    }

    companion object {
        const val MICROPHONE_REQUEST = 1
        private const val MICROPHONE = Manifest.permission.RECORD_AUDIO
        private const val ON_DEVICE = "on_device"

        // The silence that ends a recognizer's session, and the one that ends the dictation.
        private const val SILENCE_MS = 30_000
        private const val QUIET_MS = 25_000L
        private const val AGAIN_MS = 100L
        private const val MAX_FAILURES = 3
        private const val SUPPORT_MS = 3_000L
        private const val DOWNLOAD_ASKED_MS = 10_000L

        // What `onRmsChanged` gives for a quiet room and for a loud voice.
        private const val QUIET_DB = -2f
        private const val LOUD_DB = 10f
    }
}
