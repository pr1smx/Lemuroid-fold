package com.lanretro.app;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.PixelFormat;
import android.graphics.PorterDuff;
import android.graphics.Rect;
import android.graphics.RectF;
import android.graphics.Typeface;
import android.os.Build;
import android.os.Process;
import android.util.SparseIntArray;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;

import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.locks.LockSupport;

public class GameView extends SurfaceView implements SurfaceHolder.Callback, Runnable {

    public static final int LAYOUT_AUTO         = 0; // Auto: foldable inner -> split deck, slab -> landscape overlay
    public static final int LAYOUT_FOLD_SPLIT   = 1; // Top half pure display + bottom half tactile gamepad deck
    public static final int LAYOUT_SLAB_OVERLAY = 2; // Fullscreen landscape + translucent on-screen arcade buttons
    public static final int LAYOUT_GAMEPAD_ONLY = 3; // Clean fullscreen (external Bluetooth/USB gamepad)

    public interface HostCallback {
        void onOpenMenu();
        void onToggleTurboQuick();
        void onCycleLayoutQuick();
        void onH264ViewportChanged(boolean active, int left, int top, int width, int height);
    }

    private static class TouchButton {
        final String label;
        final int bit;       // 0 for UI action buttons
        final int actionId;  // 0=normal, 1=menu, 2=turbo, 3=layout
        final int fillColor;
        final int activeColor;
        final boolean isRect;
        float cx, cy, r;
        final RectF rect = new RectF();
        boolean pressed;

        TouchButton(String label, int bit, int actionId, int fillColor, int activeColor, boolean isRect) {
            this.label = label;
            this.bit = bit;
            this.actionId = actionId;
            this.fillColor = fillColor;
            this.activeColor = activeColor;
            this.isRect = isRect;
        }

        boolean hit(float x, float y) {
            if (isRect) {
                return x >= rect.left - 12 && x <= rect.right + 12 && y >= rect.top - 12 && y <= rect.bottom + 12;
            }
            float dx = x - cx;
            float dy = y - cy;
            float hr = r * 1.18f;
            return dx * dx + dy * dy <= hr * hr;
        }
    }

    private final HostCallback callback;
    private volatile boolean running = false;
    private Thread renderThread;

    // Framebuffer
    private int[] pixelBuf = new int[512 * 512];
    private Bitmap frameBitmap = null;
    private int frameW = 0;
    private int frameH = 0;
    private long lastFrameSeq = -1;
    private volatile float aspectRatio = 4f / 3f;
    private volatile String hudShortText = "";
    private volatile String hudDetailText = "";
    private volatile boolean hudIsClient = false;
    private volatile int hudPingMs = 0;
    private volatile boolean hudExpanded = false;
    private final RectF hudHitRect = new RectF();
    private volatile boolean resyncing = false;
    private float resyncSpinDeg = 0f;
    private volatile boolean uiDirty = true;
    private volatile int renderFps = 0;

    // Hardware H.264 zero-copy encoder (Host) & decoder (Client)
    private final H264HardwareCodec.HostEncoder h264Encoder = new H264HardwareCodec.HostEncoder();
    private final H264HardwareCodec.ClientDecoder h264Decoder = new H264HardwareCodec.ClientDecoder();
    private volatile boolean h264ClientMode = false;
    private boolean h264EncoderActive = false;
    private int lastH264Left = -1, lastH264Top = -1, lastH264W = -1, lastH264H = -1;
    private boolean lastH264Visible = false;
    private final int[] h264MetaBuf = new int[4];

    // Slab landscape edge-docked half-hidden pull-out drawers (left: Coin/Start, right: Turbo/Layout/Menu)
    private static final long DOCK_AUTO_HIDE_MS = 5000L;
    private volatile boolean leftDockOpen = false;
    private volatile boolean rightDockOpen = false;
    private volatile long leftDockTouchMs = 0L;
    private volatile long rightDockTouchMs = 0L;
    private float dockHandleR = 38f;
    private float leftHandleCx = 0f, leftHandleCy = 0f;
    private float rightHandleCx = 0f, rightHandleCy = 0f;
    private final RectF leftHandleHit = new RectF();
    private final RectF rightHandleHit = new RectF();
    private final RectF leftDrawerBg = new RectF();
    private final RectF rightDrawerBg = new RectF();

    // Layout & controller config
    private volatile int layoutMode = LAYOUT_AUTO;
    private volatile float splitRatio = 0.50f;    // 50% display / 50% keyboard deck for foldable crease alignment
    private volatile float overlayAlpha = 0.78f;  // Opacity for slab overlay buttons
    private volatile boolean resolvedSplitDeck = false;
    private volatile boolean resolvedShowControls = true;
    private float splitY = 0f;
    private float deckBarBottomY = 0f;

    // Turbo config (desktop parity: per-button bitmask + master toggle + effective ms)
    private volatile boolean turboEnabled = false;
    private volatile int turboMask = NativeBridge.BIT_B | NativeBridge.BIT_A;
    private volatile int turboIntervalMs = 100;

    // Input state
    private volatile int touchInputMask = 0;
    private volatile int hwKeyMask = 0;
    private volatile int hwAxisMask = 0;

    // Virtual joystick
    private float stickBaseX, stickBaseY, stickRadius;
    private float stickKnobX, stickKnobY;
    private float stickTouchZoneMaxX, stickTouchZoneMinY;
    private int stickPointerId = -1;
    private int stickDirMask = 0;
    // Maps pointerId -> bitmask of button indices (1 << btnIdx), supporting multi-button thumb-roll (A+B, C+D, etc.)
    private final SparseIntArray pointerToBtnBits = new SparseIntArray();
    private final List<TouchButton> buttons = new ArrayList<>();

    // Paints
    private final Paint bitmapPaint = new Paint();
    private final Paint bgPaint = new Paint();
    private final Paint deckBgPaint = new Paint();
    private final Paint deckBarPaint = new Paint();
    private final Paint dividerPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint wellPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint stickBasePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint stickStrokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint stickDirPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint stickKnobPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint btnFillPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint btnStrokePaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint btnTextPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint badgeBgPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint badgeTextPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hudBgPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hudCardBgPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hudBorderPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hudDotPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hudTextPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint hudSubTextPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint syncBgPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final Paint syncArcPaint = new Paint(Paint.ANTI_ALIAS_FLAG);
    private final RectF syncArcRect = new RectF();
    private final Rect srcRect = new Rect();
    private final RectF dstRect = new RectF();

    public GameView(Context context, HostCallback callback) {
        super(context);
        this.callback = callback;
        getHolder().addCallback(this);
        setZOrderOnTop(true);
        getHolder().setFormat(PixelFormat.TRANSLUCENT);
        setFocusable(true);
        setFocusableInTouchMode(true);
        setKeepScreenOn(true);

        bitmapPaint.setFilterBitmap(false);
        bitmapPaint.setDither(false);
        bgPaint.setColor(0xFF05060B);
        deckBgPaint.setColor(0xFF101320);
        deckBarPaint.setColor(0xFF171B2D);

        dividerPaint.setColor(0xFF6C5CE7);
        dividerPaint.setStrokeWidth(3f);

        wellPaint.setColor(0xFF0B0E18);

        stickBasePaint.setColor(0xFF1B2034);
        stickStrokePaint.setStyle(Paint.Style.STROKE);
        stickStrokePaint.setColor(0xCC7B6CF6);
        stickStrokePaint.setStrokeWidth(4.5f);
        stickDirPaint.setColor(0xAA9AA3C2);
        stickDirPaint.setTextAlign(Paint.Align.CENTER);
        stickDirPaint.setTypeface(Typeface.DEFAULT_BOLD);
        stickKnobPaint.setColor(0xEE9B8BFF);

        btnStrokePaint.setStyle(Paint.Style.STROKE);
        btnStrokePaint.setColor(0xBBFFFFFF);
        btnStrokePaint.setStrokeWidth(3f);

        btnTextPaint.setColor(Color.WHITE);
        btnTextPaint.setTextAlign(Paint.Align.CENTER);
        btnTextPaint.setTypeface(Typeface.DEFAULT_BOLD);

        badgeBgPaint.setColor(0xFFFFB142);
        badgeTextPaint.setColor(0xFF111422);
        badgeTextPaint.setTextAlign(Paint.Align.CENTER);
        badgeTextPaint.setTypeface(Typeface.DEFAULT_BOLD);

        hudBgPaint.setColor(0xA80C101C);
        hudCardBgPaint.setColor(0xCC0D1222);
        hudBorderPaint.setStyle(Paint.Style.STROKE);
        hudBorderPaint.setColor(0x996C5CE7);
        hudBorderPaint.setStrokeWidth(2.5f);
        hudDotPaint.setColor(0xFF2ED573);
        hudTextPaint.setColor(0xFFE9EEFF);
        hudTextPaint.setTypeface(Typeface.DEFAULT_BOLD);
        hudSubTextPaint.setColor(0xFFB8C4E0);

        syncBgPaint.setColor(0xAA0C1222);
        syncArcPaint.setStyle(Paint.Style.STROKE);
        syncArcPaint.setColor(0xFF00CEC9);
        syncArcPaint.setStrokeWidth(4f);
        syncArcPaint.setStrokeCap(Paint.Cap.ROUND);

        initButtons();
    }

