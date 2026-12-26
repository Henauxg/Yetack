package dev.dioxus.main

import android.content.Intent
import android.os.Bundle
import android.os.Process
import android.os.SystemClock
import android.system.Os
import android.util.Log
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.lifecycle.Lifecycle
import java.io.File
import java.io.IOException
import kotlin.system.exitProcess

typealias BuildConfig = io.github.henauxg.yetack.BuildConfig

class MainActivity : WryActivity() {
    private var page: WebView? = null
    private var speech: Speech? = null
    private var lock: AppLock? = null

    // How many times in a row the page's process ended soon after a start.
    private var pagesGone = 0

    // The page has one address: its own screens are what back goes through.
    override val handleBackNavigation = false

    // The page loads after this call, so it finds what the app offers it from its start.
    override fun onWebViewCreate(webView: WebView) {
        page = webView
        speech = Speech(this, webView).also { webView.addJavascriptInterface(it, "yetackSpeech") }
        lock = AppLock(this, webView).also { webView.addJavascriptInterface(it, "yetackLock") }
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray,
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == Speech.MICROPHONE_REQUEST) speech?.permissionAnswered()
    }

    @Deprecated("Deprecated in Java")
    @Suppress("DEPRECATION")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == AppLock.REQUEST) lock?.closed(resultCode)
    }

    override fun onStart() {
        super.onStart()
        lock?.started()
    }

    override fun onResume() {
        super.onResume()
        lock?.resumed()
    }

    override fun onPause() {
        super.onPause()
        lock?.paused()
    }

    override fun onStop() {
        super.onStop()
        speech?.leave()
        lock?.stopped()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        if (started) startAfresh()
        started = true
        pagesGone = takePagesGone()
        // The app reads both as it starts, in the call below.
        if (pagesGone == 1) Os.setenv("YETACK_REOPENS_PAGE", "1", true)
        if (AppLock.isSecure(this)) Os.setenv("YETACK_HAS_PIN", "1", true)
        super.onCreate(savedInstanceState)
        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() = goBack()
            },
        )
    }

    // The app's process ends with its activity: Android would keep it, with its connections to the
    // servers and no page.
    override fun onDestroy() {
        super.onDestroy()
        if (!isChangingConfigurations) endProcess()
    }

    // Android ended the page's process, for its memory or after a crash. The renderer cannot start
    // again in this process, so the app does in a new one: on the agent's page it had open, then on
    // the list when that ends the page again, then not at all. An app that is behind starts when
    // the user comes back to it.
    fun pageGone(): Boolean {
        val lasted = SystemClock.elapsedRealtime() - Process.getStartElapsedRealtime()
        val inARow = if (lasted < SOON_MS) pagesGone + 1 else 1
        if (inARow > 2) return false
        try {
            pagesGoneFile().writeText("$inARow")
        } catch (error: IOException) {
            Log.w("Yetack", "cannot save that the page ended", error)
            return false
        }
        if (lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) startAfresh()
        endProcess()
    }

    // What the last process left, once.
    private fun takePagesGone(): Int {
        val file = pagesGoneFile()
        val count = try {
            file.readText().toIntOrNull() ?: 0
        } catch (_: IOException) {
            0
        }
        file.delete()
        return count
    }

    private fun pagesGoneFile() = File(filesDir, "pages_gone")

    // The renderer starts once in a process, and a second start aborts it. Android opens the
    // activity again in a new process.
    private fun startAfresh(): Nothing {
        val again = Intent(this, MainActivity::class.java)
        startActivity(again.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK))
        endProcess()
    }

    private fun endProcess(): Nothing {
        Process.killProcess(Process.myPid())
        exitProcess(0)
    }

    // The page closes its menu or its top screen, and says so. Without one, the app goes behind,
    // rather than end: the renderer does not start twice in a process.
    private fun goBack() {
        val page = page ?: return leave()
        page.evaluateJavascript("window.yetackBack ? window.yetackBack() : false") { closed ->
            if (closed != "true") leave()
        }
    }

    private fun leave() {
        moveTaskToBack(true)
    }

    private companion object {
        // Whether this process has had an activity.
        var started = false

        const val SOON_MS = 60_000L
    }
}
