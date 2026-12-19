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
   this patch left `terminal-view` alone. Upstream's `getPid()`/`getCwd()`
   (a local process's) are gone.

2. **The keyboard types live** (`TerminalView.LiveInput`, behind the client's
   `shouldSendComposingLive()`, which the app turns on). Upstream asked the
   keyboard for raw keys (`TYPE_NULL` or a visible-password type), because
   its input connection sent text only once a word was committed — and
   keyboards drop voice typing, swipe and suggestions for such fields. The
   patch asks for an ordinary text field and, after every change the
   keyboard makes, sends the difference between its text and what the
   terminal was sent: backspaces for what changed, then the new text, as
   Termius does. A letter shows as it is pressed, a swiped word at once,
   dictation corrects itself in place, and autocorrect replaces a word with
   backspaces. Enter (or any other key the keyboard sends) and
   `resetKeyboardInput()` — the app calls it for the extra keys and a click
   — clear that state and restart the keyboard, since the line moved on
   without it. Known gap: a Ctrl/Alt latch turns the keyboard's next letter
   into a control key the editable still holds as a letter, so a backspace
   right after deletes one character too many.

3. **Images from the keyboard** (`LiveInput.commitContent`, behind the
   client's `acceptsKeyboardImages()`). With live input on, the editor
   offers `image/*` in `contentMimeTypes`, so a keyboard's clipboard strip
   and stickers can insert an image; it reaches the client's
   `onKeyboardImage(uri, release)` with the read permission requested, and
   the client calls `release` once it has read the image.
4. **Stand-ins for symbols no font has** (`TerminalRenderer.withStandIns`).
   CLI tools draw a few symbols from Unicode's Miscellaneous Technical block
   that neither the app's fonts nor Android's carry: Claude Code's
   `⏵⏵ accept edits on` and `⎿` rendered as boxes. The renderer draws a
   look-alike from a copy of the row (⏵ ▸, ⏴ ◂, ⏶ ▴, ⏷ ▾, ⏸ ‖, ⏹ ■, ⏺ ●,
   ⎿ └); ⏸⏹⏺ are in the colour emoji font only, and a colour emoji
   squeezed into one cell looks worse than the stand-in. Each pair is one
   UTF-16 char and one column, so run indices are unchanged, and the
   emulator's text is untouched, so copying gives the original.