    private void initButtons() {
        buttons.clear();
        // 0..3: Main 4 arcade buttons matching desktop J/K/U/I -> B/A/Y/X
        buttons.add(new TouchButton("A", NativeBridge.BIT_B, 0, 0xFFE84393, 0xFFFF79B8, false));
        buttons.add(new TouchButton("B", NativeBridge.BIT_A, 0, 0xFF00B894, 0xFF3BF0C8, false));
        buttons.add(new TouchButton("C", NativeBridge.BIT_Y, 0, 0xFF0984E3, 0xFF4EB3FF, false));
        buttons.add(new TouchButton("D", NativeBridge.BIT_X, 0, 0xFFE6A23C, 0xFFFFD56B, false));
        // 4..5: Shoulder E/L & F/R
        buttons.add(new TouchButton("E / L", NativeBridge.BIT_L, 0, 0xFF475069, 0xFF7784A8, true));
        buttons.add(new TouchButton("F / R", NativeBridge.BIT_R, 0, 0xFF475069, 0xFF7784A8, true));
        // 6..7: Coin / Start
        buttons.add(new TouchButton("投币", NativeBridge.BIT_SELECT, 0, 0xFFD96548, 0xFFFF8F70, true));
        buttons.add(new TouchButton("开始", NativeBridge.BIT_START, 0, 0xFF00A8A3, 0xFF3AE8E3, true));
        // 8..10: Quick Turbo, Layout Switch, Menu
        buttons.add(new TouchButton("⚡连发", 0, 2, 0xFF3A405A, 0xFFFFB142, true));
        buttons.add(new TouchButton("📐布局", 0, 3, 0xFF2E3650, 0xFF53C7F0, true));
        buttons.add(new TouchButton("☰菜单", 0, 1, 0xFF6C5CE7, 0xFF9B8BFF, true));
    }

    public static boolean isSquareOrFoldableDisplay(int w, int h) {
        if (w <= 0 || h <= 0) return false;
        float ratio = (float) Math.max(w, h) / (float) Math.min(w, h);
        // Unfolded foldables (e.g. OPPO Find N 1920x1792 = 1.07, Galaxy Z Fold = 1.19) have ratio < 1.48
        return ratio < 1.48f;
    }

    private void layoutControls(int w, int h) {
        if (w <= 0 || h <= 0) return;

        if (layoutMode == LAYOUT_GAMEPAD_ONLY) {
            resolvedSplitDeck = false;
            resolvedShowControls = false;
            splitY = h;
            deckBarBottomY = h;
            return;
        }

        resolvedShowControls = true;
        if (layoutMode == LAYOUT_FOLD_SPLIT) {
            resolvedSplitDeck = true;
        } else if (layoutMode == LAYOUT_SLAB_OVERLAY) {
            resolvedSplitDeck = false;
        } else {
            // LAYOUT_AUTO
            resolvedSplitDeck = isSquareOrFoldableDisplay(w, h) || (h > w * 1.15f);
        }

        if (resolvedSplitDeck) {
            layoutFoldableSplitDeck(w, h);
        } else {
            layoutSlabOverlay(w, h);
        }
    }

    private void layoutFoldableSplitDeck(int w, int h) {
        splitY = h * splitRatio;
        float deckH = h - splitY;
        float barH = Math.max(Math.min(deckH * 0.135f, 88f), 56f);
        deckBarBottomY = splitY + barH;

        float padX = Math.max(w * 0.03f, 24f);
        float gap = Math.max(w * 0.014f, 10f);

        // 5 tactile deck bar pills along the fold hinge: Coin, Start, Turbo, Layout, Menu
        int[] barIndices = {6, 7, 8, 9, 10};
        float pillW = (w - padX * 2f - gap * (barIndices.length - 1)) / barIndices.length;
        float pillTop = splitY + barH * 0.14f;
        float pillBot = deckBarBottomY - barH * 0.14f;
        for (int i = 0; i < barIndices.length; i++) {
            float l = padX + i * (pillW + gap);
            buttons.get(barIndices[i]).rect.set(l, pillTop, l + pillW, pillBot);
        }

        // Control pad area below the hinge bar
        float padTop = deckBarBottomY + Math.max(deckH * 0.03f, 12f);
        float padBottom = h - Math.max(deckH * 0.045f, 20f);
        float padH = Math.max(padBottom - padTop, 160f);

        // Shoulder E/L (left-top of pad) & F/R (right-top of pad)
        float shW = Math.min(w * 0.22f, 210f);
        float shH = Math.max(Math.min(padH * 0.15f, 68f), 44f);
        buttons.get(4).rect.set(padX, padTop, padX + shW, padTop + shH);
        buttons.get(5).rect.set(w - padX - shW, padTop, w - padX, padTop + shH);

        float mainTop = padTop + shH + Math.max(padH * 0.03f, 10f);
        float mainH = Math.max(padBottom - mainTop, 120f);
        float mainCenterY = mainTop + mainH * 0.52f;

        // Left oversized 8-way arcade joystick
        stickRadius = Math.min(w * 0.165f, mainH * 0.43f);
        stickRadius = Math.max(stickRadius, 86f);
        stickBaseX = Math.max(padX + stickRadius * 1.15f, w * 0.22f);
        stickBaseY = mainCenterY;
        stickTouchZoneMaxX = w * 0.48f;
        stickTouchZoneMinY = deckBarBottomY;
        if (stickPointerId == -1) {
            stickKnobX = stickBaseX;
            stickKnobY = stickBaseY;
        }

        // Right 4-button arcade diamond (A/B bottom row, C/D top row, generous non-overlapping spacing)
        float btnR = Math.min(w * 0.068f, mainH * 0.185f);
        btnR = Math.max(btnR, 40f);
        float dx = btnR * 2.55f;
        float dy = btnR * 2.52f;
        float rightCenterX = Math.min(w - padX - btnR * 1.18f - dx * 0.56f, w * 0.75f);

        setCircle(buttons.get(0), rightCenterX - dx * 0.52f, mainCenterY + dy * 0.56f, btnR); // A
        setCircle(buttons.get(1), rightCenterX + dx * 0.52f, mainCenterY + dy * 0.34f, btnR); // B
        setCircle(buttons.get(2), rightCenterX - dx * 0.46f, mainCenterY - dy * 0.46f, btnR); // C
        setCircle(buttons.get(3), rightCenterX + dx * 0.56f, mainCenterY - dy * 0.68f, btnR); // D
    }

