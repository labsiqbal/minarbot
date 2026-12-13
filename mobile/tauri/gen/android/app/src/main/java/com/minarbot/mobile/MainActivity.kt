package com.minarbot.mobile

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    resetSplash()
    // The Minarbot icon stays over the page until Rust reports it ready (NativePlugin.ready),
    // so a reopen skips the connect form and the web client's startup page. The splash stays
    // as a view instead of holding the first frame, so the page draws underneath meanwhile.
    installSplashScreen().setOnExitAnimationListener { splash ->
      whenReady {
        splash.view.animate()
          .alpha(0f)
          .setDuration(FADE_MS)
          .withEndAction { splash.remove() }
          .start()
      }
    }
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Keep the page clear of the status bar, gesture bar, cutout and keyboard. The window
    // background behind the bars takes the page's colour (NativePlugin.systemBars).
    val content = findViewById<View>(android.R.id.content)
    ViewCompat.setOnApplyWindowInsetsListener(content) { view, insets ->
      val safe = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or
          WindowInsetsCompat.Type.displayCutout() or
          WindowInsetsCompat.Type.ime()
      )
      view.setPadding(safe.left, safe.top, safe.right, safe.bottom)
      WindowInsetsCompat.CONSUMED
    }
  }

  override fun onWebViewHistoryChanged(webView: WebView) {
    NativePlugin.historyChanged()
  }

  companion object {
    /** The splash ends after this long even if the page never reports ready. */
    private const val SPLASH_LIMIT_MS = 10_000L
    private const val FADE_MS = 180L

    private val main = Handler(Looper.getMainLooper())
    private var ready = false
    private var waiting: (() -> Unit)? = null

    /** A new activity waits for its own page, even when the process outlived the last one. */
    private fun resetSplash() {
      ready = false
      waiting = null
      main.removeCallbacksAndMessages(null)
    }

    /** Runs `action` on the main thread once the page is ready, or after the limit. */
    private fun whenReady(action: () -> Unit) {
      if (ready) return action()
      waiting = action
      main.postDelayed({ pageReady() }, SPLASH_LIMIT_MS)
    }

    /** The page the owner should see is ready: the splash fades out. */
    fun pageReady() {
      main.post {
        ready = true
        waiting?.invoke()
        waiting = null
      }
    }
  }
}
