import java.util.Properties

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
    alias(libs.plugins.kotlin.serialization)
}

// The version of the release this APK is built in: the workspace's, which
// scripts/release.sh bumps (the first `version =` line of the root Cargo.toml).
// A release builds one only when the app changed since the last, which
// scripts/android-apk.sh tells from android/ and the "../" files named here.
val tuxflowVersion: String = Regex("""(?m)^version\s*=\s*"([^"]+)"""")
    .find(rootProject.file("../Cargo.toml").readText())!!.groupValues[1]
val tuxflowVersionCode: Int = tuxflowVersion.split('.').map { it.takeWhile(Char::isDigit).toInt() }
    .let { (major, minor, patch) -> major * 1_000_000 + minor * 1_000 + patch }

/**
 * The launcher icon, generated from the desktop's own icon
 * (data/icons/com.tuxflow.TuxFlow.svg) so the two can't drift: its gold
 * square's fill, its transforms and its Tux path become
 * - drawable/tuxflow_icon: the desktop icon as is, for the app's own screens;
 * - drawable/ic_launcher_foreground: the Tux alone, shrunk into the adaptive
 *   icon's safe zone (the launcher masks the 108 dp canvas to its own shape),
 *   also the monochrome layer of themed icons;
 * - values/ic_launcher_colors: the gold behind it.
 * The SVG must keep that shape: one rect, nested translate/scale groups, one path.
 */
abstract class TuxFlowIcon : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val source: RegularFileProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun generate() {
        val svg = source.get().asFile.readText()
        fun attr(tag: String, name: String): String =
            Regex("""\b$name="([^"]*)"""").find(tag)?.groupValues?.get(1)
                ?: throw GradleException("TuxFlow icon: no $name in $tag")
        val viewBox = attr(svg.substringBefore(">"), "viewBox").split(Regex("[ ,]+")).map(String::toFloat)
        val size = viewBox[2]
        val rect = Regex("<rect[^>]*>").find(svg)?.value ?: throw GradleException("TuxFlow icon: no rect")
        val path = Regex("<path[^>]*>", RegexOption.DOT_MATCHES_ALL).find(svg)?.value
            ?: throw GradleException("TuxFlow icon: no path")
        val (x, y, w, h, rx) = listOf("x", "y", "width", "height", "rx").map { attr(rect, it).toFloat() }
        val gold = attr(rect, "fill")
        val ink = attr(path, "fill")
        val d = attr(path, "d").replace(Regex("\\s+"), " ").trim()
        // Every transform= on the way to the path, outermost first, one group per operation.
        val ops = Regex("""transform="([^"]*)"""").findAll(svg.substringBefore("<path")).flatMap { m ->
            Regex("""(translate|scale)\(([^)]*)\)""").findAll(m.groupValues[1]).map { op ->
                val n = op.groupValues[2].split(Regex("[ ,]+")).filter(String::isNotEmpty).map(String::toFloat)
                if (op.groupValues[1] == "translate") {
                    """<group android:translateX="${n[0]}" android:translateY="${n.getOrElse(1) { 0f }}">"""
                } else {
                    """<group android:scaleX="${n[0]}" android:scaleY="${n.getOrElse(1) { n[0] }}">"""
                }
            }
        }.toList()
        val tux = ops.joinToString("") + """<path android:fillColor="$ink" android:pathData="$d"/>""" +
            "</group>".repeat(ops.size)
        fun vector(body: String) = """<?xml version="1.0" encoding="utf-8"?>
<!-- Generated from data/icons/com.tuxflow.TuxFlow.svg by the tuxflowIcon task. -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="108dp" android:height="108dp"
    android:viewportWidth="$size" android:viewportHeight="$size">$body</vector>
"""
        val square = "M${x + rx},$y h${w - 2 * rx} a$rx,$rx 0 0 1 $rx,$rx v${h - 2 * rx} a$rx,$rx 0 0 1 -$rx,$rx " +
            "h${-(w - 2 * rx)} a$rx,$rx 0 0 1 -$rx,-$rx v${-(h - 2 * rx)} a$rx,$rx 0 0 1 $rx,-$rx z"
        val out = outputDir.get().asFile
        out.deleteRecursively()
        File(out, "drawable").mkdirs()
        File(out, "values").mkdirs()
        File(out, "drawable/tuxflow_icon.xml").writeText(vector("""<path android:fillColor="$gold" android:pathData="$square"/>$tux"""))
        val half = size / 2
        File(out, "drawable/ic_launcher_foreground.xml").writeText(
            vector("""<group android:pivotX="$half" android:pivotY="$half" android:scaleX="$SAFE_ZONE" android:scaleY="$SAFE_ZONE">$tux</group>"""),
        )
        // Notifications draw the icon as a mask in a 24 dp slot: the Tux unshrunk
        // (no launcher safe zone), its ink centred on the canvas.
        val dy = size / 2 - TUX_CENTRE_Y * size
        val notification = vector("""<group android:translateY="$dy">$tux</group>""")
            .replace("""android:width="108dp" android:height="108dp"""", """android:width="24dp" android:height="24dp"""")
        File(out, "drawable/ic_notification.xml").writeText(notification)
        // Xiaomi's island draws the icon in its own colours, on black.
        File(out, "drawable/ic_glance.xml").writeText(notification.replace(ink, "#ffffff"))
        File(out, "values/ic_launcher_colors.xml").writeText(
            """<?xml version="1.0" encoding="utf-8"?>
<resources><color name="ic_launcher_background">$gold</color></resources>
""",
        )
    }

    private companion object {
        /** How much of the desktop icon's span the Tux keeps inside the launcher's mask. */
        const val SAFE_ZONE = 0.62f

        /**
         * Where the Tux's ink is centred vertically, as a share of the desktop
         * icon's height (its lines reach right, so it sits high in the square).
         * Measured by rendering the SVG and trimming to the ink; re-measure if
         * the logo changes.
         */
        const val TUX_CENTRE_Y = 0.43f
    }
}

/**
 * The terminal colour themes, generated from the desktop's own table
 * (TERMINAL_THEMES in tuxflow-core/src/config/palette.rs) into
 * assets/terminal_themes.json, so the phone offers exactly the desktop's
 * themes in its order (the first is the default). Each entry of that table
 * must keep its shape: name, label, foreground, background, cursor, bold
 * (None or Some), palette of 16.
 */
abstract class TuxFlowThemes : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.NONE)
    abstract val source: RegularFileProperty

    @get:OutputDirectory
    abstract val outputDir: DirectoryProperty

    @TaskAction
    fun generate() {
        val rust = source.get().asFile.readText()
        val table = rust.substringAfter("pub const TERMINAL_THEMES", "").substringBefore("\n];")
        if (table.isEmpty()) throw GradleException("TuxFlow themes: no TERMINAL_THEMES in $rust")
        fun str(s: String) = "\"" + s.replace("\\", "\\\\").replace("\"", "\\\"") + "\""
        val themes = table.split("TerminalTheme {").drop(1).map { block ->
            // Rust spells non-ASCII as \u{e9} (the desktop's "Rosé Pine"); decode it.
            fun field(name: String) = (
                Regex("""\b$name:\s*"([^"]*)"""").find(block)?.groupValues?.get(1)
                    ?: throw GradleException("TuxFlow themes: no $name in $block")
                ).replace(Regex("""\\u\{([0-9a-fA-F]+)\}""")) { String(Character.toChars(it.groupValues[1].toInt(16))) }
            val bold = Regex("""\bbold:\s*Some\("([^"]*)"\)""").find(block)?.groupValues?.get(1)
            val palette = Regex(""""(#[0-9A-Fa-f]{6})"""").findAll(block.substringAfter("palette:")).map { it.groupValues[1] }.toList()
            if (palette.size != 16) throw GradleException("TuxFlow themes: ${field("name")} has ${palette.size} palette colours")
            val fields = listOf("name", "label", "foreground", "background", "cursor").map { "${str(it)}:${str(field(it))}" } +
                listOfNotNull(bold?.let { "\"bold\":${str(it)}" }) +
                "\"palette\":[${palette.joinToString(",") { str(it) }}]"
            fields.joinToString(",", "{", "}")
        }
        val out = outputDir.get().asFile
        out.deleteRecursively()
        out.mkdirs()
        File(out, "terminal_themes.json").writeText(themes.joinToString(",\n", "[\n", "\n]\n"))
    }
}