    private void layoutSlabOverlay(int w, int h) {
        splitY = h;
        deckBarBottomY = h;
        float unit = Math.min(w, h);
        float targetAspect = (aspectRatio > 0.3f && aspectRatio < 4.0f) ? aspectRatio : (4f / 3f);
        float videoW = Math.min((float) w, (float) h * targetAspect);
        float pillarW = Math.max(0f, (w - videoW) * 0.5f);

        float edgePad = Math.max(w * 0.016f, 22f);
        float marginX = Math.max(w * 0.030f, 28f);
        float marginBottom = Math.max(h * 0.065f, 24f);

        // Left virtual joystick (tucked comfortably toward the left black margin)
        stickRadius = Math.max(unit * 0.172f, 86f);
        stickBaseX = marginX + stickRadius * 1.12f;
        stickBaseY = h - marginBottom - stickRadius * 1.04f;
        stickTouchZoneMaxX = w * 0.48f;
        stickTouchZoneMinY = h * 0.24f;
        if (stickPointerId == -1) {
            stickKnobX = stickBaseX;
            stickKnobY = stickBaseY;
        }

        // Right 4-button arcade diamond (tucked comfortably toward the right black margin)
        float btnR = Math.max(unit * 0.080f, 40f);
        float clusterRight = w - marginX - btnR * 1.10f;
        float clusterBottom = h - marginBottom - btnR * 1.08f;
        float dx = btnR * 2.40f;
        float dy = btnR * 2.40f;

        setCircle(buttons.get(0), clusterRight - dx, clusterBottom + btnR * 0.14f, btnR);
        setCircle(buttons.get(1), clusterRight, clusterBottom - btnR * 0.34f, btnR);
        setCircle(buttons.get(2), clusterRight - dx * 0.90f, clusterBottom - dy + btnR * 0.14f, btnR);
        setCircle(buttons.get(3), clusterRight + btnR * 0.06f, clusterBottom - dy - btnR * 0.34f, btnR);

        // Left & right edge-docked half-hidden floating tabs (tap to slide out Coin/Start or Turbo/Layout/Menu)
        float dockTopY = Math.max(h * 0.055f, 24f);
        dockHandleR = Math.max(Math.min(unit * 0.044f, 46f), 30f);
        float handleCy = dockTopY + dockHandleR;
        float pillH = Math.max(Math.min(unit * 0.068f, 72f), 44f);
        float pillW = Math.max(Math.min(unit * 0.135f, 146f), 88f);
        float gap = Math.max(unit * 0.011f, 10f);
        float drawerPad = 12f;
        float btnTop = handleCy - pillH * 0.5f;
        float btnBot = handleCy + pillH * 0.5f;

        // Left half-hidden tab & slide-out drawer: [‹] [投币] [开始]
        leftHandleCx = dockHandleR * 0.24f;
        leftHandleCy = handleCy;
        leftHandleHit.set(0f, handleCy - dockHandleR * 1.35f, dockHandleR * 1.55f, handleCy + dockHandleR * 1.35f);
        float leftStartX = dockHandleR * 1.25f;
        buttons.get(6).rect.set(leftStartX, btnTop, leftStartX + pillW, btnBot);
        buttons.get(7).rect.set(leftStartX + pillW + gap, btnTop, leftStartX + pillW * 2f + gap, btnBot);
        leftDrawerBg.set(-24f, btnTop - drawerPad, leftStartX + pillW * 2f + gap + drawerPad, btnBot + drawerPad);

        // Right half-hidden tab & slide-out drawer: [⚡连发] [📐布局] [☰菜单] [›]
        rightHandleCx = w - dockHandleR * 0.24f;
        rightHandleCy = handleCy;
        rightHandleHit.set(w - dockHandleR * 1.55f, handleCy - dockHandleR * 1.35f, w, handleCy + dockHandleR * 1.35f);
        float rightEndX = w - dockHandleR * 1.25f;
        buttons.get(10).rect.set(rightEndX - pillW, btnTop, rightEndX, btnBot);
        buttons.get(9).rect.set(rightEndX - pillW * 2f - gap, btnTop, rightEndX - pillW - gap, btnBot);
        buttons.get(8).rect.set(rightEndX - pillW * 3f - gap * 2f, btnTop, rightEndX - pillW * 2f - gap * 2f, btnBot);
        rightDrawerBg.set(rightEndX - pillW * 3f - gap * 2f - drawerPad, btnTop - drawerPad, w + 24f, btnBot + drawerPad);

        // Shoulder E/L & F/R positioned cleanly in the side margins below the edge tabs
        float shW = Math.max(Math.min(unit * 0.16f, 172f), 100f);
        float shH = Math.max(Math.min(unit * 0.068f, 70f), 44f);
        float shY = btnBot + drawerPad + Math.max(h * 0.032f, 20f);
        buttons.get(4).rect.set(edgePad, shY, edgePad + shW, shY + shH);
        buttons.get(5).rect.set(w - edgePad - shW, shY, w - edgePad, shY + shH);
    }

    private void setCircle(TouchButton b, float cx, float cy, float r) {
        b.cx = cx;
        b.cy = cy;
        b.r = r;
    }

    public void updateMetadata(String shortHud, String detailHud, boolean isClient, int pingMs, float aspect) {
        this.hudShortText = shortHud != null ? shortHud : "";
        this.hudDetailText = detailHud != null ? detailHud : "";
        this.hudIsClient = isClient;
        this.hudPingMs = pingMs;
        if (aspect > 0.3f && aspect < 4.0f) {
            boolean aspectChanged = Math.abs(this.aspectRatio - aspect) > 0.05f;
            this.aspectRatio = aspect;
            if (aspectChanged && getWidth() > 0 && getHeight() > 0) {
                layoutControls(getWidth(), getHeight());
            }
        }
        this.uiDirty = true;
    }

    public void setHudExpanded(boolean expanded) {
        this.hudExpanded = expanded;
        this.uiDirty = true;
    }

    public void setResyncing(boolean active) {
        this.resyncing = active;
        this.uiDirty = true;
    }

    public void setTurboConfig(boolean enabled, int mask, int intervalMs) {
        this.turboEnabled = enabled;
        this.turboMask = mask;
        this.turboIntervalMs = intervalMs;
        this.uiDirty = true;
    }

    private volatile boolean hardwareCanvasSupported = (Build.VERSION.SDK_INT >= 23);

    public void setLayoutConfig(int mode, float splitRatioVal, float overlayAlphaVal) {
        float clampedSplit = Math.max(0.40f, Math.min(0.65f, splitRatioVal));
        float clampedAlpha = Math.max(0.30f, Math.min(1.0f, overlayAlphaVal));
        boolean changed = (this.layoutMode != mode)
                || (Math.abs(this.splitRatio - clampedSplit) > 0.001f)
                || (Math.abs(this.overlayAlpha - clampedAlpha) > 0.001f);
        this.layoutMode = mode;
        this.splitRatio = clampedSplit;
        this.overlayAlpha = clampedAlpha;
        if (changed) {
            layoutControls(getWidth(), getHeight());
            this.uiDirty = true;
        }
    }

    public boolean isResolvedSplitDeck() {
        return resolvedSplitDeck;
    }

    public int getRenderFps() {
        return renderFps;
    }

    public int getDisplayRefreshHz() {
        return Math.round(queryDisplayRefreshHz());
    }

    public void startLoop() {
        if (running) return;
        running = true;
        renderThread = new Thread(this, "LanRetro-GameLoop");
        renderThread.start();
    }

    public void setH264OutputSurface(Surface surface) {
        h264Decoder.setOutputSurface(surface);
    }

    public void stopHardwareCodecs() {
        h264Encoder.stop();
        h264Decoder.stop();
        h264EncoderActive = false;
        h264ClientMode = false;
        notifyH264Viewport(false, 0, 0, 0, 0);
    }

    private void notifyH264Viewport(boolean active, int left, int top, int w, int h) {
        if (active == lastH264Visible
                && (!active || (left == lastH264Left && top == lastH264Top && w == lastH264W && h == lastH264H))) {
            return;
        }
        lastH264Visible = active;
        lastH264Left = left;
        lastH264Top = top;
        lastH264W = w;
        lastH264H = h;
        if (callback != null) {
            post(() -> callback.onH264ViewportChanged(active, left, top, w, h));
        }
    }

    private void syncH264ViewportRect(int cw, int ch) {
        if (cw <= 0 || ch <= 0) return;
        float viewBottom = resolvedSplitDeck ? splitY : ch;
        float videoH = Math.max(viewBottom, 1f);
        float targetAspect = aspectRatio > 0.3f ? aspectRatio : (4f / 3f);
        float boxAspect = (float) cw / videoH;
        float drawW, drawH;
        if (boxAspect > targetAspect) {
            drawH = videoH;
            drawW = videoH * targetAspect;
        } else {
            drawW = cw;
            drawH = cw / targetAspect;
        }
        int left = Math.round((cw - drawW) * 0.5f);
        int top = Math.round((videoH - drawH) * 0.5f);
        notifyH264Viewport(true, left, top, Math.max(1, Math.round(drawW)), Math.max(1, Math.round(drawH)));
    }

