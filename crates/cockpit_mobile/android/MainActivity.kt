package dev.dioxus.main

import android.os.Bundle
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback

typealias BuildConfig = io.github.henauxg.yetack.BuildConfig

class MainActivity : WryActivity() {
    private var page: WebView? = null

    // The page has one address: its own screens are what back goes through.
    override val handleBackNavigation = false

    override fun onWebViewCreate(webView: WebView) {
        page = webView
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() = goBack()
            },
        )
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
}