val tuxflowThemes = tasks.register<TuxFlowThemes>("tuxflowThemes") {
    source.set(rootProject.layout.projectDirectory.file("../tuxflow-core/src/config/palette.rs"))
    outputDir.set(layout.buildDirectory.dir("generated/tuxflowThemes"))
}

val tuxflowIcon = tasks.register<TuxFlowIcon>("tuxflowIcon") {
    source.set(rootProject.layout.projectDirectory.file("../data/icons/com.tuxflow.TuxFlow.svg"))
    outputDir.set(layout.buildDirectory.dir("generated/tuxflowIcon"))
}

androidComponents {
    onVariants { variant ->
        variant.sources.res?.addGeneratedSourceDirectory(tuxflowIcon, TuxFlowIcon::outputDir)
        variant.sources.assets?.addGeneratedSourceDirectory(tuxflowThemes, TuxFlowThemes::outputDir)
    }
}

// Release signing: a keystore kept outside the repo, described by a
// properties file (storeFile, storePassword, keyAlias, optional keyPassword)
// at TUXFLOW_ANDROID_SIGNING or ~/.config/tuxflow-android-release.properties.
// Without one a release build comes out unsigned (app-release-unsigned.apk).
// Android installs an update only under the key the installed app was signed
// with, so losing this key means uninstalling, which deletes the app's login key.
val releaseSigning: Properties? =
    File(System.getenv("TUXFLOW_ANDROID_SIGNING") ?: "${System.getProperty("user.home")}/.config/tuxflow-android-release.properties")
        .takeIf { it.isFile }
        ?.let { f -> Properties().apply { f.inputStream().use { load(it) } } }

