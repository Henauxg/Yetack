package dev.dioxus.main

import android.content.Intent
import android.os.Bundle
import android.os.Process
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import kotlin.system.exitProcess

typealias BuildConfig = io.github.henauxg.yetack.BuildConfig

class MainActivity : WryActivity() {
    private var page: WebView? = null

    // The page has one address: its own screens are what back goes through.
    override val handleBackNavigation = false

    override fun onWebViewCreate(webView: WebView) {
        page = webView
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        if (started) startAfresh()
        started = true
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
    }
}
