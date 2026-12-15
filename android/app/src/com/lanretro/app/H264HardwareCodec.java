package com.lanretro.app;

import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Rect;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaCodecList;
import android.media.MediaFormat;
import android.os.Build;
import android.os.Bundle;
import android.view.Surface;

import java.nio.ByteBuffer;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Hardware-accelerated Android MediaCodec H.264 (AVC) zero-copy encoder & decoder.
 * - Host encodes directly via Surface (2x nearest-neighbor GPU upscale for zero 4:2:0 color bleed!)
 *   at steady 6 Mbps CBR with B-frames disabled and low-latency mode enabled.
 * - Client decodes directly to a TextureView Surface with zero CPU pixel copy!
 */
public final class H264HardwareCodec {

    private static final String MIME_AVC = "video/avc";
    private static final int TARGET_BITRATE_BPS = 6_000_000; // 6 Mbps steady CBR (~12 KB/frame at 60fps)
    private static final int TARGET_FPS = 60;
    private static final int I_FRAME_INTERVAL_SEC = 4;

    private static Boolean cachedSupported = null;

    public static synchronized boolean isHardwareSupported() {
        if (cachedSupported != null) return cachedSupported;
        boolean hasEnc = false;
        boolean hasDec = false;
        try {
            MediaCodecList list = new MediaCodecList(MediaCodecList.REGULAR_CODECS);
            for (MediaCodecInfo info : list.getCodecInfos()) {
                boolean hw = isHardwareCodec(info);
                if (!hw) continue;
                for (String type : info.getSupportedTypes()) {
                    if (MIME_AVC.equalsIgnoreCase(type)) {
                        if (info.isEncoder()) hasEnc = true;
                        else hasDec = true;
                    }
                }
            }
        } catch (Throwable ignored) {
        }
        cachedSupported = (hasEnc && hasDec);
        return cachedSupported;
    }

    private static boolean isHardwareCodec(MediaCodecInfo info) {
        if (Build.VERSION.SDK_INT >= 29) {
            return info.isHardwareAccelerated();
        }
        String name = info.getName() != null ? info.getName().toLowerCase() : "";
        return !name.startsWith("omx.google.") && !name.startsWith("c2.android.");
    }

    /** Compute 16-aligned encoder dimensions (2x upscale small retro screens so 4:2:0 chroma stays 1:1 per pixel!). */
    public static int[] computeEncodedSize(int srcW, int srcH) {
        int scaledW = srcW;
        int scaledH = srcH;
        if (srcW <= 512 && srcH <= 320) {
            scaledW = srcW * 2;
            scaledH = srcH * 2;
        }
        int encW = Math.max(256, Math.min(1280, (scaledW + 15) & ~15));
        int encH = Math.max(192, Math.min(720, (scaledH + 15) & ~15));
        return new int[] { encW, encH };
    }

    // =========================================================================
    // Host Hardware H.264 Surface Encoder
    // =========================================================================
    public static final class HostEncoder {
        private MediaCodec codec;
        private Surface inputSurface;
        private Thread drainThread;
        private volatile boolean running = false;
        private int encW = 0;
        private int encH = 0;
        private volatile float latestAspect = 4f / 3f;
        private final AtomicLong encodedFrameSeq = new AtomicLong(0);
        private volatile byte[] cachedConfigNal = null;
        private boolean hwCanvasOk = (Build.VERSION.SDK_INT >= 23);

        private final Paint nearestPaint = new Paint();
        private final Rect srcRect = new Rect();
        private final Rect dstRect = new Rect();

        public HostEncoder() {
            nearestPaint.setFilterBitmap(false);
            nearestPaint.setAntiAlias(false);
            nearestPaint.setDither(false);
        }

        public synchronized void submitFrame(Bitmap bmp, float aspectRatio, boolean forceIdr) {
            if (bmp == null || bmp.isRecycled()) return;
            int srcW = bmp.getWidth();
            int srcH = bmp.getHeight();
            if (srcW <= 0 || srcH <= 0) return;

            int[] target = computeEncodedSize(srcW, srcH);
            if (codec == null || encW != target[0] || encH != target[1]) {
                if (!startInternal(target[0], target[1])) {
                    return;
                }
            }
            if (aspectRatio > 0.3f && aspectRatio < 4.0f) {
                latestAspect = aspectRatio;
            }

            if (forceIdr && codec != null) {
                try {
                    Bundle b = new Bundle();
                    b.putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0);
                    codec.setParameters(b);
                } catch (Throwable ignored) {
                }
            }

