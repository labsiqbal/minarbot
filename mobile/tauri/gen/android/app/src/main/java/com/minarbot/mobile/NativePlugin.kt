package com.minarbot.mobile

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.util.Log
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.android.gms.common.moduleinstall.InstallStatusListener
import com.google.android.gms.common.moduleinstall.ModuleInstall
import com.google.android.gms.common.moduleinstall.ModuleInstallRequest
import com.google.android.gms.common.moduleinstall.ModuleInstallStatusUpdate
import com.google.android.gms.common.moduleinstall.ModuleInstallStatusUpdate.InstallState
import com.google.firebase.FirebaseApp
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScanner
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import com.google.firebase.messaging.FirebaseMessaging

@InvokeArg
class SystemBarsArgs {
    var light: Boolean = true
    var color: Int = 0
}

/**
 * Minarbot's Android code. Rust calls `register`, `systemBars`, `ready` and `scan` and listens for
 * `tap`, `token`, `resume`, `pause` and `bars`; no webview has a permission for it.
 *
 * Back asks the page first (`minarbot:back`): the web client closes its top menu,
 * sheet or dialog, or steps back through its own history. Only an unhandled Back
 * goes back in the webview, which leaves the server for the connect form, and at
 * the first page Android closes the app.
 *
 * Without google-services.json the build has no Firebase app, so `register`
 * reports the reason instead of a token and the app works without push.
 */
@TauriPlugin
class NativePlugin(private val activity: Activity) : Plugin(activity) {
    private var opened: String? = null
    private var webView: WebView? = null

