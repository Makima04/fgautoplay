package com.genymobile.scrcpy.video;

import android.media.MediaCodec;
import android.os.Bundle;
import android.system.Os;

import com.genymobile.scrcpy.util.IO;
import com.genymobile.scrcpy.util.Ln;

import java.io.FileDescriptor;
import java.io.IOException;
import java.nio.ByteBuffer;

// Production on-demand / continuous hybrid gate for local BlueStacks scrcpy sessions.
// Reverse video socket carries fixed 5-byte commands [u8 op, u32_be req_id], never touch events.
// Forward video socket carries an 8-byte handshake ("FGOD", version=1) after the codec id,
// then a 24-byte big-endian tag [u64 tag, u64 a, u64 b] before every session meta or media packet.
final class HybridGate {
    private static final byte[] HANDSHAKE = {'F', 'G', 'O', 'D', 0, 0, 0, 1};
    private static final int PROTOCOL_VERSION = 1;
    private static final int CMD_BYTES = 5;

    private static final int OP_PAUSE = 0;
    private static final int OP_ONE_SHOT = 1;
    private static final int OP_CONTINUOUS = 2;

    private static final long TAG_PAUSED = 0L;
    private static final long TAG_CONTINUOUS = 1L << 32;
    private static final long TAG_SESSION_META = -1L;

    private final FileDescriptor fd;
    private final ByteBuffer meta = ByteBuffer.allocate(24);
    private MediaCodec codec;
    private long mode = TAG_CONTINUOUS;
    private long requestUs;
    private boolean desiredPaused;
    private boolean appliedPaused;
    private volatile boolean closed;
    private boolean started;

    HybridGate(FileDescriptor fd) {
        this.fd = fd;
        this.requestUs = nowUs();
    }

    private static long nowUs() {
        return System.nanoTime() / 1000L;
    }

    void sendHandshake() throws IOException {
        IO.writeFully(fd, HANDSHAKE, 0, HANDSHAKE.length);
        synchronized (this) {
            if (!started) {
                started = true;
                Thread listener = new Thread(this::listen, "fgo-hybrid-gate");
                listener.setDaemon(true);
                listener.start();
            }
        }
    }

    void attachCodec(MediaCodec nextCodec) {
        synchronized (this) {
            this.codec = nextCodec;
            this.appliedPaused = false;
            if (this.desiredPaused) {
                applySuspendLocked(true);
            }
        }
    }

    void detachCodec() {
        synchronized (this) {
            this.codec = null;
            this.appliedPaused = false;
        }
    }

    void close() {
        closed = true;
    }

    private boolean readFully(byte[] buf) throws Exception {
        int off = 0;
        while (off < buf.length) {
            int n = Os.read(fd, buf, off, buf.length - off);
            if (n <= 0) {
                return false;
            }
            off += n;
        }
        return true;
    }

    private void listen() {
        byte[] cmd = new byte[CMD_BYTES];
        try {
            while (readFully(cmd)) {
                int op = cmd[0] & 0xFF;
                long reqId = ((cmd[1] & 0xFFL) << 24)
                        | ((cmd[2] & 0xFFL) << 16)
                        | ((cmd[3] & 0xFFL) << 8)
                        | (cmd[4] & 0xFFL);
                synchronized (this) {
                    if (op == OP_PAUSE) {
                        mode = TAG_PAUSED;
                        requestUs = nowUs();
                        desiredPaused = true;
                        applySuspendLocked(true);
                    } else if (op == OP_ONE_SHOT) {
                        if (reqId == 0L) {
                            mode = TAG_PAUSED;
                            requestUs = nowUs();
                            desiredPaused = true;
                            applySuspendLocked(true);
                        } else {
                            mode = reqId;
                            requestUs = nowUs();
                            desiredPaused = false;
                            applySuspendLocked(false);
                        }
                    } else if (op == OP_CONTINUOUS) {
                        mode = TAG_CONTINUOUS;
                        requestUs = nowUs();
                        desiredPaused = false;
                        applySuspendLocked(false);
                    } else {
                        throw new IOException("Unknown hybrid command opcode: " + op);
                    }
                }
            }
            // A suspended encoder may block indefinitely inside dequeueOutputBuffer(-1).
            System.exit(0);
        } catch (Exception e) {
            if (!closed) {
                Ln.e("HybridGate listener error: " + e.getMessage());
                System.exit(1);
            }
        }
    }

    private void applySuspendLocked(boolean next) {
        if (codec == null || appliedPaused == next) {
            return;
        }
        Bundle args = new Bundle();
        args.putInt(MediaCodec.PARAMETER_KEY_SUSPEND, next ? 1 : 0);
        try {
            codec.setParameters(args);
            appliedPaused = next;
        } catch (IllegalStateException e) {
            Ln.w("HybridGate failed to set suspend=" + next + ": " + e.getMessage());
        }
    }

    void beforeSessionMeta() throws IOException {
        meta.clear();
        meta.putLong(TAG_SESSION_META).putLong(PROTOCOL_VERSION).putLong(nowUs());
        meta.flip();
        IO.writeFully(fd, meta);
    }

    void beforePacket(long pts, boolean config) throws IOException {
        meta.clear();
        synchronized (this) {
            long now = nowUs();
            long packetTag = mode;
            long packetReqUs = requestUs;
            if (!config && mode >= 1L && mode < TAG_CONTINUOUS && pts >= requestUs && pts <= now) {
                desiredPaused = true;
                applySuspendLocked(true);
                mode = TAG_PAUSED;
            }
            meta.putLong(packetTag).putLong(packetReqUs).putLong(now);
        }
        meta.flip();
        // Keep in-flight frames in the stream to preserve H.264 reference continuity.
        IO.writeFully(fd, meta);
    }
}
