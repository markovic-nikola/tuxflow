package com.termux.terminal;

import android.annotation.SuppressLint;
import android.os.Handler;
import android.os.Looper;
import android.os.Message;

import java.util.UUID;

/**
 * A terminal session coupled to a remote end instead of a local process.
 * <p>
 * TuxFlow patch (see ../../../../../../VENDOR.md): upstream's session forks a
 * local shell over JNI. Here the other end is a {@link Transport} (an SSH
 * channel in the app): bytes from it arrive through {@link #feed}, its end
 * through {@link #transportClosed}, and what the user types leaves through
 * {@link Transport#write} on a writer thread, never the main thread. The
 * public surface {@code TerminalView} uses is unchanged.
 * <p>
 * The transport learns the terminal size before anything else: the first
 * {@link #updateSize} call creates the emulator and calls
 * {@link Transport#resize}, which is the app's cue to open the channel with a
 * pty of that size. Bytes fed before that wait in the queue.
 */
public final class TerminalSession extends TerminalOutput {

    /** The remote end. Methods may be called from any thread. */
    public interface Transport {
        /** Bytes the user typed. Called on the session's writer thread. */
        void write(byte[] data, int offset, int count);

        /** The terminal's size, first when it is known, then on every change. Main thread. */
        void resize(int columns, int rows, int cellWidthPixels, int cellHeightPixels);

        /** The user closed the session. Main thread. */
        void close();
    }

    private static final int MSG_NEW_INPUT = 1;
    private static final int MSG_PROCESS_EXITED = 4;

    public final String mHandle = UUID.randomUUID().toString();

    TerminalEmulator mEmulator;

    /** Written by whatever thread reads the transport, read by the main thread into the emulator. */
    final ByteQueue mProcessToTerminalIOQueue = new ByteQueue(64 * 1024);
    /** Written on the main thread as the user types, read by the writer thread into the transport. */
    final ByteQueue mTerminalToProcessIOQueue = new ByteQueue(4096);
    private final byte[] mUtf8InputBuffer = new byte[5];

    TerminalSessionClient mClient;

    private final Transport mTransport;
    private final Integer mTranscriptRows;
    private volatile boolean mRunning = true;
    private int mExitStatus;

    /** Set by the application for user identification of session, not by terminal. */
    public String mSessionName;

    final Handler mMainThreadHandler = new MainThreadHandler();

    public TerminalSession(Integer transcriptRows, TerminalSessionClient client, Transport transport) {
        this.mTranscriptRows = transcriptRows;
        this.mClient = client;
        this.mTransport = transport;
        new Thread("TermSessionOutputWriter") {
            @Override
            public void run() {
                final byte[] buffer = new byte[4096];
                while (true) {
                    int count = mTerminalToProcessIOQueue.read(buffer, true);
                    if (count == -1) return;
                    try {
                        mTransport.write(buffer, 0, count);
                    } catch (RuntimeException e) {
                        Logger.logStackTraceWithMessage(mClient, "TerminalSession", "Write to transport failed", e);
                    }
                }
            }
        }.start();
    }

    public void updateTerminalSessionClient(TerminalSessionClient client) {
        mClient = client;
        if (mEmulator != null) mEmulator.updateTerminalSessionClient(client);
    }

    /** Tell the remote end the new size and reflow or initialize the emulator. */
    public void updateSize(int columns, int rows, int cellWidthPixels, int cellHeightPixels) {
        if (mEmulator == null) {
            mEmulator = new TerminalEmulator(this, columns, rows, cellWidthPixels, cellHeightPixels, mTranscriptRows, mClient);
            mTransport.resize(columns, rows, cellWidthPixels, cellHeightPixels);
            // Anything fed before the size was known is waiting in the queue.
            mMainThreadHandler.sendEmptyMessage(MSG_NEW_INPUT);
        } else {
            mTransport.resize(columns, rows, cellWidthPixels, cellHeightPixels);
            mEmulator.resize(columns, rows, cellWidthPixels, cellHeightPixels);
        }
    }

    /** Bytes from the remote end. Any thread. */
    public void feed(byte[] data, int offset, int count) {
        if (!mProcessToTerminalIOQueue.write(data, offset, count)) return;
        mMainThreadHandler.sendEmptyMessage(MSG_NEW_INPUT);
    }