            Surface surf = inputSurface;
            if (surf == null || !surf.isValid()) return;
            Canvas c = null;
            try {
                if (hwCanvasOk) {
                    try {
                        c = surf.lockHardwareCanvas();
                    } catch (Throwable t) {
                        hwCanvasOk = false;
                        c = surf.lockCanvas(null);
                    }
                } else {
                    c = surf.lockCanvas(null);
                }
                if (c != null) {
                    srcRect.set(0, 0, srcW, srcH);
                    dstRect.set(0, 0, encW, encH);
                    c.drawBitmap(bmp, srcRect, dstRect, nearestPaint);
                }
            } catch (Throwable ignored) {
            } finally {
                if (c != null) {
                    try {
                        surf.unlockCanvasAndPost(c);
                    } catch (Throwable ignored) {
                    }
                }
            }
        }

        private boolean startInternal(int w, int h) {
            stop();
            MediaCodec mc = null;
            try {
                mc = MediaCodec.createEncoderByType(MIME_AVC);
                MediaFormat fmt = buildEncoderFormat(w, h, true);
                try {
                    mc.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                } catch (Throwable strictErr) {
                    // Fallback to minimal universal format if vendor rejects CBR/LowLatency key
                    mc.release();
                    mc = MediaCodec.createEncoderByType(MIME_AVC);
                    mc.configure(buildEncoderFormat(w, h, false), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                }
                Surface surf = mc.createInputSurface();
                mc.start();

                this.codec = mc;
                this.inputSurface = surf;
                this.encW = w;
                this.encH = h;
                this.cachedConfigNal = null;
                this.running = true;

                final MediaCodec activeCodec = mc;
                this.drainThread = new Thread(() -> drainLoop(activeCodec), "LanRetro-H264-Enc");
                this.drainThread.start();
                return true;
            } catch (Throwable e) {
                if (mc != null) {
                    try { mc.release(); } catch (Throwable ignored) {}
                }
                return false;
            }
        }

        private MediaFormat buildEncoderFormat(int w, int h, boolean aggressiveLowLatency) {
            MediaFormat fmt = MediaFormat.createVideoFormat(MIME_AVC, w, h);
            fmt.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
            fmt.setInteger(MediaFormat.KEY_BIT_RATE, TARGET_BITRATE_BPS);
            fmt.setInteger(MediaFormat.KEY_FRAME_RATE, TARGET_FPS);
            fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, I_FRAME_INTERVAL_SEC);
            if (aggressiveLowLatency) {
                fmt.setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR);
                fmt.setInteger(MediaFormat.KEY_PRIORITY, 0);
                if (Build.VERSION.SDK_INT >= 29) {
                    fmt.setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0);
                }
                if (Build.VERSION.SDK_INT >= 30) {
                    fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
                }
            }
            return fmt;
        }

        private void drainLoop(MediaCodec mc) {
            MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            while (running) {
                try {
                    int idx = mc.dequeueOutputBuffer(info, 12_000);
                    if (idx >= 0) {
                        ByteBuffer buf = mc.getOutputBuffer(idx);
                        if (buf != null && info.size > 0) {
                            buf.position(info.offset);
                            buf.limit(info.offset + info.size);
                            byte[] raw = new byte[info.size];
                            buf.get(raw);

                            boolean isConfig = (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0;
                            boolean isKey = (info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0;

                            if (isConfig) {
                                cachedConfigNal = raw;
                            } else {
                                byte[] sendPayload = raw;
                                if (isKey && cachedConfigNal != null && !startsWithSps(raw)) {
                                    sendPayload = new byte[cachedConfigNal.length + raw.length];
                                    System.arraycopy(cachedConfigNal, 0, sendPayload, 0, cachedConfigNal.length);
                                    System.arraycopy(raw, 0, sendPayload, cachedConfigNal.length, raw.length);
                                }
                                long seq = encodedFrameSeq.incrementAndGet();
                                NativeBridge.nativePushH264Encoded(
                                        seq, encW, encH, latestAspect, isKey, sendPayload);
                            }
                        }
                        mc.releaseOutputBuffer(idx, false);
                    }
                } catch (Throwable e) {
                    if (!running) break;
                    try { Thread.sleep(10); } catch (InterruptedException ignored) {}
                }
            }
        }

        private static boolean startsWithSps(byte[] nal) {
            for (int i = 0; i + 4 < Math.min(nal.length, 12); i++) {
                if (nal[i] == 0 && nal[i + 1] == 0 && nal[i + 2] == 0 && nal[i + 3] == 1) {
                    return (nal[i + 4] & 0x1F) == 7;
                }
            }
            return false;
        }

        public synchronized void stop() {
            running = false;
            Thread t = drainThread;
            drainThread = null;
            if (codec != null) {
                try { codec.signalEndOfInputStream(); } catch (Throwable ignored) {}
            }
            if (t != null) {
                try { t.join(250); } catch (InterruptedException ignored) {}
            }
            if (codec != null) {
                try { codec.stop(); } catch (Throwable ignored) {}
                try { codec.release(); } catch (Throwable ignored) {}
                codec = null;
            }
            if (inputSurface != null) {
                try { inputSurface.release(); } catch (Throwable ignored) {}
                inputSurface = null;
            }
            encW = 0;
            encH = 0;
            cachedConfigNal = null;
        }
    }

    // =========================================================================
    // Client Hardware H.264 Zero-Copy Surface Decoder
    // =========================================================================
    public static final class ClientDecoder {
        private MediaCodec codec;
        private Surface outputSurface;
        private Thread renderThread;
        private volatile boolean running = false;
        private int decW = 0;
        private int decH = 0;
        private boolean waitingForKeyframe = true;
        private long ptsCounterUs = 0;
        private final AtomicInteger renderedCount = new AtomicInteger(0);

        public synchronized void setOutputSurface(Surface surface) {
            if (this.outputSurface == surface) return;
            stopCodecOnly();
            this.outputSurface = surface;
            this.waitingForKeyframe = true;
            if (surface != null && surface.isValid()) {
                NativeBridge.nativeRequestH264Idr();
            }
        }

        public int takeRenderedFramesCount() {
            return renderedCount.getAndSet(0);
        }

        public synchronized void feedNal(int w, int h, boolean isKeyframe, byte[] nal) {
            if (nal == null || nal.length == 0) return;
            if (outputSurface == null || !outputSurface.isValid()) return;

            if (codec == null || decW != w || decH != h) {
                if (!isKeyframe) {
                    NativeBridge.nativeRequestH264Idr();
                    return;
                }
                if (!startDecoder(w, h)) {
                    return;
                }
                waitingForKeyframe = false;
            } else if (waitingForKeyframe) {
                if (!isKeyframe) {
                    return;
                }
                waitingForKeyframe = false;
            }

            try {
                int inIdx = codec.dequeueInputBuffer(5_000);
                if (inIdx >= 0) {
                    ByteBuffer inBuf = codec.getInputBuffer(inIdx);
                    if (inBuf != null) {
                        inBuf.clear();
                        if (inBuf.capacity() < nal.length) {
                            codec.queueInputBuffer(inIdx, 0, 0, 0, 0);
                            return;
                        }
                        inBuf.put(nal);
                        ptsCounterUs += 16_667L;
                        int flags = isKeyframe ? MediaCodec.BUFFER_FLAG_KEY_FRAME : 0;
                        codec.queueInputBuffer(inIdx, 0, nal.length, ptsCounterUs, flags);
                    }
                }
            } catch (Throwable e) {
                stopCodecOnly();
                waitingForKeyframe = true;
                NativeBridge.nativeRequestH264Idr();
            }
        }

        private boolean startDecoder(int w, int h) {
            stopCodecOnly();
            if (outputSurface == null || !outputSurface.isValid()) return false;
            MediaCodec mc = null;
            try {
                mc = MediaCodec.createDecoderByType(MIME_AVC);
                MediaFormat fmt = MediaFormat.createVideoFormat(MIME_AVC, w, h);
                fmt.setInteger(MediaFormat.KEY_PRIORITY, 0);
                if (Build.VERSION.SDK_INT >= 30) {
                    fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1);
                }
                try {
                    mc.configure(fmt, outputSurface, null, 0);
                } catch (Throwable strictErr) {
                    mc.release();
                    mc = MediaCodec.createDecoderByType(MIME_AVC);
                    mc.configure(MediaFormat.createVideoFormat(MIME_AVC, w, h), outputSurface, null, 0);
                }
                mc.start();
                this.codec = mc;
                this.decW = w;
                this.decH = h;
                this.running = true;

                final MediaCodec activeCodec = mc;
                this.renderThread = new Thread(() -> renderLoop(activeCodec), "LanRetro-H264-Dec");
                this.renderThread.start();
                return true;
            } catch (Throwable e) {
                if (mc != null) {
                    try { mc.release(); } catch (Throwable ignored) {}
                }
                return false;
            }
        }

        private void renderLoop(MediaCodec mc) {
            MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            while (running) {
                try {
                    int outIdx = mc.dequeueOutputBuffer(info, 10_000);
                    if (outIdx >= 0) {
                        // Zero-copy direct render onto TextureView GPU Surface!
                        mc.releaseOutputBuffer(outIdx, true);
                        renderedCount.incrementAndGet();
                    }
                } catch (Throwable e) {
                    if (!running) break;
                    try { Thread.sleep(10); } catch (InterruptedException ignored) {}
                }
            }
        }

        private void stopCodecOnly() {
            running = false;
            Thread t = renderThread;
            renderThread = null;
            if (t != null) {
                try { t.join(250); } catch (InterruptedException ignored) {}
            }
            if (codec != null) {
                try { codec.stop(); } catch (Throwable ignored) {}
                try { codec.release(); } catch (Throwable ignored) {}
                codec = null;
            }
            decW = 0;
            decH = 0;
        }

        public synchronized void stop() {
            stopCodecOnly();
            outputSurface = null;
            waitingForKeyframe = true;
        }
    }
}
