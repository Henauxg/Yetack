package dev.dioxus.main

import android.app.Activity
import android.app.KeyguardManager
import android.content.Intent
import android.hardware.biometrics.BiometricManager.Authenticators
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.view.View
import android.view.ViewGroup
import android.view.ViewGroup.LayoutParams
import android.view.WindowManager
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.annotation.RequiresApi
import androidx.lifecycle.Lifecycle
import org.json.JSONObject

// Asks for the user's fingerprint or the phone's PIN, and covers the page while the app is behind.
// The page's ui/lock.js calls it as `window.yetackLock`. It answers through
// `window.yetackLockSaid`, with the events of app_lock.rs, which decides when the app is locked. The
// page calls from a thread of its own, and all the rest runs on the main one.
class AppLock(private val activity: MainActivity, private val page: WebView) {
    private val main = Handler(Looper.getMainLooper())
    private var guards = false

    // The page can come after the activity's own start, which `started` and `resumed` then miss.
    private var isStarted = activity.lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
    private var isInFront = activity.lifecycle.currentState.isAtLeast(Lifecycle.State.RESUMED)

    // How many times the user came back.
    private var returns = 0

    // When the user left, on a clock that goes on while the phone sleeps and that nobody can set.
    private var leftAt: Long? = null

    // Over the page from when the user leaves until the page shows its lock, or needs none.
    private var cover: View? = null

    // The title of a question that waits for the app to be in front.
    private var waiting: String? = null

    // The question that Android asks.
    private var asked: Question? = null

    private class Question {
        val askedAt = SystemClock.elapsedRealtime()
    }

    @JavascriptInterface
    fun ask(title: String) {
        main.post {
            // A second tap needs no question of its own.
            if (isAsking()) return@post
            asked = null
            waiting = title
            askWaiting()
        }
    }

    @JavascriptInterface
    fun guard(on: Boolean) {
        main.post {
            guards = on
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                activity.setRecentsScreenshotEnabled(!on)
            } else if (on) {
                // Before Android 13, the one way to hide the page there also refuses screenshots.
                activity.window.addFlags(WindowManager.LayoutParams.FLAG_SECURE)
            } else {
                activity.window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
            }
        }
    }

    @JavascriptInterface
    fun uncover(number: Int) {
        main.post {
            // The user may have left again meanwhile. The page draws nothing while it is behind, so
            // this can come with the next return, which it has not drawn yet.
            if (isStarted && number == returns) {
                cover?.let { (it.parent as? ViewGroup)?.removeView(it) }
                cover = null
            }
        }
    }

    @JavascriptInterface
    fun openSettings() {
        activity.startActivity(Intent(Settings.ACTION_SECURITY_SETTINGS))
    }

    fun stopped() {
        isStarted = false
        if (!guards) return
        leftAt = SystemClock.elapsedRealtime()
        if (cover != null) return
        val shade = View(activity)
        shade.setBackgroundColor(BACKGROUND)
        // It takes the touches, which would go to the page.
        shade.isClickable = true
        activity.addContentView(shade, LayoutParams(LayoutParams.MATCH_PARENT, LayoutParams.MATCH_PARENT))
        cover = shade
    }

    fun started() {
        isStarted = true
        val away = leftAt?.let { SystemClock.elapsedRealtime() - it }
        leftAt = null
        returns += 1
        say(JSONObject().put("type", "returned").put("number", returns).put("away_ms", away))
    }

    fun resumed() {
        isInFront = true
        askWaiting()
    }

    fun paused() {
        isInFront = false
    }

    // The page of `askOnPage` closed.
    fun closed(result: Int) {
        asked?.let { answer(it, result == Activity.RESULT_OK) }
    }

    // The sheet takes every touch. A tap that reaches the page after the time the sheet has to show
    // means that Android dropped the question without an answer.
    private fun isAsking(): Boolean {
        val asked = asked ?: return false
        return Build.VERSION.SDK_INT < Build.VERSION_CODES.R ||
            SystemClock.elapsedRealtime() - asked.askedAt < SHEET_SHOWS_MS
    }

    private fun askWaiting() {
        if (asked != null || !isInFront) return
        val title = waiting ?: return
        waiting = null
        val question = Question()
        asked = question
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            askOnSheet(title, question)
        } else {
            askOnPage(title, question)
        }
    }

    @RequiresApi(Build.VERSION_CODES.R)
    private fun askOnSheet(title: String, question: Question) {
        val answers = object : BiometricPrompt.AuthenticationCallback() {
            override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) =
                answer(question, true)

            override fun onAuthenticationError(errorCode: Int, errString: CharSequence) =
                answer(question, false)
        }
        BiometricPrompt.Builder(activity)
            .setTitle(title)
            .setAllowedAuthenticators(Authenticators.BIOMETRIC_WEAK or Authenticators.DEVICE_CREDENTIAL)
            .build()
            .authenticate(CancellationSignal(), activity.mainExecutor, answers)
    }

    // Before Android 11, the sheet does not take the PIN on every phone. This page takes both.
    @Suppress("DEPRECATION")
    private fun askOnPage(title: String, question: Question) {
        val page = keyguard().createConfirmDeviceCredentialIntent(title, null)
        // A phone without a PIN has no page for it.
        if (page == null) answer(question, false) else activity.startActivityForResult(page, REQUEST)
    }

    private fun answer(question: Question, passed: Boolean) {
        // A newer question took its place.
        if (question !== asked) return
        asked = null
        say(JSONObject().put("type", "answered").put("passed", passed))
    }

    private fun say(event: JSONObject) {
        event.put("secure", isSecure(activity))
        page.evaluateJavascript("window.yetackLockSaid?.($event)", null)
    }

    private fun keyguard() = activity.getSystemService(KeyguardManager::class.java)

    companion object {
        // Any number that no other request of the activity uses.
        const val REQUEST = 7302

        // Longer than Android takes to show its sheet.
        private const val SHEET_SHOWS_MS = 3_000L

        // The page's own, as res/values/colors.xml has it.
        private const val BACKGROUND = 0xFF181818.toInt()

        fun isSecure(activity: Activity): Boolean =
            activity.getSystemService(KeyguardManager::class.java).isDeviceSecure
    }
}