    /** The remote end is gone (exit status, or -1 when unknown). Any thread. */
    public void transportClosed(int exitStatus) {
        mMainThreadHandler.sendMessage(mMainThreadHandler.obtainMessage(MSG_PROCESS_EXITED, exitStatus));
    }

    public String getTitle() {
        return (mEmulator == null) ? null : mEmulator.getTitle();
    }

    /** Write data to the remote end. */
    @Override
    public void write(byte[] data, int offset, int count) {
        if (mRunning) mTerminalToProcessIOQueue.write(data, offset, count);
    }

    /** Write the Unicode code point to the terminal encoded in UTF-8. */
    public void writeCodePoint(boolean prependEscape, int codePoint) {
        if (codePoint > 1114111 || (codePoint >= 0xD800 && codePoint <= 0xDFFF)) {
            throw new IllegalArgumentException("Invalid code point: " + codePoint);
        }
        int pos = 0;
        if (prependEscape) mUtf8InputBuffer[pos++] = 27;
        if (codePoint <= 0b1111111) {
            mUtf8InputBuffer[pos++] = (byte) codePoint;
        } else if (codePoint <= 0b11111111111) {
            mUtf8InputBuffer[pos++] = (byte) (0b11000000 | (codePoint >> 6));
            mUtf8InputBuffer[pos++] = (byte) (0b10000000 | (codePoint & 0b111111));
        } else if (codePoint <= 0b1111111111111111) {
            mUtf8InputBuffer[pos++] = (byte) (0b11100000 | (codePoint >> 12));
            mUtf8InputBuffer[pos++] = (byte) (0b10000000 | ((codePoint >> 6) & 0b111111));
            mUtf8InputBuffer[pos++] = (byte) (0b10000000 | (codePoint & 0b111111));
        } else {
            mUtf8InputBuffer[pos++] = (byte) (0b11110000 | (codePoint >> 18));
            mUtf8InputBuffer[pos++] = (byte) (0b10000000 | ((codePoint >> 12) & 0b111111));
            mUtf8InputBuffer[pos++] = (byte) (0b10000000 | ((codePoint >> 6) & 0b111111));
            mUtf8InputBuffer[pos++] = (byte) (0b10000000 | (codePoint & 0b111111));
        }
        write(mUtf8InputBuffer, 0, pos);
    }

    public TerminalEmulator getEmulator() {
        return mEmulator;
    }

    protected void notifyScreenUpdate() {
        mClient.onTextChanged(this);
    }

    public void reset() {
        mEmulator.reset();
        notifyScreenUpdate();
    }

    /** Close the remote end, as the user asked. */
    public void finishIfRunning() {
        if (mRunning) mTransport.close();
    }

    private void cleanupResources(int exitStatus) {
        synchronized (this) {
            mRunning = false;
            mExitStatus = exitStatus;
        }
        mTerminalToProcessIOQueue.close();
        mProcessToTerminalIOQueue.close();
    }

    @Override
    public void titleChanged(String oldTitle, String newTitle) {
        mClient.onTitleChanged(this);
    }

    public synchronized boolean isRunning() {
        return mRunning;
    }

    /** Only valid if not {@link #isRunning()}. */
    public synchronized int getExitStatus() {
        return mExitStatus;
    }

    @Override
    public void onCopyTextToClipboard(String text) {
        mClient.onCopyTextToClipboard(this, text);
    }

    @Override
    public void onPasteTextFromClipboard() {
        mClient.onPasteTextFromClipboard(this);
    }

    @Override
    public void onBell() {
        mClient.onBell(this);
    }

    @Override
    public void onColorsChanged() {
        mClient.onColorsChanged(this);
    }

    @SuppressLint("HandlerLeak")
    class MainThreadHandler extends Handler {

        final byte[] mReceiveBuffer = new byte[16 * 1024];

        MainThreadHandler() {
            super(Looper.getMainLooper());
        }

        @Override
        public void handleMessage(Message msg) {
            if (mEmulator != null) {
                int bytesRead;
                boolean any = false;
                while ((bytesRead = mProcessToTerminalIOQueue.read(mReceiveBuffer, false)) > 0) {
                    mEmulator.append(mReceiveBuffer, bytesRead);
                    any = true;
                }
                if (any) notifyScreenUpdate();
            }

            if (msg.what == MSG_PROCESS_EXITED) {
                cleanupResources((Integer) msg.obj);
                mClient.onSessionFinished(TerminalSession.this);
            }
        }
    }
}
