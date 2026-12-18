package com.tuxflow.android

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme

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
        if (savedInstanceState == null) fromAlert(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        fromAlert(intent)
    }

    private fun fromAlert(intent: Intent?) {
        intent?.getStringExtra(AlertService.EXTRA_SESSION)?.let { model.openSession(it) }
    }
}
