package com.genymobile.scrcpy.video;

import android.media.MediaCodec;
import android.os.Bundle;
import android.system.Os;

import com.genymobile.scrcpy.util.IO;

import java.io.FileDescriptor;
import java.io.IOException;
import java.nio.ByteBuffer;

// Experiment only. The reverse direction of the private video socket carries
// one-byte requests, never touch events. This process owns exactly one session.
final class DemandGate {
    private final FileDescriptor fd;
    private final MediaCodec codec;
    private int mode = 255; // 0 = suspended, 1..254 = one shot, 255 = continuous
    private long requestUs;
    private boolean paused;

    DemandGate(MediaCodec codec, FileDescriptor fd) {
        this.codec = codec;
        this.fd = fd;
        new Thread(this::listen, "probe-requests").start();
    }

    private void listen() {
        byte[] cmd = new byte[1];
        try {
            while (Os.read(fd, cmd, 0, 1) == 1) {
                synchronized (this) {
                    mode = cmd[0] & 255;
                    requestUs = System.nanoTime() / 1000;
                    suspend(mode == 0);
                }
            }
            // A paused encoder may be blocked indefinitely in dequeueOutputBuffer.
            System.exit(0);
        } catch (Exception e) {
            e.printStackTrace();
            System.exit(1);
        }
    }

    private void suspend(boolean next) {
        if (paused == next) return;
        Bundle args = new Bundle();
        args.putInt(MediaCodec.PARAMETER_KEY_SUSPEND, next ? 1 : 0);
        codec.setParameters(args);
        paused = next;
    }

    void beforePacket(long pts, boolean config) throws IOException {
        ByteBuffer meta = ByteBuffer.allocate(24);
        synchronized (this) {
            long now = System.nanoTime() / 1000;
            meta.putLong(mode).putLong(requestUs).putLong(now);
            if (!config && mode > 0 && mode < 255 && pts >= requestUs && pts <= now) {
                suspend(true);
                mode = 0;
            }
        }
        meta.flip();
        // Keep even in-flight frames in the stream for H.264 reference continuity.
        IO.writeFully(fd, meta);
    }
}
