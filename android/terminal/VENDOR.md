# Vendored: Termux terminal-emulator + terminal-view

- Source: https://github.com/termux/termux-app, tag `v0.118.3`
  (commit `5b657c6adf4304e5198951ce815fe0205dcac29c`), directories
  `terminal-emulator/src/main/java` and `terminal-view/src/main/{java,res}`.
- Licence: Apache License 2.0 (`LICENSE` here). The rest of termux-app is
  GPLv3; only these two libraries, which derive from jackpal's Android
  Terminal Emulator, carry the Apache exception, and nothing else was taken.
- Merged into ONE library module (namespace `com.termux.view`, so
  `TerminalView`'s `com.termux.view.R` still resolves).

## Patches

1. **No local process.** `JNI.java` and `src/main/jni` are dropped, and
   `TerminalSession` is rewritten around a `TerminalSession.Transport` (the
   app's SSH channel): bytes in through `feed()`, the end through
   `transportClosed()`, typed bytes out on a writer thread, and the first
   `updateSize()` is the transport's cue to open the channel with a pty of
   that size. The public surface `TerminalView` uses is unchanged, so
   `terminal-view` itself needed no edits. Upstream's `getPid()`/`getCwd()`
   (a local process's) are gone.