android {
    namespace = "com.tuxflow.android"
    compileSdk {
        version = release(37) { minorApiLevel = 1 }
    }
    defaultConfig {
        applicationId = "com.tuxflow.android"
        minSdk = 26
        targetSdk = 36
        versionName = tuxflowVersion
        versionCode = tuxflowVersionCode
    }
    buildFeatures {
        compose = true
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    packaging {
        resources {
            // BouncyCastle and sshj each ship these; the app needs none of them.
            excludes += setOf("META-INF/versions/9/OSGI-INF/MANIFEST.MF", "META-INF/DEPENDENCIES", "META-INF/INDEX.LIST")
        }
    }
    signingConfigs {
        releaseSigning?.let { props ->
            create("release") {
                storeFile = file(props.getProperty("storeFile"))
                storePassword = props.getProperty("storePassword")
                keyAlias = props.getProperty("keyAlias")
                keyPassword = props.getProperty("keyPassword") ?: props.getProperty("storePassword")
            }
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.findByName("release")
            manifestPlaceholders["appLabel"] = "TuxFlow"
        }
        // A separate app beside the release one ("TuxFlow dev"), so a debug
        // build never has to replace it and its keys stay its own.
        debug {
            applicationIdSuffix = ".debug"
            manifestPlaceholders["appLabel"] = "TuxFlow dev"
        }
    }
}

dependencies {
    implementation(project(":terminal"))
    implementation(platform(libs.compose.bom))
    implementation(libs.compose.ui)
    implementation(libs.compose.foundation)
    implementation(libs.compose.material3)
    implementation(libs.compose.material.icons)
    implementation(libs.activity.compose)
    implementation(libs.lifecycle.viewmodel.compose)
    implementation(libs.lifecycle.runtime.compose)
    implementation(libs.core.ktx)
    implementation(libs.coroutines.android)
    implementation(libs.serialization.json)
    implementation(libs.sshj)
    implementation(libs.bcprov)
    testImplementation(libs.junit)
}