    public void stopLoop() {
        running = false;
        if (renderThread != null) {
            try {
                renderThread.join(400);
            } catch (InterruptedException ignored) {
            }
            renderThread = null;
        }
        stopHardwareCodecs();
    }

    @Override
    protected void onSizeChanged(int w, int h, int oldw, int oldh) {
        super.onSizeChanged(w, h, oldw, oldh);
        layoutControls(w, h);
        uiDirty = true;
    }

    @Override
    public void surfaceCreated(SurfaceHolder holder) {
        layoutControls(getWidth(), getHeight());
        uiDirty = true;
        startLoop();
    }

    @Override
    public void surfaceChanged(SurfaceHolder holder, int format, int width, int height) {
        layoutControls(width, height);
        uiDirty = true;
    }

    @Override
    public void surfaceDestroyed(SurfaceHolder holder) {
        stopLoop();
    }

    private float queryDisplayRefreshHz() {
        try {
            Display d = getDisplay();
            if (d != null) {
                float hz = d.getRefreshRate();
                if (hz >= 24f && hz <= 240f) return hz;
            }
        } catch (Throwable ignored) {
        }
        return 60f;
    }

    @Override
    public void run() {
        // Keep game/render thread on performance cores across Xiaomi/Redmi/Samsung/OPPO schedulers
        try {
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY);
        } catch (Throwable ignored) {
        }

        long framePeriodNs = 16_666_667L;
        long nextDeadlineNs = System.nanoTime();
        int periodPollCounter = 0;
        boolean streamClient = false;
        boolean h264Stream = false;
        float displayHz = queryDisplayRefreshHz();
        long fpsWinStartNs = System.nanoTime();
        int fpsWinDraws = 0;
        lastFrameSeq = -1;
        uiDirty = true;

