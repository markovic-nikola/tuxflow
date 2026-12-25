package com.tuxflow.android

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.core.content.IntentCompat

class MainActivity : ComponentActivity() {
    private val model: AppModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            MaterialTheme(
                colorScheme = darkColorScheme(
                    primary = Tf.Remote,
                    onPrimary = Tf.OnRemote,
                    background = Tf.Ground,
                    surface = Tf.Raised,
                    onSurface = Tf.Text,
                    onBackground = Tf.Text,
                ),
            ) { TuxFlowApp(model) }
        }
        AlertService.sync(this)
        if (savedInstanceState == null) {
            fromAlert(intent)
            fromShare(intent)
        }
    }

    override fun onStart() {
        super.onStart()
        AlertService.appShown()
        model.checkForUpdate()
    }

    override fun onResume() {
        super.onResume()
        model.resumeUpdate()
    }

    override fun onStop() {
        super.onStop()
        // A rotation stops and starts it too, with the user still here.
        if (!isChangingConfigurations) AlertService.appHidden((model.screen as? Screen.Terminal)?.agent?.session)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        fromAlert(intent)
        fromShare(intent)
    }

    /** Images shared from another app ("Share → TuxFlow"): the list asks which agent. */
    private fun fromShare(intent: Intent?) {
        val uris = when (intent?.action) {
            Intent.ACTION_SEND -> listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
            Intent.ACTION_SEND_MULTIPLE ->
                IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            else -> return
        }
        model.share(uris)
    }

    private fun fromAlert(intent: Intent?) {
        intent?.getStringExtra(AlertService.EXTRA_SESSION)?.let { model.openSession(it) }
    }
}
