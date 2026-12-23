    // Without an answer, Android closes the app when the page's process ends.
    override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean =
        (view.context as? MainActivity)?.pageGone() ?: false