        while (running) {
            long iterStartNs = System.nanoTime();

            // Query exact core frame period & stream codec mode periodically
            if (periodPollCounter <= 0) {
                streamClient = NativeBridge.nativeIsStreamClient();
                h264Stream = streamClient && NativeBridge.nativeIsH264StreamClient();
                if (h264ClientMode != h264Stream) {
                    h264ClientMode = h264Stream;
                    uiDirty = true;
                    if (!h264Stream) {
                        h264Decoder.stop();
                        notifyH264Viewport(false, 0, 0, 0, 0);
                    }
                }
                if (!streamClient) {
                    long queried = NativeBridge.nativeGetTargetFrameTimeNs();
                    if (queried >= 8_000_000L && queried <= 42_000_000L) {
                        framePeriodNs = queried;
                    }
                }
                displayHz = queryDisplayRefreshHz();
                periodPollCounter = 20;
            } else {
                periodPollCounter--;
            }

            int combinedInput = (touchInputMask | hwKeyMask | hwAxisMask) & 0xFFFF;
            int activeTurbo = turboEnabled ? turboMask : 0;

            boolean hasNewFrame = false;
            long seq = NativeBridge.nativeStepFrame(combinedInput, activeTurbo, turboIntervalMs);

            if (h264Stream) {
                // Zero-copy hardware H.264 Client: feed UDP-reassembled NALs straight into MediaCodec -> TextureView GPU Surface!
                syncH264ViewportRect(getWidth(), getHeight());
                int fed = 0;
                while (fed < 4) {
                    byte[] nal = NativeBridge.nativePopH264Unit(h264MetaBuf);
                    if (nal == null) break;
                    h264Decoder.feedNal(h264MetaBuf[0], h264MetaBuf[1], h264MetaBuf[2] != 0, nal);
                    fed++;
                }
                int hwRendered = h264Decoder.takeRenderedFramesCount();
                if (hwRendered > 0) {
                    fpsWinDraws += hwRendered;
                }
            } else if (seq != 0 && seq != lastFrameSeq) {
                int packed = NativeBridge.nativeCopyFrameArgb(pixelBuf);
                if (packed < 0) {
                    int needed = -packed;
                    pixelBuf = new int[needed];
                    packed = NativeBridge.nativeCopyFrameArgb(pixelBuf);
                }
                if (packed > 0) {
                    int w = (packed >>> 16) & 0xFFFF;
                    int h = packed & 0xFFFF;
                    if (w > 0 && h > 0) {
                        if (frameBitmap == null || frameW != w || frameH != h) {
                            frameW = w;
                            frameH = h;
                            frameBitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
                        }
                        frameBitmap.setPixels(pixelBuf, 0, w, 0, 0, w, h);
                        lastFrameSeq = seq;
                        hasNewFrame = true;

                        // Host hardware H.264 encode hook (only active when >=1 H.264 client is joined!)
                        if (!streamClient) {
                            int h264Flags = NativeBridge.nativeGetHostH264Flags();
                            if ((h264Flags & 1) != 0) {
                                h264EncoderActive = true;
                                h264Encoder.submitFrame(frameBitmap, aspectRatio, (h264Flags & 2) != 0);
                            } else if (h264EncoderActive) {
                                h264EncoderActive = false;
                                h264Encoder.stop();
                            }
                        }
                    }
                }
            }

            // Auto-tuck expanded slab edge drawers back to half-hidden after 5s of idle
            if (!resolvedSplitDeck && (leftDockOpen || rightDockOpen)) {
                long nowMs = System.currentTimeMillis();
                if (leftDockOpen && (nowMs - leftDockTouchMs) > DOCK_AUTO_HIDE_MS) {
                    leftDockOpen = false;
                    uiDirty = true;
                }
                if (rightDockOpen && (nowMs - rightDockTouchMs) > DOCK_AUTO_HIDE_MS) {
                    rightDockOpen = false;
                    uiDirty = true;
                }
            }

            boolean shouldDraw = hasNewFrame || uiDirty || resyncing;
            boolean posted = false;
            if (shouldDraw) {
                SurfaceHolder holder = getHolder();
                if (holder.getSurface() != null && holder.getSurface().isValid()) {
                    Canvas canvas = null;
                    try {
                        // GPU-accelerated HWUI canvas (5-10x faster than CPU software lockCanvas on 1080p/2K screens!)
                        if (hardwareCanvasSupported) {
                            try {
                                canvas = holder.lockHardwareCanvas();
                            } catch (Throwable hwErr) {
                                hardwareCanvasSupported = false;
                                canvas = holder.lockCanvas();
                            }
                        } else {
                            canvas = holder.lockCanvas();
                        }
                        if (canvas != null) {
                            drawScene(canvas);
                        }
                    } catch (Throwable ignored) {
                    } finally {
                        if (canvas != null) {
                            try {
                                holder.unlockCanvasAndPost(canvas);
                                posted = true;
                                uiDirty = false;
                            } catch (Throwable ignored) {
                            }
                        }
                    }
                }
            }

            // Track REAL display-presented game FPS (never inflated by multi-step catch-up!)
            if (!h264Stream && hasNewFrame && posted) {
                fpsWinDraws++;
            }
            long nowNs = System.nanoTime();
            long winElapsedNs = nowNs - fpsWinStartNs;
            if (winElapsedNs >= 500_000_000L) {
                renderFps = Math.round((fpsWinDraws * 1_000_000_000f) / winElapsedNs);
                fpsWinDraws = 0;
                fpsWinStartNs = nowNs;
            }

            if (streamClient) {
                // Stream client: wake up every ~2ms to present incoming Host frames with <3ms jitter
                // and forward touch input immediately without waiting a full 16.7ms frame!
                if (!posted) {
                    LockSupport.parkNanos(2_000_000L);
                }
                nextDeadlineNs = nowNs;
            } else if (displayHz <= 65.0f) {
                // 60Hz displays (Samsung / Xiaomi / Redmi): unlockCanvasAndPost() ALREADY blocks on
                // hardware VSync (~16.67ms). Adding LockSupport.parkNanos AFTER VSync caused missed
                // VSync windows -> 30Hz visible slow motion! Let hardware VSync pace cleanly.
                long iterNs = nowNs - iterStartNs;
                if (!posted && iterNs < 3_000_000L) {
                    LockSupport.parkNanos(2_500_000L);
                }
                nextDeadlineNs = nowNs;
            } else {
                // High-refresh displays (90Hz/120Hz foldables like OPPO Find N):
                // Monotonic deadline pacing prevents 120Hz runaway and keeps exact 59.17~60Hz lockstep!
                nextDeadlineNs += framePeriodNs;
                long remainingNs = nextDeadlineNs - nowNs;
                if (remainingNs > 500_000L) {
                    LockSupport.parkNanos(remainingNs - 400_000L);
                } else if (remainingNs < -framePeriodNs * 3L) {
                    nextDeadlineNs = nowNs;
                }
            }
        }
    }

    private int applyAlpha(int rgb, float alphaFactor) {
        int a = Math.max(25, Math.min(255, Math.round(255f * alphaFactor)));
        return (a << 24) | (rgb & 0x00FFFFFF);
    }

    private void drawScene(Canvas c) {
        int cw = c.getWidth();
        int ch = c.getHeight();
        if (h264ClientMode) {
            // Transparent overlay so GPU-decoded TextureView H.264 video shines directly underneath!
            c.drawColor(Color.TRANSPARENT, PorterDuff.Mode.CLEAR);
        } else {
            c.drawRect(0, 0, cw, ch, bgPaint);
        }

        // Compute display viewport (top half for foldable split-deck, full screen for slab/gamepad)
        float viewTop = 0f;
        float viewBottom = resolvedSplitDeck ? splitY : ch;
        float videoTop = viewTop;
        float videoH = Math.max(viewBottom - videoTop, 1f);

        if (!h264ClientMode && frameBitmap != null && frameW > 0 && frameH > 0) {
            float targetAspect = aspectRatio > 0.3f ? aspectRatio : ((float) frameW / (float) frameH);
            float boxAspect = (float) cw / videoH;
            float drawW, drawH;
            if (boxAspect > targetAspect) {
                drawH = videoH;
                drawW = videoH * targetAspect;
            } else {
                drawW = cw;
                drawH = cw / targetAspect;
            }
            float left = (cw - drawW) * 0.5f;
            float top = videoTop + (videoH - drawH) * 0.5f;
            srcRect.set(0, 0, frameW, frameH);
            dstRect.set(left, top, left + drawW, top + drawH);
            c.drawBitmap(frameBitmap, srcRect, dstRect, bitmapPaint);
        }

        // Tiny unobtrusive corner sync indicator (replaces full-screen Android Toast during auto-resync)
        if (resyncing) {
            resyncSpinDeg = (resyncSpinDeg + 10f) % 360f;
            float badgeR = Math.max(Math.min(cw, ch) * 0.018f, 20f);
            float sx = (frameBitmap != null && dstRect.width() > 60f) ? (dstRect.left + badgeR + 14f) : (badgeR + 18f);
            float sy = resolvedSplitDeck
                    ? (videoTop + badgeR + 12f)
                    : (Math.max(ch * 0.13f, 96f) + badgeR);
            c.drawCircle(sx, sy, badgeR, syncBgPaint);
            float ar = badgeR * 0.56f;
            syncArcRect.set(sx - ar, sy - ar, sx + ar, sy + ar);
            c.drawArc(syncArcRect, resyncSpinDeg, 230f, false, syncArcPaint);
        }

        if (!resolvedShowControls) {
            drawCornerHud(c, cw, ch);
            return;
        }

        // Foldable split-deck lower chassis + hinge divider bar
        if (resolvedSplitDeck) {
            c.drawRect(0, splitY, cw, ch, deckBgPaint);
            c.drawRect(0, splitY, cw, deckBarBottomY, deckBarPaint);
            c.drawLine(0, splitY, cw, splitY, dividerPaint);
            c.drawLine(0, deckBarBottomY, cw, deckBarBottomY, dividerPaint);
            // Recessed stick well for tactile handheld look
            c.drawCircle(stickBaseX, stickBaseY, stickRadius * 1.12f, wellPaint);
        }

        float baseAlpha = resolvedSplitDeck ? 0.96f : (overlayAlpha * 0.72f);
        float activeAlpha = resolvedSplitDeck ? 1.0f : Math.min(1.0f, overlayAlpha + 0.18f);

        // Virtual 8-way joystick
        stickBasePaint.setColor(applyAlpha(0x1E243B, resolvedSplitDeck ? 0.95f : overlayAlpha * 0.55f));
        stickStrokePaint.setColor(applyAlpha(0x7B6CF6, resolvedSplitDeck ? 0.95f : overlayAlpha * 0.85f));
        stickKnobPaint.setColor(applyAlpha(0x9B8BFF, resolvedSplitDeck ? 0.96f : overlayAlpha * 0.90f));
        c.drawCircle(stickBaseX, stickBaseY, stickRadius, stickBasePaint);
        c.drawCircle(stickBaseX, stickBaseY, stickRadius, stickStrokePaint);

        // Direction markers on joystick ring
        stickDirPaint.setTextSize(Math.max(stickRadius * 0.24f, 18f));
        int maskNow = touchInputMask;
        drawDirMarker(c, "▲", stickBaseX, stickBaseY - stickRadius * 0.68f, (maskNow & NativeBridge.BIT_UP) != 0);
        drawDirMarker(c, "▼", stickBaseX, stickBaseY + stickRadius * 0.78f, (maskNow & NativeBridge.BIT_DOWN) != 0);
        drawDirMarker(c, "◀", stickBaseX - stickRadius * 0.72f, stickBaseY + stickRadius * 0.08f, (maskNow & NativeBridge.BIT_LEFT) != 0);
        drawDirMarker(c, "▶", stickBaseX + stickRadius * 0.72f, stickBaseY + stickRadius * 0.08f, (maskNow & NativeBridge.BIT_RIGHT) != 0);

        c.drawCircle(stickKnobX, stickKnobY, stickRadius * 0.40f, stickKnobPaint);

        // In slab landscape mode, draw sleek translucent backdrop behind expanded edge drawers
        if (!resolvedSplitDeck) {
            if (leftDockOpen) {
                float r = leftDrawerBg.height() * 0.5f;
                c.drawRoundRect(leftDrawerBg, r, r, hudCardBgPaint);
                hudBorderPaint.setColor(0x9900CEC9);
                hudBorderPaint.setStrokeWidth(2.4f);
                c.drawRoundRect(leftDrawerBg, r, r, hudBorderPaint);
            }
            if (rightDockOpen) {
                float r = rightDrawerBg.height() * 0.5f;
                c.drawRoundRect(rightDrawerBg, r, r, hudCardBgPaint);
                hudBorderPaint.setColor(0x996C5CE7);
                hudBorderPaint.setStrokeWidth(2.4f);
                c.drawRoundRect(rightDrawerBg, r, r, hudBorderPaint);
            }
        }

        // Action & Deck buttons
        btnStrokePaint.setColor(applyAlpha(0xFFFFFF, resolvedSplitDeck ? 0.55f : overlayAlpha * 0.65f));
        for (int bi = 0; bi < buttons.size(); bi++) {
            if (!isButtonVisibleInCurrentState(bi)) continue;
            TouchButton b = buttons.get(bi);
            boolean isTurboActiveBtn = (b.actionId == 2 && turboEnabled);
            boolean active = b.pressed || isTurboActiveBtn;
            btnFillPaint.setColor(applyAlpha(active ? b.activeColor : b.fillColor, active ? activeAlpha : baseAlpha));

            if (b.isRect) {
                float rad = Math.min(b.rect.height() * 0.30f, 16f);
                c.drawRoundRect(b.rect, rad, rad, btnFillPaint);
                c.drawRoundRect(b.rect, rad, rad, btnStrokePaint);
                btnTextPaint.setTextSize(Math.max(Math.min(b.rect.height() * 0.43f, b.rect.width() * 0.24f), 20f));
                Paint.FontMetrics fm = btnTextPaint.getFontMetrics();
                float ty = b.rect.centerY() - (fm.ascent + fm.descent) * 0.5f;
                c.drawText(b.label, b.rect.centerX(), ty, btnTextPaint);

                // Show turbo badge on shoulder L/R if enabled
                if (turboEnabled && b.bit != 0 && (turboMask & b.bit) != 0) {
                    drawTurboBadge(c, b.rect.right - 14f, b.rect.top + 14f, 15f);
                }
            } else {
                c.drawCircle(b.cx, b.cy, b.r, btnFillPaint);
                c.drawCircle(b.cx, b.cy, b.r, btnStrokePaint);
                btnTextPaint.setTextSize(Math.max(b.r * 0.72f, 26f));
                Paint.FontMetrics fm = btnTextPaint.getFontMetrics();
                float ty = b.cy - (fm.ascent + fm.descent) * 0.5f;
                c.drawText(b.label, b.cx, ty, btnTextPaint);

                // Show glowing ⚡ badge on A/B/C/D buttons that have turbo enabled
                if (turboEnabled && b.bit != 0 && (turboMask & b.bit) != 0) {
                    float br = Math.max(b.r * 0.30f, 14f);
                    drawTurboBadge(c, b.cx + b.r * 0.68f, b.cy - b.r * 0.68f, br);
                }
            }
        }

        // Draw left & right half-hidden floating edge tabs in slab landscape mode
        if (!resolvedSplitDeck) {
            drawEdgeDockHandle(c, leftHandleCx, leftHandleCy, dockHandleR,
                    leftDockOpen ? "‹" : "币", 0xFF00CEC9, leftDockOpen, false);
            drawEdgeDockHandle(c, rightHandleCx, rightHandleCy, dockHandleR,
                    rightDockOpen ? "›" : "☰", 0xFF6C5CE7, rightDockOpen, turboEnabled && !rightDockOpen);
        }

        // Draw compact corner status pill (or expanded translucent detail card) cleanly on top
        drawCornerHud(c, cw, ch);
    }

    private boolean isButtonVisibleInCurrentState(int idx) {
        if (resolvedSplitDeck) return true;
        if (idx == 6 || idx == 7) return leftDockOpen;
        if (idx == 8 || idx == 9 || idx == 10) return rightDockOpen;
        return true;
    }

    private void drawEdgeDockHandle(Canvas c, float cx, float cy, float r,
                                    String glyph, int accentColor, boolean open, boolean showTurboDot) {
        // Half-hidden frosted floating pill tucked into screen edge (subtle when idle, crisp when expanded)
        float alpha = open ? 0.92f : Math.max(0.45f, overlayAlpha * 0.68f);
        btnFillPaint.setColor(applyAlpha(open ? accentColor : 0x1A2036, alpha));
        c.drawCircle(cx, cy, r, btnFillPaint);
        hudBorderPaint.setColor(applyAlpha(open ? 0xFFFFFF : accentColor, open ? 0.85f : 0.78f));
        hudBorderPaint.setStrokeWidth(2.8f);
        c.drawCircle(cx, cy, r, hudBorderPaint);

        btnTextPaint.setTextSize(Math.max(r * 0.72f, 22f));
        Paint.FontMetrics fm = btnTextPaint.getFontMetrics();
        float ty = cy - (fm.ascent + fm.descent) * 0.5f;
        // Nudge glyph slightly inward so it sits cleanly inside the visible half of the edge circle
        float offsetX = (cx < getWidth() * 0.5f) ? (r * 0.24f) : (-r * 0.24f);
        c.drawText(glyph, cx + offsetX, ty, btnTextPaint);

        if (showTurboDot) {
            drawTurboBadge(c, cx - r * 0.55f, cy - r * 0.55f, Math.max(r * 0.26f, 11f));
        }
    }

    private void drawCornerHud(Canvas c, int cw, int ch) {
        // On slab landscape screens, keep the playfield 100% uncluttered (telemetry lives inside ☰ menu)
        if (!resolvedSplitDeck) {
            hudHitRect.setEmpty();
            return;
        }
        String shortLabel = hudShortText;
        String detail = hudDetailText;
        if ((shortLabel == null || shortLabel.isEmpty()) && (detail == null || detail.isEmpty())) {
            hudHitRect.setEmpty();
            return;
        }
        if (shortLabel == null || shortLabel.isEmpty()) shortLabel = "1P";

        // Status indicator dot color: green (<30ms / host), amber (<80ms), rose (>=80ms)
        int dotColor = 0xFF2ED573;
        if (hudIsClient) {
            if (hudPingMs >= 80) dotColor = 0xFFFF6B81;
            else if (hudPingMs >= 30) dotColor = 0xFFFFC048;
        }
        hudDotPaint.setColor(dotColor);

        // Anchor completely off the game video:
        // - Slab landscape: tucked in left black margin right below E/L button
        // - Foldable split / gamepad fullscreen: top-left corner of upper screen
        float anchorX;
        float anchorY;
        if (!resolvedSplitDeck && resolvedShowControls && buttons.size() > 4 && buttons.get(4).rect.bottom > 10f) {
            anchorX = buttons.get(4).rect.left;
            anchorY = buttons.get(4).rect.bottom + Math.max(ch * 0.016f, 12f);
        } else {
            anchorX = Math.max(cw * 0.014f, 14f);
            anchorY = Math.max(ch * 0.010f, 12f);
        }

        if (!hudExpanded) {
            float textSize = resolvedSplitDeck ? Math.max(ch * 0.016f, 22f) : Math.max(ch * 0.024f, 22f);
            hudTextPaint.setTextSize(textSize);
            float dotR = Math.max(textSize * 0.24f, 5.5f);
            float padX = Math.max(textSize * 0.55f, 12f);
            float gap = Math.max(textSize * 0.35f, 8f);
            float tw = hudTextPaint.measureText(shortLabel);
            float pillW = padX + dotR * 2f + gap + tw + padX;
            float pillH = Math.max(textSize * 1.72f, 38f);
            float rad = pillH * 0.5f;

            hudHitRect.set(anchorX, anchorY, anchorX + pillW, anchorY + pillH);
            c.drawRoundRect(hudHitRect, rad, rad, hudBgPaint);
            hudBorderPaint.setColor(0x55FFFFFF);
            hudBorderPaint.setStrokeWidth(2f);
            c.drawRoundRect(hudHitRect, rad, rad, hudBorderPaint);

            float dotCx = anchorX + padX + dotR;
            float cy = anchorY + pillH * 0.5f;
            c.drawCircle(dotCx, cy, dotR, hudDotPaint);

            Paint.FontMetrics fm = hudTextPaint.getFontMetrics();
            float ty = cy - (fm.ascent + fm.descent) * 0.5f;
            c.drawText(shortLabel, dotCx + dotR + gap, ty, hudTextPaint);
        } else {
            // Expanded translucent rounded card with full session details
            float titleSize = resolvedSplitDeck ? Math.max(ch * 0.017f, 24f) : Math.max(ch * 0.026f, 24f);
            float bodySize = titleSize * 0.88f;
            float hintSize = titleSize * 0.76f;
            float padX = Math.max(titleSize * 0.75f, 18f);
            float padY = Math.max(titleSize * 0.60f, 14f);
            float maxCardW = Math.min(cw - anchorX - 20f, cw * 0.72f);
            if (maxCardW < 260f) maxCardW = Math.min(cw - 24f, 420f);

            String[] rawLines = (detail != null && !detail.isEmpty() ? detail : shortLabel).split("\n");
            List<String> lines = new ArrayList<>();
            for (String ln : rawLines) {
                if (ln != null && !ln.trim().isEmpty()) lines.add(ln.trim());
            }
            lines.add("真实渲染: " + renderFps + " FPS  (" + Math.round(queryDisplayRefreshHz()) + "Hz 屏)");
            lines.add("点击此处收回");

            float maxTextW = maxCardW - padX * 2f;
            float contentW = 0f;
            List<String> fitted = new ArrayList<>();
            for (int i = 0; i < lines.size(); i++) {
                Paint p = (i == 0) ? hudTextPaint : hudSubTextPaint;
                float sz = (i == 0) ? titleSize : (i == lines.size() - 1 ? hintSize : bodySize);
                p.setTextSize(sz);
                String s = lines.get(i);
                float w = p.measureText(s);
                if (w > maxTextW) {
                    int cut = p.breakText(s, true, Math.max(40f, maxTextW - p.measureText("…")), null);
                    if (cut > 2 && cut < s.length()) {
                        s = s.substring(0, cut) + "…";
                        w = p.measureText(s);
                    }
                }
                if (i == 0) w += titleSize * 0.9f; // room for status dot
                if (w > contentW) contentW = w;
                fitted.add(s);
            }

            float lineStep = bodySize * 1.42f;
            float cardW = Math.min(maxCardW, Math.max(contentW + padX * 2f, 220f));
            float cardH = padY * 2f + titleSize * 1.35f + Math.max(0, fitted.size() - 1) * lineStep;
            float left = Math.min(anchorX, Math.max(12f, cw - cardW - 12f));
            float top = Math.min(anchorY, Math.max(12f, (resolvedSplitDeck ? splitY : ch) - cardH - 12f));

            hudHitRect.set(left, top, left + cardW, top + cardH);
            c.drawRoundRect(hudHitRect, 18f, 18f, hudCardBgPaint);
            hudBorderPaint.setColor(0xAA6C5CE7);
            hudBorderPaint.setStrokeWidth(2.8f);
            c.drawRoundRect(hudHitRect, 18f, 18f, hudBorderPaint);

            float y = top + padY + titleSize;
            for (int i = 0; i < fitted.size(); i++) {
                String s = fitted.get(i);
                if (i == 0) {
                    float dotR = Math.max(titleSize * 0.25f, 6f);
                    c.drawCircle(left + padX + dotR, y - titleSize * 0.32f, dotR, hudDotPaint);
                    hudTextPaint.setTextSize(titleSize);
                    hudTextPaint.setColor(dotColor);
                    c.drawText(s, left + padX + dotR * 2f + 10f, y, hudTextPaint);
                    hudTextPaint.setColor(0xFFE9EEFF);
                    y += titleSize * 0.35f + lineStep;
                } else if (i == fitted.size() - 1) {
                    hudSubTextPaint.setTextSize(hintSize);
                    hudSubTextPaint.setColor(0xFF8B97B8);
                    c.drawText(s, left + padX, y, hudSubTextPaint);
                    hudSubTextPaint.setColor(0xFFD5DFF5);
                } else {
                    hudSubTextPaint.setTextSize(bodySize);
                    hudSubTextPaint.setColor(0xFFD5DFF5);
                    c.drawText(s, left + padX, y, hudSubTextPaint);
                    y += lineStep;
                }
            }
        }
    }

    private void drawDirMarker(Canvas c, String glyph, float x, float y, boolean lit) {
        stickDirPaint.setColor(lit ? 0xFF00CEC9 : 0x889AA3C2);
        c.drawText(glyph, x, y, stickDirPaint);
    }

    private void drawTurboBadge(Canvas c, float cx, float cy, float r) {
        c.drawCircle(cx, cy, r, badgeBgPaint);
        badgeTextPaint.setTextSize(r * 1.35f);
        Paint.FontMetrics fm = badgeTextPaint.getFontMetrics();
        float ty = cy - (fm.ascent + fm.descent) * 0.5f;
        c.drawText("⚡", cx, ty, badgeTextPaint);
    }

    @Override
    public boolean onTouchEvent(MotionEvent event) {
        int action = event.getActionMasked();
        int idx = event.getActionIndex();
        int pid = event.getPointerId(idx);

        // Tap on corner status pill / expanded card toggles expand/collapse cleanly (works in all layouts)
        if ((action == MotionEvent.ACTION_DOWN || action == MotionEvent.ACTION_POINTER_DOWN) && !hudHitRect.isEmpty()) {
            float tx = event.getX(idx);
            float ty = event.getY(idx);
            float pad = 14f;
            if (tx >= hudHitRect.left - pad && tx <= hudHitRect.right + pad
                    && ty >= hudHitRect.top - pad && ty <= hudHitRect.bottom + pad) {
                hudExpanded = !hudExpanded;
                uiDirty = true;
                return true;
            }
        }

        uiDirty = true;

        if (!resolvedShowControls) return super.onTouchEvent(event);

        switch (action) {
            case MotionEvent.ACTION_DOWN:
            case MotionEvent.ACTION_POINTER_DOWN: {
                float x = event.getX(idx);
                float y = event.getY(idx);

                // In slab landscape mode, tapping left/right half-hidden edge tabs toggles their drawers
                if (!resolvedSplitDeck) {
                    if (leftHandleHit.contains(x, y)) {
                        leftDockOpen = !leftDockOpen;
                        leftDockTouchMs = System.currentTimeMillis();
                        uiDirty = true;
                        return true;
                    }
                    if (rightHandleHit.contains(x, y)) {
                        rightDockOpen = !rightDockOpen;
                        rightDockTouchMs = System.currentTimeMillis();
                        uiDirty = true;
                        return true;
                    }
                }

                // First check UI action buttons (Menu / Turbo / Layout)
                int uiActionIdx = findUiActionButtonAt(x, y);
                if (uiActionIdx >= 0) {
                    TouchButton b = buttons.get(uiActionIdx);
                    if (b.actionId == 1) {
                        rightDockOpen = false;
                        if (callback != null) post(callback::onOpenMenu);
                    } else if (b.actionId == 2) {
                        rightDockTouchMs = System.currentTimeMillis();
                        if (callback != null) post(callback::onToggleTurboQuick);
                    } else if (b.actionId == 3) {
                        rightDockOpen = false;
                        if (callback != null) post(callback::onCycleLayoutQuick);
                    }
                    return true;
                }

                float major = event.getTouchMajor(idx);
                int hitBits = computeHitButtonIndicesMask(x, y, major);
                if (hitBits != 0) {
                    if (!resolvedSplitDeck && ((hitBits & ((1 << 6) | (1 << 7))) != 0)) {
                        leftDockTouchMs = System.currentTimeMillis();
                    }
                    pointerToBtnBits.put(pid, hitBits);
                } else if (stickPointerId == -1 && x < stickTouchZoneMaxX && y > stickTouchZoneMinY) {
                    stickPointerId = pid;
                    updateStick(x, y);
                } else {
                    // Track non-stick pointer even if starting slightly beside a button, so rolling onto A/B engages seamlessly
                    pointerToBtnBits.put(pid, 0);
                }
                rebuildTouchMask();
                return true;
            }
            case MotionEvent.ACTION_MOVE: {
                int count = event.getPointerCount();
                for (int i = 0; i < count; i++) {
                    int p = event.getPointerId(i);
                    float x = event.getX(i);
                    float y = event.getY(i);
                    if (p == stickPointerId) {
                        updateStick(x, y);
                    } else {
                        // Never permanently drop a held finger during thumb-roll; continuously resolve all buttons under it!
                        int hitBits = computeHitButtonIndicesMask(x, y, event.getTouchMajor(i));
                        pointerToBtnBits.put(p, hitBits);
                    }
                }
                rebuildTouchMask();
                return true;
            }
            case MotionEvent.ACTION_UP:
            case MotionEvent.ACTION_POINTER_UP:
            case MotionEvent.ACTION_CANCEL: {
                if (action == MotionEvent.ACTION_CANCEL) {
                    stickPointerId = -1;
                    stickKnobX = stickBaseX;
                    stickKnobY = stickBaseY;
                    pointerToBtnBits.clear();
                } else {
                    if (pid == stickPointerId) {
                        stickPointerId = -1;
                        stickKnobX = stickBaseX;
                        stickKnobY = stickBaseY;
                    }
                    pointerToBtnBits.delete(pid);
                }
                rebuildTouchMask();
                return true;
            }
        }
        return true;
    }

    private int findUiActionButtonAt(float x, float y) {
        for (int i = 0; i < buttons.size(); i++) {
            if (!isButtonVisibleInCurrentState(i)) continue;
            TouchButton b = buttons.get(i);
            if (b.actionId != 0 && b.hit(x, y)) return i;
        }
        return -1;
    }

    /**
     * Resolves ALL gameplay buttons touched or bridged by a single finger/thumb press.
     * Supports flat-thumb / fat-finger simultaneous combos (A+B, C+D, A+C, B+D) as well as multi-finger presses!
     */
    private int computeHitButtonIndicesMask(float x, float y, float touchMajor) {
        int mask = 0;
        for (int i = 0; i < buttons.size(); i++) {
            if (!isButtonVisibleInCurrentState(i)) continue;
            TouchButton b = buttons.get(i);
            if (b.actionId != 0) continue;
            if (b.isRect) {
                if (b.hit(x, y)) {
                    mask |= (1 << i);
                }
            } else {
                // Include real thumb contact radius (capped cleanly) so pressing flat across A+B activates both
                float padR = Math.min(b.r * 0.55f, Math.max(touchMajor * 0.42f, 0f));
                float dx = x - b.cx;
                float dy = y - b.cy;
                float hr = b.r * 1.24f + padR;
                if (dx * dx + dy * dy <= hr * hr) {
                    mask |= (1 << i);
                }
            }
        }

        // Explicit arcade thumb-bridge corridor for adjacent face pairs: A+B (0,1), C+D (2,3), A+C (0,2), B+D (1,3)
        if (buttons.size() >= 4) {
            final int[][] pairs = {{0, 1}, {2, 3}, {0, 2}, {1, 3}};
            for (int[] pair : pairs) {
                TouchButton b1 = buttons.get(pair[0]);
                TouchButton b2 = buttons.get(pair[1]);
                if (isPointInBridge(x, y, b1, b2)) {
                    mask |= (1 << pair[0]) | (1 << pair[1]);
                }
            }
        }
        return mask;
    }

    private static boolean isPointInBridge(float px, float py, TouchButton b1, TouchButton b2) {
        float vx = b2.cx - b1.cx;
        float vy = b2.cy - b1.cy;
        float lenSq = vx * vx + vy * vy;
        if (lenSq < 1f) return false;
        float t = ((px - b1.cx) * vx + (py - b1.cy) * vy) / lenSq;
        // Middle 56% corridor between the two button centers = intentional thumb straddle (e.g. A+B special!)
        if (t < 0.22f || t > 0.78f) return false;
        float projX = b1.cx + t * vx;
        float projY = b1.cy + t * vy;
        float distSq = (px - projX) * (px - projX) + (py - projY) * (py - projY);
        float maxPerp = Math.max(b1.r, b2.r) * 0.92f;
        return distSq <= maxPerp * maxPerp;
    }

    private void updateStick(float x, float y) {
        float dx = x - stickBaseX;
        float dy = y - stickBaseY;
        float dist = (float) Math.hypot(dx, dy);
        float maxDist = stickRadius * 0.85f;
        if (dist > maxDist && dist > 0.001f) {
            dx = dx / dist * maxDist;
            dy = dy / dist * maxDist;
        }
        stickKnobX = stickBaseX + dx;
        stickKnobY = stickBaseY + dy;
    }

    private void rebuildTouchMask() {
        for (TouchButton b : buttons) b.pressed = false;
        int combinedBtnBits = 0;
        for (int i = 0; i < pointerToBtnBits.size(); i++) {
            combinedBtnBits |= pointerToBtnBits.valueAt(i);
        }
        int mask = 0;
        for (int i = 0; i < buttons.size(); i++) {
            if ((combinedBtnBits & (1 << i)) != 0) {
                TouchButton b = buttons.get(i);
                b.pressed = true;
                mask |= b.bit;
            }
        }
        if (stickPointerId != -1) {
            float dx = stickKnobX - stickBaseX;
            float dy = stickKnobY - stickBaseY;
            // Schmitt-trigger hysteresis prevents 1-pixel thumb jitter near deadzone from
            // causing spurious double-taps in character select / menus.
            float enterDead = stickRadius * 0.24f;
            float exitDead = stickRadius * 0.16f;
            int dir = 0;
            boolean wasLeft = (stickDirMask & NativeBridge.BIT_LEFT) != 0;
            boolean wasRight = (stickDirMask & NativeBridge.BIT_RIGHT) != 0;
            boolean wasUp = (stickDirMask & NativeBridge.BIT_UP) != 0;
            boolean wasDown = (stickDirMask & NativeBridge.BIT_DOWN) != 0;
            if (dx < -(wasLeft ? exitDead : enterDead)) dir |= NativeBridge.BIT_LEFT;
            if (dx > (wasRight ? exitDead : enterDead)) dir |= NativeBridge.BIT_RIGHT;
            if (dy < -(wasUp ? exitDead : enterDead)) dir |= NativeBridge.BIT_UP;
            if (dy > (wasDown ? exitDead : enterDead)) dir |= NativeBridge.BIT_DOWN;
            stickDirMask = dir;
            mask |= dir;
        } else {
            stickDirMask = 0;
        }
        touchInputMask = mask;
    }

    private int mapKeyCode(int keyCode) {
        switch (keyCode) {
            case KeyEvent.KEYCODE_DPAD_UP:
            case KeyEvent.KEYCODE_W: return NativeBridge.BIT_UP;
            case KeyEvent.KEYCODE_DPAD_DOWN:
            case KeyEvent.KEYCODE_S: return NativeBridge.BIT_DOWN;
            case KeyEvent.KEYCODE_DPAD_LEFT:
            case KeyEvent.KEYCODE_A: return NativeBridge.BIT_LEFT;
            case KeyEvent.KEYCODE_DPAD_RIGHT:
            case KeyEvent.KEYCODE_D: return NativeBridge.BIT_RIGHT;
            case KeyEvent.KEYCODE_BUTTON_A:
            case KeyEvent.KEYCODE_J: return NativeBridge.BIT_B;
            case KeyEvent.KEYCODE_BUTTON_B:
            case KeyEvent.KEYCODE_K: return NativeBridge.BIT_A;
            case KeyEvent.KEYCODE_BUTTON_X:
            case KeyEvent.KEYCODE_U: return NativeBridge.BIT_Y;
            case KeyEvent.KEYCODE_BUTTON_Y:
            case KeyEvent.KEYCODE_I: return NativeBridge.BIT_X;
            case KeyEvent.KEYCODE_BUTTON_L1:
            case KeyEvent.KEYCODE_O: return NativeBridge.BIT_L;
            case KeyEvent.KEYCODE_BUTTON_R1:
            case KeyEvent.KEYCODE_L: return NativeBridge.BIT_R;
            case KeyEvent.KEYCODE_BUTTON_SELECT:
            case KeyEvent.KEYCODE_1: return NativeBridge.BIT_SELECT;
            case KeyEvent.KEYCODE_BUTTON_START:
            case KeyEvent.KEYCODE_2: return NativeBridge.BIT_START;
            default: return 0;
        }
    }

    @Override
    public boolean onKeyDown(int keyCode, KeyEvent event) {
        int bit = mapKeyCode(keyCode);
        if (bit != 0) {
            hwKeyMask |= bit;
            return true;
        }
        return super.onKeyDown(keyCode, event);
    }

    @Override
    public boolean onKeyUp(int keyCode, KeyEvent event) {
        int bit = mapKeyCode(keyCode);
        if (bit != 0) {
            hwKeyMask &= ~bit;
            return true;
        }
        return super.onKeyUp(keyCode, event);
    }

    @Override
    public boolean onGenericMotionEvent(MotionEvent event) {
        if ((event.getSource() & InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
                && event.getAction() == MotionEvent.ACTION_MOVE) {
            float x = event.getAxisValue(MotionEvent.AXIS_X);
            float y = event.getAxisValue(MotionEvent.AXIS_Y);
            float hx = event.getAxisValue(MotionEvent.AXIS_HAT_X);
            float hy = event.getAxisValue(MotionEvent.AXIS_HAT_Y);
            int m = 0;
            if (x < -0.35f || hx < -0.5f) m |= NativeBridge.BIT_LEFT;
            if (x > 0.35f  || hx > 0.5f)  m |= NativeBridge.BIT_RIGHT;
            if (y < -0.35f || hy < -0.5f) m |= NativeBridge.BIT_UP;
            if (y > 0.35f  || hy > 0.5f)  m |= NativeBridge.BIT_DOWN;
            hwAxisMask = m;
            return true;
        }
        return super.onGenericMotionEvent(event);
    }
}