    private val back = object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
            val view = webView ?: return leave()
            view.evaluateJavascript(BACK) { handled ->
                if (handled != "true") leave()
            }
        }
    }

    override fun load(webView: WebView) {
        instance = this
        opened = route(activity.intent)
        this.webView = webView
        // The page may only ask for the bars to be painted again; Rust reads the colour itself.
        webView.addJavascriptInterface(Bars(), "MinarbotBars")
        // Added after Tauri's and Wry's callbacks, so it runs first.
        val owner = activity as AppCompatActivity
        owner.onBackPressedDispatcher.addCallback(owner, back)
    }

    private fun leave() {
        val view = webView
        if (view != null && view.canGoBack()) {
            view.goBack()
            return
        }
        back.isEnabled = false
        (activity as AppCompatActivity).onBackPressedDispatcher.onBackPressed()
        back.isEnabled = true
    }

    /** The page's look or route changed; Rust paints the bars again. */
    fun repaint() {
        activity.runOnUiThread { trigger("bars", JSObject()) }
    }

    private inner class Bars {
        @JavascriptInterface
        fun changed() = repaint()
    }

    /** The owner came back to the app; Rust checks the server. */
    override fun onResume(activity: AppCompatActivity) {
        trigger("resume", JSObject())
    }

    /** Browser capture belongs to the foreground server page. */
    override fun onPause(activity: AppCompatActivity) {
        trigger("pause", JSObject())
    }

    override fun onNewIntent(intent: Intent) {
        val path = route(intent) ?: return
        val event = JSObject()
        event.put("path", path)
        trigger("tap", event)
    }

    @Command
    fun register(invoke: Invoke) {
        val reply = JSObject()
        reply.put("name", Build.MODEL)
        opened?.let {
            reply.put("opened", it)
            opened = null
        }
        if (!configured()) {
            reply.put("reason", "This build has no Firebase config (google-services.json).")
            invoke.resolve(reply)
            return
        }
        askToNotify()
        FirebaseMessaging.getInstance().token
            .addOnSuccessListener { token ->
                reply.put("token", token)
                invoke.resolve(reply)
            }
            .addOnFailureListener { error ->
                reply.put("reason", "Firebase gave no token: ${error.message}")
                invoke.resolve(reply)
            }
    }

    /** Paints the bars with the page's top colour, with icons that contrast with it. */
    @Command
    fun systemBars(invoke: Invoke) {
        val args = invoke.parseArgs(SystemBarsArgs::class.java)
        activity.runOnUiThread {
            val bars = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
            bars.isAppearanceLightStatusBars = args.light
            bars.isAppearanceLightNavigationBars = args.light
            activity.window.decorView.setBackgroundColor(args.color)
            invoke.resolve()
        }
    }

    /** The page the owner should see is ready: the launch splash ends. */
    @Command
    fun ready(invoke: Invoke) {
        MainActivity.pageReady()
        invoke.resolve()
    }

    /**
     * Scans a QR code with Google's scanner, which needs no camera permission. Play services
     * downloads the scanner on first use, since an APK installed outside the Play Store does not
     * trigger it.
     */
    @Command
    fun scan(invoke: Invoke) {
        val options = GmsBarcodeScannerOptions.Builder()
            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
            .build()
        val scanner = GmsBarcodeScanning.getClient(activity, options)
        val modules = ModuleInstall.getClient(activity)
        val unavailable = { message: String? ->
            invoke.reject("The QR code scanner is unavailable: $message")
        }
        val listener = object : InstallStatusListener {
            override fun onInstallStatusUpdated(update: ModuleInstallStatusUpdate) {
                when (update.installState) {
                    InstallState.STATE_COMPLETED -> {
                        modules.unregisterListener(this)
                        startScan(scanner, invoke)
                    }
                    InstallState.STATE_CANCELED, InstallState.STATE_FAILED -> {
                        modules.unregisterListener(this)
                        unavailable("Google Play services could not download it.")
                    }
                    else -> Unit
                }
            }
        }
        val request = ModuleInstallRequest.newBuilder().addApi(scanner).setListener(listener).build()
        modules.installModules(request)
            .addOnSuccessListener { response ->
                if (response.areModulesAlreadyInstalled()) {
                    modules.unregisterListener(listener)
                    startScan(scanner, invoke)
                }
            }
            .addOnFailureListener { error ->
                modules.unregisterListener(listener)
                unavailable(error.message)
            }
    }

    private fun startScan(scanner: GmsBarcodeScanner, invoke: Invoke) {
        scanner.startScan()
            .addOnSuccessListener { code ->
                val reply = JSObject()
                code.rawValue?.let { reply.put("value", it) }
                invoke.resolve(reply)
            }
            .addOnCanceledListener { invoke.resolve(JSObject()) }
            .addOnFailureListener { error ->
                invoke.reject("The QR code scanner is unavailable: ${error.message}")
            }
    }

    private fun configured(): Boolean =
        FirebaseApp.getApps(activity).isNotEmpty() || FirebaseApp.initializeApp(activity) != null

    private fun askToNotify() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val permission = Manifest.permission.POST_NOTIFICATIONS
        if (ContextCompat.checkSelfPermission(activity, permission) != PackageManager.PERMISSION_GRANTED) {
            ActivityCompat.requestPermissions(activity, arrayOf(permission), 1709)
        }
    }

    companion object {
        /** True when the page handled Back; a page without the listener returns false. */
        private const val BACK =
            "!window.dispatchEvent(new CustomEvent('minarbot:back', { cancelable: true }))"

        @Volatile
        private var instance: NativePlugin? = null

        /** The webview's history changed: a route change can change the top colour. */
        fun historyChanged() {
            instance?.repaint()
        }

        /** The route of a notification the owner tapped, when the intent came from FCM. */
        fun route(intent: Intent?): String? {
            val extras = intent?.extras ?: return null
            if (!extras.containsKey("google.message_id")) return null
            return extras.getString("path")
        }

        fun tokenRefreshed(token: String) {
            val plugin = instance
            if (plugin == null) {
                Log.i("MinarbotPush", "Token rotated before the app loaded; it registers on next launch.")
                return
            }
            val event = JSObject()
            event.put("token", token)
            event.put("name", Build.MODEL)
            plugin.trigger("token", event)
        }
    }
}
