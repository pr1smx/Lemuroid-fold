package com.lanretro.app;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.res.Configuration;
import android.net.wifi.p2p.WifiP2pDevice;
import android.database.Cursor;
import android.graphics.Color;
import android.graphics.SurfaceTexture;
import android.graphics.Typeface;
import android.graphics.drawable.GradientDrawable;
import android.view.TextureView;
import android.media.AudioAttributes;
import android.media.AudioFormat;
import android.media.AudioTrack;
import android.net.Uri;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.os.Handler;
import android.os.Looper;
import android.provider.DocumentsContract;
import android.provider.OpenableColumns;
import android.provider.Settings;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.DisplayMetrics;
import android.view.Display;
import android.view.Gravity;
import android.view.Surface;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.SeekBar;
import android.widget.TextView;
import android.widget.Toast;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.BufferedReader;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.net.HttpURLConnection;
import java.net.URL;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

public class MainActivity extends Activity implements GameView.HostCallback {

    private static final int REQ_IMPORT_ROM_FILES   = 1001;
    private static final int REQ_IMPORT_ROM_FOLDER  = 1002;
    private static final int REQ_IMPORT_BIOS_FILES  = 1003;
    private static final int REQ_IMPORT_BIOS_FOLDER = 1004;
    private static final int REQ_BIND_ROM_FOLDER    = 1005;
    private static final int REQ_ALL_FILES_PERM     = 1006;
    private static final int REQ_WIFI_DIRECT_PERM   = 1007;
    private static final String PREFS_NAME = "lanretro_prefs";
    private static final String GITHUB_REPO = "pr1smx/Lemuroid-fold";
    private static final String GITHUB_RELEASES_API = "https://api.github.com/repos/" + GITHUB_REPO + "/releases/latest";
    private static final String GITHUB_RELEASES_WEB = "https://github.com/" + GITHUB_REPO + "/releases";
    private boolean pendingBindAfterPerm = false;
    private int pendingDirectAction = 0; // 1 = create host group, 2 = discover peers
    private WifiDirectHelper wifiDirect;
    private AlertDialog directPeersDialog;
    private LinearLayout directPeersListBox;
    private TextView tvDirectPeersHint;
    private File pendingInstallApk = null;
    private String updateStatusSummary = "点击检查 GitHub Release 最新版本";

    // Color palette (Cyberpunk dark arcade)
    private static final int BG_MAIN     = 0xFF0F111A;
    private static final int BG_CARD     = 0xFF1A1E2E;
    private static final int BG_INPUT    = 0xFF131726;
    private static final int ACCENT      = 0xFF6C5CE7;
    private static final int ACCENT_CYAN = 0xFF00CEC9;
    private static final int ACCENT_WARN = 0xFFFD9644;
    private static final int ACCENT_RED  = 0xFFE84393;
    private static final int TEXT_MAIN   = 0xFFF1F4FF;
    private static final int TEXT_SUB    = 0xFF9AA3C2;

    private WifiManager.MulticastLock multicastLock;
    private WifiManager.WifiLock wifiLock;
    private SharedPreferences prefs;
    private final Handler uiHandler = new Handler(Looper.getMainLooper());

    // Root views
    private FrameLayout rootContainer;
    private LinearLayout lobbyRoot;
    private LinearLayout connectingRoot;
    private FrameLayout playingContainer;
    private TextureView h264VideoView;
    private Surface h264Surface;
    private GameView gameView;

    // Lobby UI components
    private TextView tvHeaderIp;
    private TextView tvTabLan, tvTabGames, tvTabSettings;
    private ScrollView contentScroll;
    private LinearLayout contentHost;

    // Connecting UI components
    private TextView tvConnRoom, tvConnStatus, tvConnDetail;
    private ProgressBar pbConn;

    // State
    private int currentTab = 0; // 0=LAN, 1=Games, 2=Settings
    private static final String CAT_ALL = "全部";
    private static final String CAT_FAV = "__FAV__";
    private static final String CAT_RECENT = "__RECENT__";
    private String selectedGameCategory = CAT_ALL;
    private String searchQuery = "";
    private String currentMode = "lobby";
    private String lastLobbySignature = "";
    private JSONObject lastStatus = new JSONObject();
    private final java.util.HashMap<String, String> gameCoreOverrides = new java.util.HashMap<>();

    // Persisted Layout & Desktop-Parity Turbo preferences
    private int layoutMode = GameView.LAYOUT_AUTO;
    private float splitRatio = 0.50f;
    private float overlayAlpha = 0.78f;
    private boolean lockOrientation = false;
    // Always store a CONCRETE ActivityInfo orientation (LANDSCAPE / REVERSE_LANDSCAPE / PORTRAIT / REVERSE_PORTRAIT),
    // NEVER SCREEN_ORIENTATION_LOCKED, because Android re-evaluates LOCKED against the Portrait Home Launcher on resume!
    private int lockedOrientationValue = ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE;

    private boolean turboEnabled = false;
    private int turboMask = 0; // Let user explicitly choose A / B / C / D or any combo
    private boolean turboAutoPlatform = true;
    private int turboCustomMs = 100;
    private String lastPlayingCoreId = "";

    // Audio thread
    private volatile boolean audioRunning = false;
    private volatile boolean isPlayingScreen = false;
    private Thread audioThread;

    // File paths
    private File runtimeDir;

    private final Runnable pollTask = new Runnable() {
        @Override
        public void run() {
            pollEngineStatus();
            uiHandler.postDelayed(this, "connecting".equals(currentMode) ? 180 : 350);
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);

        prefs = getSharedPreferences(PREFS_NAME, MODE_PRIVATE);
        loadPrefs();

        // Acquire Wi-Fi multicast lock + low-latency Wi-Fi lock (prevents MIUI/HyperOS/One UI
        // DTIM Wi-Fi power-save batching that causes 40-80ms client netplay stutter!)
        try {
            WifiManager wm = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
            if (wm != null) {
                multicastLock = wm.createMulticastLock("LanRetroDiscovery");
                multicastLock.setReferenceCounted(true);
                multicastLock.acquire();

                int lockMode = (Build.VERSION.SDK_INT >= 29)
                        ? WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                        : WifiManager.WIFI_MODE_FULL_HIGH_PERF;
                wifiLock = wm.createWifiLock(lockMode, "LanRetroNetplayLowLatency");
                wifiLock.setReferenceCounted(false);
                wifiLock.acquire();
            }
        } catch (Throwable ignored) {
        }

        File baseExt = getExternalFilesDir(null);
        if (baseExt == null) baseExt = getFilesDir();
        runtimeDir = new File(baseExt, "runtime");
        ensurePpssppAssetsExtracted();
        String nativeLibDir = getApplicationInfo().nativeLibraryDir;
        String defaultNick = Build.MODEL != null && !Build.MODEL.trim().isEmpty()
                ? Build.MODEL.trim()
                : "Android玩家";

        NativeBridge.nativeInit(nativeLibDir, runtimeDir.getAbsolutePath(), defaultNick);
        NativeBridge.nativeSetH264Capable(H264HardwareCodec.isHardwareSupported());
        NativeBridge.nativeTriggerScan();

        initWifiDirect();
        buildUi();
        applyControlPrefsToView();
        if (lockOrientation) {
            setRequestedOrientation(lockedOrientationValue);
        }
        startAudioThread();
        uiHandler.post(pollTask);
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (lockOrientation) {
            // Re-assert exact concrete orientation when returning from Portrait Home Launcher
            // so neither Samsung OneUI nor OPPO ColorOS hijacks the screen back to Portrait!
            setRequestedOrientation(lockedOrientationValue);
        } else if ("playing".equals(currentMode)) {
            applyPlayingOrientation();
        }
        if ("playing".equals(currentMode)) {
            applyImmersiveFullscreen(true);
            applyControlPrefsToView();
        }
        if (pendingInstallApk != null && pendingInstallApk.exists()) {
            if (Build.VERSION.SDK_INT < 26 || getPackageManager().canRequestPackageInstalls()) {
                File apk = pendingInstallApk;
                pendingInstallApk = null;
                launchApkInstaller(apk);
            }
        }
        if (wifiDirect != null) {
            wifiDirect.refreshState();
        }
    }

    @Override
    public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            if (lockOrientation) {
                setRequestedOrientation(lockedOrientationValue);
            }
            if ("playing".equals(currentMode)) {
                applyImmersiveFullscreen(true);
            }
        }
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        if (lockOrientation) {
            setRequestedOrientation(lockedOrientationValue);
        }
        if ("playing".equals(currentMode)) {
            if (!lockOrientation) {
                applyPlayingOrientation();
            }
            applyControlPrefsToView();
        }
    }

    private void loadPrefs() {
        layoutMode = prefs.getInt("layout_mode", GameView.LAYOUT_AUTO);
        splitRatio = prefs.getFloat("split_ratio", 0.50f);
        overlayAlpha = prefs.getFloat("overlay_alpha", 0.78f);
        lockOrientation = prefs.getBoolean("lock_orientation", false);
        int savedOri = prefs.getInt("locked_orientation_value", ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE);
        // Migrate away from SCREEN_ORIENTATION_LOCKED (14) if saved by an earlier build
        if (savedOri != ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
                && savedOri != ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
                && savedOri != ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
                && savedOri != ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT) {
            savedOri = ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE;
        }
        lockedOrientationValue = savedOri;
        turboEnabled = prefs.getBoolean("turbo_enabled", false);
        turboMask = prefs.getInt("turbo_mask", 0);
        turboAutoPlatform = prefs.getBoolean("turbo_auto_platform", true);
        turboCustomMs = prefs.getInt("turbo_custom_ms", 100);
    }

    private void savePrefs() {
        prefs.edit()
                .putInt("layout_mode", layoutMode)
                .putFloat("split_ratio", splitRatio)
                .putFloat("overlay_alpha", overlayAlpha)
                .putBoolean("lock_orientation", lockOrientation)
                .putInt("locked_orientation_value", lockedOrientationValue)
                .putBoolean("turbo_enabled", turboEnabled)
                .putInt("turbo_mask", turboMask)
                .putBoolean("turbo_auto_platform", turboAutoPlatform)
                .putInt("turbo_custom_ms", turboCustomMs)
                .apply();
    }

    // Mirrors desktop src/input/keymap.rs::recommended_turbo_interval_ms
    private int recommendedTurboMs(String coreId) {
        if (coreId == null) return 100;
        switch (coreId) {
            case "fceumm":
            case "nestopia":
                return 67;
            case "pcsx_rearmed":
            case "mednafen_psx":
            case "melonds":
                return 133;
            default:
                return 100;
        }
    }

    private String recommendedTurboLabel(String coreId) {
        if (coreId == null || coreId.isEmpty()) return "通用默认节奏 (100ms · 约10次/秒)";
        switch (coreId) {
            case "fceumm":
            case "nestopia":
                return "FC/红白机高速 (67ms · 约15次/秒)";
            case "fbneo":
            case "fbalpha2012":
            case "mame2003_plus":
            case "mame2010":
                return "街机黄金节奏 (100ms · 约10次/秒，防吞键)";
            case "pcsx_rearmed":
            case "mednafen_psx":
            case "melonds":
                return "PS1/NDS 稳健节奏 (133ms · 约7.5次/秒)";
            default:
                return "16位主机/掌机标准 (100ms · 约10次/秒)";
        }
    }

    private int effectiveTurboMs() {
        String coreId = lastStatus.optString("core_id", "");
        if (turboAutoPlatform) {
            return recommendedTurboMs(coreId);
        }
        return Math.max(33, Math.min(350, turboCustomMs));
    }

    private String layoutModeName(int mode) {
        switch (mode) {
            case GameView.LAYOUT_FOLD_SPLIT:   return "折叠分屏 (上画面+下手柄)";
            case GameView.LAYOUT_SLAB_OVERLAY: return "直板横屏 (全屏悬浮按键)";
            case GameView.LAYOUT_GAMEPAD_ONLY: return "纯净全屏 (外接手柄模式)";
            default:                           return "自动识别 (折屏分屏 / 直板横屏)";
        }
    }

    private String describeTurboSummary() {
        if (!turboEnabled) return "未开启";
        StringBuilder sb = new StringBuilder();
        if ((turboMask & NativeBridge.BIT_B) != 0) sb.append("A ");
        if ((turboMask & NativeBridge.BIT_A) != 0) sb.append("B ");
        if ((turboMask & NativeBridge.BIT_Y) != 0) sb.append("C ");
        if ((turboMask & NativeBridge.BIT_X) != 0) sb.append("D ");
        if ((turboMask & NativeBridge.BIT_L) != 0) sb.append("E/L ");
        if ((turboMask & NativeBridge.BIT_R) != 0) sb.append("F/R ");
        String keys = sb.length() > 0 ? sb.toString().trim() : "未勾选按键";
        int ms = effectiveTurboMs();
        return "开 [" + keys + "] · " + ms + "ms" + (turboAutoPlatform ? " (平台自动)" : " (自定义)");
    }

    private boolean isCurrentlySquareOrFoldable() {
        DisplayMetrics dm = getResources().getDisplayMetrics();
        return GameView.isSquareOrFoldableDisplay(dm.widthPixels, dm.heightPixels);
    }

    private void applyControlPrefsToView() {
        if (gameView == null) return;
        gameView.setLayoutConfig(layoutMode, splitRatio, overlayAlpha);
        gameView.setTurboConfig(turboEnabled, turboMask, effectiveTurboMs());
    }

    private String orientationName(int ori) {
        switch (ori) {
            case ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE:         return "横屏（正向）";
            case ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE: return "横屏（反向）";
            case ActivityInfo.SCREEN_ORIENTATION_PORTRAIT:          return "竖屏（正向）";
            case ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT:  return "竖屏（倒置）";
            default:                                                return "当前方向";
        }
    }

    private int captureCurrentScreenOrientation() {
        int rot = Surface.ROTATION_0;
        try {
            if (Build.VERSION.SDK_INT >= 30 && getDisplay() != null) {
                rot = getDisplay().getRotation();
            } else {
                @SuppressWarnings("deprecation")
                Display d = getWindowManager().getDefaultDisplay();
                if (d != null) rot = d.getRotation();
            }
        } catch (Throwable ignored) {
        }
        DisplayMetrics dm = getResources().getDisplayMetrics();
        boolean isWide = dm.widthPixels >= dm.heightPixels;
        if (isWide) {
            // Portrait-natural phone: ROTATION_90 = LANDSCAPE, ROTATION_270 = REVERSE_LANDSCAPE
            // Landscape-natural foldable (e.g. OPPO Find N 1920x1792): ROTATION_0 = LANDSCAPE, ROTATION_180 = REVERSE_LANDSCAPE
            return (rot == Surface.ROTATION_180 || rot == Surface.ROTATION_270)
                    ? ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE
                    : ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE;
        } else {
            // Portrait-natural phone: ROTATION_0 = PORTRAIT, ROTATION_180 = REVERSE_PORTRAIT
            // Landscape-natural foldable (e.g. OPPO Find N 1920x1792): ROTATION_270 = PORTRAIT, ROTATION_90 = REVERSE_PORTRAIT!
            return (rot == Surface.ROTATION_180 || rot == Surface.ROTATION_90)
                    ? ActivityInfo.SCREEN_ORIENTATION_REVERSE_PORTRAIT
                    : ActivityInfo.SCREEN_ORIENTATION_PORTRAIT;
        }
    }

    private void setOrientationLockEnabled(boolean enable) {
        if (enable) {
            setOrientationLockConcrete(true, captureCurrentScreenOrientation());
        } else {
            setOrientationLockConcrete(false, ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE);
        }
    }

    private void setOrientationLockConcrete(boolean enable, int concreteOri) {
        lockOrientation = enable;
        if (enable) {
            lockedOrientationValue = concreteOri;
            savePrefs();
            // Always pass a CONCRETE constant (LANDSCAPE / REVERSE_LANDSCAPE / PORTRAIT),
            // NEVER SCREEN_ORIENTATION_LOCKED — survives Home-and-return & ignores system rotation!
            setRequestedOrientation(lockedOrientationValue);
            Toast.makeText(this, "🔒 已锁定：" + orientationName(lockedOrientationValue), Toast.LENGTH_SHORT).show();
        } else {
            savePrefs();
            if ("playing".equals(currentMode)) {
                applyPlayingOrientation();
            } else {
                setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
            }
            Toast.makeText(this, "🔓 已解除方向锁定（自动旋转）", Toast.LENGTH_SHORT).show();
        }
        lastLobbySignature = "";
        if (!"playing".equals(currentMode)) {
            renderLobbyContent();
        }
    }

    private void applyPlayingOrientation() {
        if (lockOrientation) {
            setRequestedOrientation(lockedOrientationValue);
            return;
        }
        boolean isFoldableNow = isCurrentlySquareOrFoldable();
        if (layoutMode == GameView.LAYOUT_SLAB_OVERLAY || layoutMode == GameView.LAYOUT_GAMEPAD_ONLY) {
            setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);
        } else if (layoutMode == GameView.LAYOUT_FOLD_SPLIT) {
            // On unfolded foldable keep unspecified so user can hold/fold naturally; on slab lock portrait for NDS-style split
            setRequestedOrientation(isFoldableNow
                    ? ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                    : ActivityInfo.SCREEN_ORIENTATION_PORTRAIT);
        } else {
            // LAYOUT_AUTO: Foldable inner screen stays adaptive (top screen + bottom pad); slab forces crisp landscape
            setRequestedOrientation(isFoldableNow
                    ? ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
                    : ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE);
        }
    }

    private void ensurePpssppAssetsExtracted() {
        File marker = new File(runtimeDir, "system/PPSSPP/flash0/font/ltn0.pgf");
        if (marker.exists() && marker.length() > 1000) return;
        new Thread(() -> {
            File sysDir = new File(runtimeDir, "system");
            if (!sysDir.exists()) sysDir.mkdirs();
            try (InputStream is = getAssets().open("ppsspp_assets.zip");
                 ZipInputStream zis = new ZipInputStream(is)) {
                byte[] buf = new byte[65536];
                ZipEntry entry;
                while ((entry = zis.getNextEntry()) != null) {
                    String name = entry.getName().replace('\\', '/');
                    if (name.contains("..")) continue;
                    File out = new File(sysDir, name);
                    if (entry.isDirectory()) {
                        out.mkdirs();
                    } else {
                        File parent = out.getParentFile();
                        if (parent != null && !parent.exists()) parent.mkdirs();
                        try (FileOutputStream fos = new FileOutputStream(out)) {
                            int n;
                            while ((n = zis.read(buf)) > 0) {
                                fos.write(buf, 0, n);
                            }
                        }
                    }
                    zis.closeEntry();
                }
            } catch (Throwable ignored) {
            }
        }, "LanRetro-PPSSPP-Assets").start();
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        uiHandler.removeCallbacks(pollTask);
        stopAudioThread();
        if (gameView != null) {
            gameView.stopLoop();
        }
        if (wifiDirect != null) {
            wifiDirect.destroy();
        }
        NativeBridge.nativeLeaveGame();
        try {
            if (multicastLock != null && multicastLock.isHeld()) {
                multicastLock.release();
            }
        } catch (Throwable ignored) {
        }
        try {
            if (wifiLock != null && wifiLock.isHeld()) {
                wifiLock.release();
            }
        } catch (Throwable ignored) {
        }
    }

    @Override
    public void onBackPressed() {
        if ("playing".equals(currentMode)) {
            onOpenMenu();
        } else if ("connecting".equals(currentMode)) {
            NativeBridge.nativeLeaveGame();
        } else {
            super.onBackPressed();
        }
    }

    private int dp(int v) {
        return Math.round(v * getResources().getDisplayMetrics().density);
    }

    private GradientDrawable rounded(int color, int radiusDp) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(color);
        d.setCornerRadius(dp(radiusDp));
        return d;
    }

    private GradientDrawable roundedBorder(int fillColor, int strokeColor, int radiusDp) {
        GradientDrawable d = new GradientDrawable();
        d.setColor(fillColor);
        d.setCornerRadius(dp(radiusDp));
        d.setStroke(dp(1), strokeColor);
        return d;
    }

    private Button makeBtn(String text, int bgColor) {
        Button b = new Button(this);
        b.setText(text);
        b.setTextColor(Color.WHITE);
        b.setAllCaps(false);
        b.setTextSize(14f);
        b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setBackground(rounded(bgColor, 10));
        b.setPadding(dp(14), dp(8), dp(14), dp(8));
        b.setMinimumHeight(dp(40));
        return b;
    }

    private void buildUi() {
        rootContainer = new FrameLayout(this);
        rootContainer.setBackgroundColor(BG_MAIN);
        setContentView(rootContainer);

        // 1. Lobby screen
        lobbyRoot = new LinearLayout(this);
        lobbyRoot.setOrientation(LinearLayout.VERTICAL);
        lobbyRoot.setBackgroundColor(BG_MAIN);
        lobbyRoot.setPadding(dp(12), dp(10), dp(12), dp(10));

        // Top Header
        LinearLayout header = new LinearLayout(this);
        header.setOrientation(LinearLayout.HORIZONTAL);
        header.setGravity(Gravity.CENTER_VERTICAL);
        header.setPadding(dp(4), dp(4), dp(4), dp(10));

        LinearLayout titleCol = new LinearLayout(this);
        titleCol.setOrientation(LinearLayout.VERTICAL);
        TextView tvAppTitle = new TextView(this);
        tvAppTitle.setText("🕹 LanRetro  v" + getAppVersionName());
        tvAppTitle.setTextColor(TEXT_MAIN);
        tvAppTitle.setTextSize(20f);
        tvAppTitle.setTypeface(Typeface.DEFAULT_BOLD);
        tvAppTitle.setOnClickListener(v -> showAboutDialog());
        tvHeaderIp = new TextView(this);
        tvHeaderIp.setText("本机 IP: 获取中...");
        tvHeaderIp.setTextColor(ACCENT_CYAN);
        tvHeaderIp.setTextSize(12f);
        titleCol.addView(tvAppTitle);
        titleCol.addView(tvHeaderIp);
        header.addView(titleCol, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

        Button btnScan = makeBtn("🔍 扫描", ACCENT);
        btnScan.setOnClickListener(v -> {
            NativeBridge.nativeTriggerScan();
            NativeBridge.nativeRefreshGames();
            lastLobbySignature = "";
        });
        header.addView(btnScan);
        lobbyRoot.addView(header);

        // Tab Bar
        LinearLayout tabBar = new LinearLayout(this);
        tabBar.setOrientation(LinearLayout.HORIZONTAL);
        tabBar.setBackground(rounded(BG_CARD, 12));
        tabBar.setPadding(dp(4), dp(4), dp(4), dp(4));

        tvTabLan = makeTabLabel("🌐 局域网大厅", 0);
        tvTabGames = makeTabLabel("🎮 游戏库", 1);
        tvTabSettings = makeTabLabel("⚙ 设置", 2);
        tabBar.addView(tvTabLan, new LinearLayout.LayoutParams(0, dp(40), 1f));
        tabBar.addView(tvTabGames, new LinearLayout.LayoutParams(0, dp(40), 1f));
        tabBar.addView(tvTabSettings, new LinearLayout.LayoutParams(0, dp(40), 1f));
        LinearLayout.LayoutParams tabLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        tabLp.bottomMargin = dp(10);
        lobbyRoot.addView(tabBar, tabLp);
        updateTabStyles();

        // Scrollable content area
        contentScroll = new ScrollView(this);
        contentHost = new LinearLayout(this);
        contentHost.setOrientation(LinearLayout.VERTICAL);
        contentScroll.addView(contentHost, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        lobbyRoot.addView(contentScroll, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f));

        rootContainer.addView(lobbyRoot, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        // 2. Connecting / Downloading overlay
        connectingRoot = new LinearLayout(this);
        connectingRoot.setOrientation(LinearLayout.VERTICAL);
        connectingRoot.setGravity(Gravity.CENTER);
        connectingRoot.setBackgroundColor(BG_MAIN);
        connectingRoot.setPadding(dp(28), dp(28), dp(28), dp(28));
        connectingRoot.setVisibility(View.GONE);

        LinearLayout connCard = new LinearLayout(this);
        connCard.setOrientation(LinearLayout.VERTICAL);
        connCard.setGravity(Gravity.CENTER_HORIZONTAL);
        connCard.setBackground(roundedBorder(BG_CARD, ACCENT, 16));
        connCard.setPadding(dp(22), dp(24), dp(22), dp(24));

        tvConnRoom = new TextView(this);
        tvConnRoom.setTextColor(TEXT_MAIN);
        tvConnRoom.setTextSize(19f);
        tvConnRoom.setTypeface(Typeface.DEFAULT_BOLD);
        tvConnRoom.setGravity(Gravity.CENTER);

        tvConnStatus = new TextView(this);
        tvConnStatus.setTextColor(ACCENT_CYAN);
        tvConnStatus.setTextSize(14f);
        tvConnStatus.setGravity(Gravity.CENTER);
        tvConnStatus.setPadding(0, dp(10), 0, dp(12));

        pbConn = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        pbConn.setMax(1000);
        LinearLayout.LayoutParams pbLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(14));
        pbLp.bottomMargin = dp(8);

        tvConnDetail = new TextView(this);
        tvConnDetail.setTextColor(TEXT_SUB);
        tvConnDetail.setTextSize(12f);
        tvConnDetail.setGravity(Gravity.CENTER);
        tvConnDetail.setPadding(0, 0, 0, dp(16));

        Button btnCancelConn = makeBtn("取消并返回大厅", ACCENT_RED);
        btnCancelConn.setOnClickListener(v -> NativeBridge.nativeLeaveGame());

        connCard.addView(tvConnRoom);
        connCard.addView(tvConnStatus);
        connCard.addView(pbConn, pbLp);
        connCard.addView(tvConnDetail);
        connCard.addView(btnCancelConn);

        connectingRoot.addView(connCard, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        rootContainer.addView(connectingRoot, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        // 3. Playing container: hardware H.264 TextureView underneath + translucent GameView controls on top
        playingContainer = new FrameLayout(this);
        playingContainer.setBackgroundColor(Color.BLACK);
        playingContainer.setVisibility(View.GONE);

        h264VideoView = new TextureView(this);
        h264VideoView.setVisibility(View.GONE);
        h264VideoView.setSurfaceTextureListener(new TextureView.SurfaceTextureListener() {
            @Override
            public void onSurfaceTextureAvailable(SurfaceTexture surface, int width, int height) {
                if (h264Surface != null) {
                    try { h264Surface.release(); } catch (Throwable ignored) {}
                }
                h264Surface = new Surface(surface);
                if (gameView != null) {
                    gameView.setH264OutputSurface(h264Surface);
                }
            }

            @Override
            public void onSurfaceTextureSizeChanged(SurfaceTexture surface, int width, int height) {}

            @Override
            public boolean onSurfaceTextureDestroyed(SurfaceTexture surface) {
                if (gameView != null) {
                    gameView.setH264OutputSurface(null);
                }
                if (h264Surface != null) {
                    try { h264Surface.release(); } catch (Throwable ignored) {}
                    h264Surface = null;
                }
                return true;
            }

            @Override
            public void onSurfaceTextureUpdated(SurfaceTexture surface) {}
        });
        playingContainer.addView(h264VideoView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        gameView = new GameView(this, this);
        playingContainer.addView(gameView, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));

        rootContainer.addView(playingContainer, new FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT));
    }

    private TextView makeTabLabel(String text, int tabIndex) {
        TextView tv = new TextView(this);
        tv.setText(text);
        tv.setGravity(Gravity.CENTER);
        tv.setTextSize(14f);
        tv.setTypeface(Typeface.DEFAULT_BOLD);
        tv.setOnClickListener(v -> {
            if (currentTab != tabIndex) {
                currentTab = tabIndex;
                updateTabStyles();
                lastLobbySignature = "";
                renderLobbyContent();
            }
        });
        return tv;
    }

    private void updateTabStyles() {
        TextView[] tabs = {tvTabLan, tvTabGames, tvTabSettings};
        for (int i = 0; i < tabs.length; i++) {
            boolean active = (i == currentTab);
            tabs[i].setTextColor(active ? Color.WHITE : TEXT_SUB);
            tabs[i].setBackground(active ? rounded(ACCENT, 9) : null);
        }
    }

    private void pollEngineStatus() {
        String raw = NativeBridge.nativeGetStatusJson();
        if (raw == null || raw.isEmpty()) return;
        try {
            JSONObject obj = new JSONObject(raw);
            lastStatus = obj;

            // Show toasts
            JSONArray toasts = obj.optJSONArray("toasts");
            if (toasts != null) {
                for (int i = 0; i < toasts.length(); i++) {
                    String msg = toasts.optString(i, "");
                    if (!msg.isEmpty()) {
                        Toast.makeText(this, msg, Toast.LENGTH_SHORT).show();
                    }
                }
            }

            // Update IP + screen type header
            JSONArray ips = obj.optJSONArray("local_ips");
            StringBuilder ipSb = new StringBuilder("本机 IP: ");
            if (ips != null && ips.length() > 0) {
                for (int i = 0; i < ips.length(); i++) {
                    if (i > 0) ipSb.append(" / ");
                    ipSb.append(ips.optString(i));
                }
            } else {
                ipSb.append("未连接 Wi-Fi");
            }
            ipSb.append(isCurrentlySquareOrFoldable() ? "  ·  📱折叠大屏模式" : "  ·  📲直板屏幕");
            tvHeaderIp.setText(ipSb.toString());

            String mode = obj.optString("mode", "lobby");
            if (!mode.equals(currentMode)) {
                switchScreenMode(mode);
            }

            if ("lobby".equals(mode)) {
                String sig = buildLobbySignature(obj);
                if (!sig.equals(lastLobbySignature)) {
                    View focused = getCurrentFocus();
                    if (focused instanceof EditText) {
                        // Do not destroy active EditText while user is typing!
                        if (currentTab == 1) {
                            lastLobbySignature = sig;
                            renderGameListOnly();
                        }
                    } else {
                        lastLobbySignature = sig;
                        renderLobbyContent();
                    }
                }
            } else if ("connecting".equals(mode)) {
                tvConnRoom.setText("正在连接: " + obj.optString("connect_room", "局域网房间"));
                tvConnStatus.setText(obj.optString("connect_status", "连接中..."));
                JSONObject prog = obj.optJSONObject("progress");
                if (prog != null) {
                    long doneB = prog.optLong("bytes_done", 0);
                    long totalB = prog.optLong("bytes_total", 1);
                    int pct = totalB > 0 ? (int) Math.min(1000, doneB * 1000 / totalB) : 0;
                    pbConn.setIndeterminate(false);
                    pbConn.setProgress(pct);
                    String file = prog.optString("file", "");
                    int fDone = prog.optInt("done", 0);
                    int fTotal = prog.optInt("total", 0);
                    tvConnDetail.setText(String.format(Locale.US,
                            "%s  (%d/%d 文件)  %.1f / %.1f MB",
                            file, fDone, fTotal, doneB / 1048576.0, totalB / 1048576.0));
                } else {
                    pbConn.setIndeterminate(true);
                    tvConnDetail.setText("正在接入主机房间...");
                }
            } else if ("playing".equals(mode)) {
                String hudShort = obj.optString("hud_short", "");
                String hudDetail = obj.optString("hud_detail", obj.optString("hud_text", ""));
                int pingMs = obj.optInt("ping_ms", 0);
                boolean isClient = obj.optBoolean("is_client", false);
                float ar = (float) obj.optDouble("aspect_ratio", 4.0 / 3.0);
                boolean resyncing = obj.optBoolean("resyncing", false);
                gameView.updateMetadata(hudShort, hudDetail, isClient, pingMs, ar);
                gameView.setResyncing(resyncing);
                String cid = obj.optString("core_id", "");
                if (!cid.equals(lastPlayingCoreId)) {
                    lastPlayingCoreId = cid;
                    gameView.setTurboConfig(turboEnabled, turboMask, effectiveTurboMs());
                }
            }
        } catch (Throwable ignored) {
        }
    }

    private String buildLobbySignature(JSONObject obj) {
        if (currentTab == 0) {
            String p2pSig = (wifiDirect != null) ? wifiDirect.getSignature() : "";
            return "T0:" + p2pSig + ":" + obj.optJSONArray("rooms");
        } else if (currentTab == 1) {
            return "T1:" + selectedGameCategory + ":" + obj.optInt("display_mode")
                    + ":" + obj.optString("roms_dir")
                    + ":" + obj.optJSONArray("games")
                    + ":" + obj.optJSONArray("favorites")
                    + ":" + obj.optJSONArray("recent_games");
        } else {
            return "T2:" + obj.optString("nickname") + ":" + obj.optInt("display_mode")
                    + ":" + obj.optString("netplay_mode")
                    + ":" + obj.optString("roms_dir")
                    + ":" + obj.optString("custom_rom_dir")
                    + ":" + obj.optJSONArray("cores")
                    + ":" + layoutMode + ":" + splitRatio + ":" + overlayAlpha
                    + ":" + turboEnabled + ":" + turboMask + ":" + turboAutoPlatform + ":" + turboCustomMs;
        }
    }

    private void switchScreenMode(String mode) {
        currentMode = mode;
        isPlayingScreen = "playing".equals(mode);

        if ("playing".equals(mode)) {
            lobbyRoot.setVisibility(View.GONE);
            connectingRoot.setVisibility(View.GONE);
            gameView.setHudExpanded(false);
            playingContainer.setVisibility(View.VISIBLE);
            gameView.setVisibility(View.VISIBLE);
            applyPlayingOrientation();
            applyControlPrefsToView();
            applyImmersiveFullscreen(true);
            gameView.requestFocus();
        } else if ("connecting".equals(mode)) {
            lobbyRoot.setVisibility(View.GONE);
            gameView.stopHardwareCodecs();
            h264VideoView.setVisibility(View.GONE);
            playingContainer.setVisibility(View.GONE);
            connectingRoot.setVisibility(View.VISIBLE);
            if (!lockOrientation) {
                setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
            }
            applyImmersiveFullscreen(false);
        } else {
            connectingRoot.setVisibility(View.GONE);
            gameView.stopHardwareCodecs();
            h264VideoView.setVisibility(View.GONE);
            playingContainer.setVisibility(View.GONE);
            lobbyRoot.setVisibility(View.VISIBLE);
            if (!lockOrientation) {
                setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
            }
            applyImmersiveFullscreen(false);
            lastLobbySignature = "";
            renderLobbyContent();
        }
    }

    @SuppressWarnings("deprecation")
    private void applyImmersiveFullscreen(boolean enable) {
        View decor = getWindow().getDecorView();
        if (enable) {
            decor.setSystemUiVisibility(
                    View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                            | View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                            | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                            | View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                            | View.SYSTEM_UI_FLAG_FULLSCREEN);
        } else {
            decor.setSystemUiVisibility(View.SYSTEM_UI_FLAG_VISIBLE);
        }
    }

    private void renderLobbyContent() {
        contentHost.removeAllViews();
        if (currentTab == 0) {
            renderLanTab();
        } else if (currentTab == 1) {
            renderGamesTab();
        } else {
            renderSettingsTab();
        }
    }

    private LinearLayout makeCard() {
        LinearLayout card = new LinearLayout(this);
        card.setOrientation(LinearLayout.VERTICAL);
        card.setBackground(roundedBorder(BG_CARD, 0xFF282F47, 12));
        card.setPadding(dp(14), dp(12), dp(14), dp(12));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        lp.bottomMargin = dp(10);
        card.setLayoutParams(lp);
        return card;
    }

    private void initWifiDirect() {
        wifiDirect = new WifiDirectHelper(this, new WifiDirectHelper.Listener() {
            private boolean wasGroupFormed = false;

            @Override
            public void onDirectStateChanged() {
                uiHandler.post(() -> {
                    boolean nowFormed = wifiDirect != null && wifiDirect.groupFormed;
                    if (nowFormed && !wasGroupFormed) {
                        NativeBridge.nativeTriggerScan();
                        if (directPeersDialog != null && directPeersDialog.isShowing()) {
                            directPeersDialog.dismiss();
                        }
                    }
                    wasGroupFormed = nowFormed;
                    lastLobbySignature = "";
                    if ("lobby".equals(currentMode) && currentTab == 0) {
                        renderLobbyContent();
                    }
                });
            }

            @Override
            public void onDirectPeersUpdated(java.util.List<WifiP2pDevice> peers) {
                uiHandler.post(() -> refreshDirectPeersDialog(peers));
            }

            @Override
            public void onDirectMessage(String msg, boolean isError) {
                uiHandler.post(() -> Toast.makeText(MainActivity.this, msg, Toast.LENGTH_SHORT).show());
            }
        });
        wifiDirect.refreshState();
    }

    private void runWifiDirectAction(int action) {
        if (wifiDirect == null || !wifiDirect.isSupported()) {
            Toast.makeText(this, "当前设备不支持 Wi-Fi Direct 面对面直连", Toast.LENGTH_SHORT).show();
            return;
        }
        if (!wifiDirect.isWifiRadioOn()) {
            new AlertDialog.Builder(this)
                    .setTitle("需要开启 Wi-Fi 开关")
                    .setMessage("面对面直连无需连接路由器或消耗流量，但需要打开手机的 Wi-Fi 无线开关。是否现在打开？")
                    .setPositiveButton("去打开 Wi-Fi", (d, w) -> {
                        try {
                            startActivity(new Intent(Settings.ACTION_WIFI_SETTINGS));
                        } catch (Throwable ignored) {
                        }
                    })
                    .setNegativeButton("取消", null)
                    .show();
            return;
        }
        if (!wifiDirect.hasRequiredPermissions()) {
            pendingDirectAction = action;
            requestPermissions(WifiDirectHelper.requiredPermissions(), REQ_WIFI_DIRECT_PERM);
            return;
        }
        if (action == 1) {
            wifiDirect.startHostGroup();
        } else if (action == 2) {
            showDirectPeersDialog();
            wifiDirect.startPeerDiscovery();
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_WIFI_DIRECT_PERM) {
            boolean allGranted = grantResults != null && grantResults.length > 0;
            if (grantResults != null) {
                for (int r : grantResults) {
                    if (r != PackageManager.PERMISSION_GRANTED) {
                        allGranted = false;
                        break;
                    }
                }
            }
            int act = pendingDirectAction;
            pendingDirectAction = 0;
            if (allGranted && act != 0) {
                runWifiDirectAction(act);
            } else {
                Toast.makeText(this, "需要授予附近设备/定位权限才能搜索面对面手机", Toast.LENGTH_LONG).show();
            }
        }
    }

    private void showDirectPeersDialog() {
        if (directPeersDialog != null && directPeersDialog.isShowing()) {
            directPeersDialog.dismiss();
        }
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(18), dp(12), dp(18), dp(8));

        tvDirectPeersHint = new TextView(this);
        tvDirectPeersHint.setText("🔍 正在搜索附近手机（请让主机先点「📡 创建直连」）...");
        tvDirectPeersHint.setTextSize(13f);
        tvDirectPeersHint.setPadding(0, 0, 0, dp(10));
        box.addView(tvDirectPeersHint);

        ScrollView sv = new ScrollView(this);
        directPeersListBox = new LinearLayout(this);
        directPeersListBox.setOrientation(LinearLayout.VERTICAL);
        sv.addView(directPeersListBox);
        box.addView(sv, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(240)));

        directPeersDialog = new AlertDialog.Builder(this)
                .setTitle("📡 选择附近主机手机")
                .setView(box)
                .setNeutralButton("🔄 重新扫描", null)
                .setNegativeButton("关闭", null)
                .create();
        directPeersDialog.show();
        Button btnRescan = directPeersDialog.getButton(AlertDialog.BUTTON_NEUTRAL);
        if (btnRescan != null) {
            btnRescan.setOnClickListener(v -> {
                if (tvDirectPeersHint != null) {
                    tvDirectPeersHint.setText("🔍 正在重新搜索附近面对面手机...");
                }
                wifiDirect.startPeerDiscovery();
            });
        }
        refreshDirectPeersDialog(wifiDirect.getPeersSnapshot());
    }

    private void refreshDirectPeersDialog(java.util.List<WifiP2pDevice> peers) {
        if (directPeersDialog == null || !directPeersDialog.isShowing() || directPeersListBox == null) {
            return;
        }
        directPeersListBox.removeAllViews();
        if (peers == null || peers.isEmpty()) {
            if (tvDirectPeersHint != null) {
                tvDirectPeersHint.setText("暂未发现附近设备，请确认两台手机 Wi-Fi 开关已开且主机已点「📡 创建直连」...");
            }
            return;
        }
        if (tvDirectPeersHint != null) {
            tvDirectPeersHint.setText("发现 " + peers.size() + " 台附近设备，点击房主手机即可面对面直连：");
        }
        for (WifiP2pDevice dev : peers) {
            String name = (dev.deviceName != null && !dev.deviceName.trim().isEmpty())
                    ? dev.deviceName.trim() : dev.deviceAddress;
            String badge = dev.isGroupOwner() ? "👑 房主  " : "📱 ";
            String status = WifiDirectHelper.deviceStatusLabel(dev.status);
            Button item = makeBtn(badge + name + "  (" + status + ")",
                    dev.isGroupOwner() ? ACCENT : 0xFF283048);
            item.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
            item.setTextSize(13.5f);
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            lp.bottomMargin = dp(8);
            item.setOnClickListener(v -> {
                wifiDirect.connectToPeer(dev);
                if (directPeersDialog != null && directPeersDialog.isShowing()) {
                    directPeersDialog.dismiss();
                }
            });
            directPeersListBox.addView(item, lp);
        }
    }

    private void renderLanTab() {
        // Face-to-Face Offline Wi-Fi Direct card (no router / no cellular data required)
        LinearLayout p2pCard = makeCard();
        TextView tvP2pTitle = new TextView(this);
        tvP2pTitle.setText("📡 面对面免 Wi-Fi 直连 (无需路由器 / 零流量)");
        tvP2pTitle.setTextColor(TEXT_MAIN);
        tvP2pTitle.setTextSize(14.5f);
        tvP2pTitle.setTypeface(Typeface.DEFAULT_BOLD);
        p2pCard.addView(tvP2pTitle);

        boolean p2pFormed = wifiDirect != null && wifiDirect.groupFormed;
        boolean p2pOwner = wifiDirect != null && wifiDirect.isGroupOwner;
        String p2pGoIp = (wifiDirect != null && !wifiDirect.groupOwnerIp.isEmpty())
                ? wifiDirect.groupOwnerIp : "192.168.49.1";

        TextView tvP2pStatus = new TextView(this);
        StringBuilder sb = new StringBuilder();
        sb.append(wifiDirect != null ? wifiDirect.statusText : "当前设备不支持直连");
        if (p2pFormed && p2pOwner && !wifiDirect.groupSsid.isEmpty()) {
            sb.append("\n热点名: ").append(wifiDirect.groupSsid);
            if (!wifiDirect.groupPassphrase.isEmpty()) {
                sb.append("   密码: ").append(wifiDirect.groupPassphrase);
            }
        }
        tvP2pStatus.setText(sb.toString());
        tvP2pStatus.setTextColor(p2pFormed ? ACCENT_CYAN : TEXT_SUB);
        tvP2pStatus.setTextSize(12.5f);
        tvP2pStatus.setPadding(0, dp(4), 0, dp(8));
        p2pCard.addView(tvP2pStatus);

        LinearLayout p2pRow = new LinearLayout(this);
        p2pRow.setOrientation(LinearLayout.HORIZONTAL);
        if (!p2pFormed) {
            Button btnCreateDirect = makeBtn("📡 创建直连 (主机)", ACCENT);
            btnCreateDirect.setTextSize(13f);
            btnCreateDirect.setOnClickListener(v -> runWifiDirectAction(1));
            LinearLayout.LayoutParams lp1 = new LinearLayout.LayoutParams(0, dp(40), 1f);
            lp1.rightMargin = dp(8);
            p2pRow.addView(btnCreateDirect, lp1);

            Button btnScanDirect = makeBtn("🔍 搜附近手机 (分机)", ACCENT_CYAN);
            btnScanDirect.setTextColor(0xFF071318);
            btnScanDirect.setTextSize(13f);
            btnScanDirect.setOnClickListener(v -> runWifiDirectAction(2));
            p2pRow.addView(btnScanDirect, new LinearLayout.LayoutParams(0, dp(40), 1f));
        } else if (p2pOwner) {
            Button btnGoGames = makeBtn("🎮 去游戏库开房", ACCENT_CYAN);
            btnGoGames.setTextColor(0xFF071318);
            btnGoGames.setTextSize(13f);
            btnGoGames.setOnClickListener(v -> {
                currentTab = 1;
                updateTabStyles();
                lastLobbySignature = "";
                renderLobbyContent();
            });
            LinearLayout.LayoutParams lp1 = new LinearLayout.LayoutParams(0, dp(40), 1.3f);
            lp1.rightMargin = dp(8);
            p2pRow.addView(btnGoGames, lp1);

            Button btnStopP2p = makeBtn("断开直连", 0xFF3A304A);
            btnStopP2p.setTextSize(13f);
            btnStopP2p.setOnClickListener(v -> wifiDirect.disconnect());
            p2pRow.addView(btnStopP2p, new LinearLayout.LayoutParams(0, dp(40), 0.7f));
        } else {
            Button btnJoinDirect = makeBtn("⚡ 一键加入对方房间", ACCENT_CYAN);
            btnJoinDirect.setTextColor(0xFF071318);
            btnJoinDirect.setTextSize(13f);
            btnJoinDirect.setOnClickListener(v ->
                    NativeBridge.nativeJoinRoom(p2pGoIp, 45679, "面对面直连 (" + p2pGoIp + ")"));
            LinearLayout.LayoutParams lp1 = new LinearLayout.LayoutParams(0, dp(40), 1.3f);
            lp1.rightMargin = dp(8);
            p2pRow.addView(btnJoinDirect, lp1);

            Button btnStopP2p = makeBtn("断开直连", 0xFF3A304A);
            btnStopP2p.setTextSize(13f);
            btnStopP2p.setOnClickListener(v -> wifiDirect.disconnect());
            p2pRow.addView(btnStopP2p, new LinearLayout.LayoutParams(0, dp(40), 0.7f));
        }
        p2pCard.addView(p2pRow);
        contentHost.addView(p2pCard);

        // Discovered rooms
        JSONArray rooms = lastStatus.optJSONArray("rooms");
        TextView tvSec = new TextView(this);
        tvSec.setText("发现的局域网房间 (" + (rooms == null ? 0 : rooms.length()) + ")");
        tvSec.setTextColor(TEXT_MAIN);
        tvSec.setTextSize(15f);
        tvSec.setTypeface(Typeface.DEFAULT_BOLD);
        tvSec.setPadding(dp(4), dp(4), dp(4), dp(8));
        contentHost.addView(tvSec);

        if (rooms == null || rooms.length() == 0) {
            LinearLayout empty = makeCard();
            TextView tvEmpty = new TextView(this);
            tvEmpty.setText("暂未发现房间\n• 在 Windows / Mac 或另一台手机点击「开房」后会自动出现\n• 点击右上角「🔍 扫描」可立即探测同网段设备");
            tvEmpty.setTextColor(TEXT_SUB);
            tvEmpty.setTextSize(13f);
            empty.addView(tvEmpty);
            contentHost.addView(empty);
        } else {
            for (int i = 0; i < rooms.length(); i++) {
                JSONObject r = rooms.optJSONObject(i);
                if (r == null) continue;
                String rName = r.optString("room_name", "房间");
                String gTitle = r.optString("game_title", "");
                String hName = r.optString("host_name", "");
                String hIp = r.optString("host_ip", "");
                int port = r.optInt("control_port", 45679);
                String coreId = r.optString("core_id", "");
                int pCount = r.optInt("player_count", 1);
                int maxP = r.optInt("max_players", 4);
                String nMode = r.optString("netplay_mode", "stream");
                String modeBadge = "rollback".equals(nMode) ? "🔄 回滚同步" : "⚡ 极速串流";

                LinearLayout card = makeCard();
                LinearLayout row = new LinearLayout(this);
                row.setOrientation(LinearLayout.HORIZONTAL);
                row.setGravity(Gravity.CENTER_VERTICAL);

                LinearLayout info = new LinearLayout(this);
                info.setOrientation(LinearLayout.VERTICAL);

                TextView t1 = new TextView(this);
                t1.setText(rName + "  (" + pCount + "/" + maxP + "人)  " + modeBadge);
                t1.setTextColor(TEXT_MAIN);
                t1.setTextSize(15.5f);
                t1.setTypeface(Typeface.DEFAULT_BOLD);

                TextView t2 = new TextView(this);
                t2.setText("🎮 " + gTitle + "  [" + coreId + "]");
                t2.setTextColor(ACCENT_CYAN);
                t2.setTextSize(13f);

                TextView t3 = new TextView(this);
                t3.setText("房主: " + hName + "  |  " + hIp + ":" + port);
                t3.setTextColor(TEXT_SUB);
                t3.setTextSize(12f);

                info.addView(t1);
                info.addView(t2);
                info.addView(t3);
                row.addView(info, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

                Button btnJoin = makeBtn("⚡ 加入", ACCENT_CYAN);
                btnJoin.setTextColor(0xFF071318);
                btnJoin.setOnClickListener(v -> NativeBridge.nativeJoinRoom(hIp, port, rName));
                row.addView(btnJoin);

                card.addView(row);
                contentHost.addView(card);
            }
        }

        // Manual Direct Connect card
        LinearLayout manual = makeCard();
        TextView tvMan = new TextView(this);
        tvMan.setText("🔌 手动 IP 直连 (路由器隔离广播时使用)");
        tvMan.setTextColor(TEXT_MAIN);
        tvMan.setTextSize(14f);
        tvMan.setTypeface(Typeface.DEFAULT_BOLD);
        tvMan.setPadding(0, 0, 0, dp(8));
        manual.addView(tvMan);

        LinearLayout inputRow = new LinearLayout(this);
        inputRow.setOrientation(LinearLayout.HORIZONTAL);
        inputRow.setGravity(Gravity.CENTER_VERTICAL);

        EditText etIp = new EditText(this);
        etIp.setHint("例如 192.168.3.221");
        etIp.setHintTextColor(0xFF6B7494);
        etIp.setTextColor(TEXT_MAIN);
        etIp.setTextSize(14f);
        etIp.setBackground(rounded(BG_INPUT, 8));
        etIp.setPadding(dp(10), dp(8), dp(10), dp(8));
        etIp.setSingleLine(true);

        EditText etPort = new EditText(this);
        etPort.setText("45679");
        etPort.setTextColor(TEXT_MAIN);
        etPort.setTextSize(14f);
        etPort.setInputType(InputType.TYPE_CLASS_NUMBER);
        etPort.setBackground(rounded(BG_INPUT, 8));
        etPort.setPadding(dp(10), dp(8), dp(10), dp(8));
        etPort.setSingleLine(true);

        Button btnConnect = makeBtn("直连", ACCENT);
        btnConnect.setOnClickListener(v -> {
            String ip = etIp.getText().toString().trim();
            int port = 45679;
            try {
                port = Integer.parseInt(etPort.getText().toString().trim());
            } catch (Throwable ignored) {
            }
            if (ip.isEmpty()) {
                Toast.makeText(this, "请先输入主机 IP", Toast.LENGTH_SHORT).show();
            } else {
                NativeBridge.nativeJoinRoom(ip, port, ip + ":" + port);
            }
        });

        LinearLayout.LayoutParams ipLp = new LinearLayout.LayoutParams(0, dp(42), 1.6f);
        ipLp.rightMargin = dp(6);
        LinearLayout.LayoutParams portLp = new LinearLayout.LayoutParams(0, dp(42), 0.7f);
        portLp.rightMargin = dp(6);
        inputRow.addView(etIp, ipLp);
        inputRow.addView(etPort, portLp);
        inputRow.addView(btnConnect);

        manual.addView(inputRow);
        contentHost.addView(manual);
    }

    private void renderGamesTab() {
        // 1. Clean top bar: Select Game Directory + Refresh (same simplicity as PC)
        LinearLayout topRow = new LinearLayout(this);
        topRow.setOrientation(LinearLayout.HORIZONTAL);
        topRow.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams trLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        trLp.bottomMargin = dp(6);
        topRow.setLayoutParams(trLp);

        Button btnPickDir = makeBtn("📂 选择游戏目录", ACCENT_CYAN);
        btnPickDir.setTextColor(0xFF071318);
        btnPickDir.setTextSize(13f);
        btnPickDir.setOnClickListener(v -> startBindCustomRomDir());

        Button btnRefresh = makeBtn("🔄 刷新", 0xFF2D3552);
        btnRefresh.setTextSize(13f);
        btnRefresh.setOnClickListener(v -> refreshGamesWithToast());

        LinearLayout.LayoutParams pdLp = new LinearLayout.LayoutParams(0, dp(38), 1.4f);
        pdLp.rightMargin = dp(6);
        topRow.addView(btnPickDir, pdLp);
        topRow.addView(btnRefresh, new LinearLayout.LayoutParams(0, dp(38), 0.7f));

        String customDir = lastStatus.optString("custom_rom_dir", "");
        if (!customDir.isEmpty()) {
            Button btnReset = makeBtn("↩ 默认", 0xFF3A304A);
            btnReset.setTextSize(12.5f);
            btnReset.setOnClickListener(v -> {
                NativeBridge.nativeSetCustomRomDir("");
                selectedGameCategory = CAT_ALL;
                lastLobbySignature = "";
                pollEngineStatus();
            });
            LinearLayout.LayoutParams rsLp = new LinearLayout.LayoutParams(0, dp(38), 0.65f);
            rsLp.leftMargin = dp(6);
            topRow.addView(btnReset, rsLp);
        }
        contentHost.addView(topRow);

        // Active ROM dir path line
        String curRomsDir = lastStatus.optString("roms_dir", runtimeDir.getAbsolutePath() + "/roms");
        TextView tvDirStrip = new TextView(this);
        tvDirStrip.setText("📁 " + curRomsDir);
        tvDirStrip.setTextColor(customDir.isEmpty() ? TEXT_SUB : ACCENT_CYAN);
        tvDirStrip.setTextSize(11.5f);
        tvDirStrip.setSingleLine(true);
        tvDirStrip.setPadding(dp(4), 0, dp(4), dp(8));
        contentHost.addView(tvDirStrip);

        // 2. PC-style ROM folder category tabs (scrollable horizontal chip bar)
        JSONArray games = lastStatus.optJSONArray("games");
        JSONArray favs = lastStatus.optJSONArray("favorites");
        JSONArray recents = lastStatus.optJSONArray("recent_games");
        int totalCount = (games == null) ? 0 : games.length();
        int favCount = (favs == null) ? 0 : favs.length();
        int recentCount = (recents == null) ? 0 : recents.length();

        java.util.LinkedHashMap<String, Integer> folderCounts = new java.util.LinkedHashMap<>();
        if (games != null) {
            for (int i = 0; i < games.length(); i++) {
                JSONObject g = games.optJSONObject(i);
                if (g == null) continue;
                String sub = g.optString("subdir", "").trim();
                if (sub.isEmpty()) sub = "根目录";
                Integer prev = folderCounts.get(sub);
                folderCounts.put(sub, prev == null ? 1 : prev + 1);
            }
        }
        // Reset category if selected folder no longer exists
        if (!CAT_ALL.equals(selectedGameCategory)
                && !CAT_FAV.equals(selectedGameCategory)
                && !CAT_RECENT.equals(selectedGameCategory)
                && !folderCounts.containsKey(selectedGameCategory)) {
            selectedGameCategory = CAT_ALL;
        }

        HorizontalScrollView catScroll = new HorizontalScrollView(this);
        catScroll.setHorizontalScrollBarEnabled(false);
        LinearLayout.LayoutParams csLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        csLp.bottomMargin = dp(8);
        catScroll.setLayoutParams(csLp);

        LinearLayout catRow = new LinearLayout(this);
        catRow.setOrientation(LinearLayout.HORIZONTAL);
        catRow.setGravity(Gravity.CENTER_VERTICAL);
        catScroll.addView(catRow);

        addCategoryChip(catRow, "全部 (" + totalCount + ")", CAT_ALL);
        addCategoryChip(catRow, "⭐ 收藏 (" + favCount + ")", CAT_FAV);
        addCategoryChip(catRow, "🕒 历史 (" + recentCount + ")", CAT_RECENT);

        java.util.List<String> sortedFolders = new java.util.ArrayList<>(folderCounts.keySet());
        java.util.Collections.sort(sortedFolders);
        for (String folder : sortedFolders) {
            int cnt = folderCounts.get(folder);
            addCategoryChip(catRow, "📁 " + folder + " (" + cnt + ")", folder);
        }
        contentHost.addView(catScroll);

        // 3. Search bar row with instant clear button
        LinearLayout searchRow = new LinearLayout(this);
        searchRow.setOrientation(LinearLayout.HORIZONTAL);
        searchRow.setGravity(Gravity.CENTER_VERTICAL);
        LinearLayout.LayoutParams srLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        srLp.bottomMargin = dp(8);
        searchRow.setLayoutParams(srLp);

        EditText etSearch = new EditText(this);
        etSearch.setHint("🔍 搜索游戏名 / 文件名...");
        etSearch.setHintTextColor(0xFF6B7494);
        etSearch.setTextColor(TEXT_MAIN);
        etSearch.setText(searchQuery);
        etSearch.setSelection(searchQuery.length());
        etSearch.setBackground(rounded(BG_CARD, 10));
        etSearch.setPadding(dp(12), dp(8), dp(12), dp(8));
        etSearch.setSingleLine(true);

        Button btnClearSearch = makeBtn("✕", BG_CARD);
        btnClearSearch.setTextSize(13f);
        btnClearSearch.setPadding(dp(12), dp(4), dp(12), dp(4));
        btnClearSearch.setVisibility(searchQuery.isEmpty() ? View.GONE : View.VISIBLE);
        btnClearSearch.setOnClickListener(v -> {
            etSearch.setText("");
            searchQuery = "";
            btnClearSearch.setVisibility(View.GONE);
            renderGameListOnly();
        });

        etSearch.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int start, int count, int after) {}
            @Override public void onTextChanged(CharSequence s, int start, int before, int count) {}
            @Override public void afterTextChanged(Editable s) {
                String q = s.toString().trim();
                btnClearSearch.setVisibility(q.isEmpty() ? View.GONE : View.VISIBLE);
                if (!q.equals(searchQuery)) {
                    searchQuery = q;
                    renderGameListOnly();
                }
            }
        });

        LinearLayout.LayoutParams etLp = new LinearLayout.LayoutParams(0, dp(42), 1f);
        etLp.rightMargin = dp(6);
        searchRow.addView(etSearch, etLp);
        searchRow.addView(btnClearSearch, new LinearLayout.LayoutParams(dp(42), dp(42)));
        contentHost.addView(searchRow);

        LinearLayout listWrap = new LinearLayout(this);
        listWrap.setTag("game_list_wrap");
        listWrap.setOrientation(LinearLayout.VERTICAL);
        contentHost.addView(listWrap);
        populateGameList(listWrap);
    }

    private void addCategoryChip(LinearLayout parent, String label, String catKey) {
        boolean active = catKey.equals(selectedGameCategory);
        Button chip = makeBtn(label, active ? ACCENT : BG_CARD);
        chip.setTextColor(active ? Color.WHITE : TEXT_SUB);
        chip.setTextSize(12.5f);
        chip.setPadding(dp(12), dp(4), dp(12), dp(4));
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT, dp(36));
        lp.rightMargin = dp(6);
        chip.setLayoutParams(lp);
        chip.setOnClickListener(v -> {
            if (!catKey.equals(selectedGameCategory)) {
                selectedGameCategory = catKey;
                lastLobbySignature = "";
                renderLobbyContent();
            }
        });
        parent.addView(chip);
    }

    private void renderGameListOnly() {
        View v = contentHost.findViewWithTag("game_list_wrap");
        if (v instanceof LinearLayout) {
            populateGameList((LinearLayout) v);
        }
    }

    private void populateGameList(LinearLayout container) {
        container.removeAllViews();
        String q = searchQuery.toLowerCase(Locale.ROOT);

        if (CAT_FAV.equals(selectedGameCategory) || CAT_RECENT.equals(selectedGameCategory)) {
            boolean isFavTab = CAT_FAV.equals(selectedGameCategory);
            JSONArray recs = lastStatus.optJSONArray(isFavTab ? "favorites" : "recent_games");
            if (recs == null || recs.length() == 0) {
                LinearLayout empty = makeCard();
                TextView tv = new TextView(this);
                tv.setText(isFavTab
                        ? "还没有收藏游戏。在游戏列表点击 ☆ 即可收藏。"
                        : "还没有历史记录。联机或单人启动过游戏后会自动记录在这里。");
                tv.setTextColor(TEXT_SUB);
                tv.setTextSize(13f);
                empty.addView(tv);
                container.addView(empty);
                return;
            }
            int shown = 0;
            for (int i = 0; i < recs.length(); i++) {
                JSONObject r = recs.optJSONObject(i);
                if (r == null) continue;
                String title = r.optString("title", "Game");
                String romPath = r.optString("rom_path", "");
                String coreId = r.optString("core_id", "");
                int playCount = r.optInt("play_count", 0);
                if (!q.isEmpty() && !title.toLowerCase(Locale.ROOT).contains(q)
                        && !romPath.toLowerCase(Locale.ROOT).contains(q)) {
                    continue;
                }
                String sub = "核心: " + coreId + (playCount > 0 ? "  |  游玩 " + playCount + " 次" : "");
                container.addView(buildGameCard(title, sub, romPath, coreId, isFavTab));
                shown++;
            }
            if (shown == 0 && !q.isEmpty()) {
                LinearLayout noHit = makeCard();
                TextView tv = new TextView(this);
                tv.setText("未找到包含「" + searchQuery + "」的记录");
                tv.setTextColor(TEXT_SUB);
                tv.setTextSize(13f);
                noHit.addView(tv);
                container.addView(noHit);
            }
            return;
        }

        JSONArray games = lastStatus.optJSONArray("games");
        if (games == null || games.length() == 0) {
            LinearLayout empty = makeCard();
            TextView tv = new TextView(this);
            tv.setText("当前游戏目录为空。\n\n你可以：\n1. 点击上方「📂 选择游戏目录」选中你的 ROM 文件夹并确认\n2. 或者直接到「🌐 局域网大厅」加入电脑/Mac/另一台手机的房间，游戏会自动同步到这里！");
            tv.setTextColor(TEXT_SUB);
            tv.setTextSize(13f);
            empty.addView(tv);
            container.addView(empty);
            return;
        }

        boolean filterByFolder = !CAT_ALL.equals(selectedGameCategory);
        boolean isPs1Folder = filterByFolder && (selectedGameCategory.toLowerCase(Locale.ROOT).contains("ps1")
                || selectedGameCategory.toLowerCase(Locale.ROOT).contains("psx")
                || selectedGameCategory.toLowerCase(Locale.ROOT).contains("playstation"));
        boolean ps1BiosPresent = lastStatus.optBoolean("ps1_bios_present", false);
        if (isPs1Folder && !ps1BiosPresent) {
            LinearLayout tipCard = makeCard();
            TextView tvTip = new TextView(this);
            tvTip.setText("💡 未检测到 PS1 BIOS (scph5501.bin / scph5500.bin)：当前默认使用 PCSX ReARMed 内置 HLE 运行（首次读盘需等待 5~15 秒）。导入真实 BIOS 可解锁 Beetle PSX 与最佳游戏兼容性。");
            tvTip.setTextColor(ACCENT_WARN);
            tvTip.setTextSize(12.5f);
            tvTip.setPadding(0, 0, 0, dp(8));
            tipCard.addView(tvTip);
            Button btnImpBios = makeBtn("🧩 导入 PS1 BIOS", 0xFF3A3558);
            btnImpBios.setTextSize(12.5f);
            btnImpBios.setOnClickListener(v -> showImportChoiceDialog(true));
            tipCard.addView(btnImpBios);
            container.addView(tipCard);
        }
        int shown = 0;
        for (int i = 0; i < games.length(); i++) {
            JSONObject g = games.optJSONObject(i);
            if (g == null) continue;
            String title = g.optString("title", "");
            String stem = g.optString("file_stem", "");
            String path = g.optString("path", "");
            String subdir = g.optString("subdir", "").trim();
            if (subdir.isEmpty()) subdir = "根目录";
            String recommendedCore = g.optString("core_id", "");
            String coreId = gameCoreOverrides.containsKey(path) ? gameCoreOverrides.get(path) : recommendedCore;
            double sizeMb = g.optDouble("size_mb", 0.0);
            boolean fav = g.optBoolean("favorite", false);

            if (filterByFolder && !selectedGameCategory.equals(subdir)) {
                continue;
            }
            if (!q.isEmpty()
                    && !title.toLowerCase(Locale.ROOT).contains(q)
                    && !stem.toLowerCase(Locale.ROOT).contains(q)
                    && !subdir.toLowerCase(Locale.ROOT).contains(q)) {
                continue;
            }
            String sub = String.format(Locale.US, "📁 %s  |  核心: %s  |  %.1f MB", subdir, coreId, sizeMb);
            container.addView(buildGameCard(title, sub, path, coreId, fav));
            shown++;
            if (shown >= 150) {
                TextView more = new TextView(this);
                more.setText("当前分类较多，仅显示前 150 个，可点上方文件夹分类或输入关键词搜索...");
                more.setTextColor(TEXT_SUB);
                more.setPadding(dp(6), dp(6), dp(6), dp(10));
                container.addView(more);
                break;
            }
        }
        if (shown == 0 && !q.isEmpty()) {
            LinearLayout noHit = makeCard();
            TextView tv = new TextView(this);
            tv.setText("在「" + selectedGameCategory + "」中未找到包含「" + searchQuery + "」的游戏");
            tv.setTextColor(TEXT_SUB);
            tv.setTextSize(13f);
            noHit.addView(tv);
            container.addView(noHit);
        }
    }

    private View buildGameCard(String title, String subtitle, String romPath, String coreId, boolean isFav) {
        LinearLayout card = makeCard();

        LinearLayout top = new LinearLayout(this);
        top.setOrientation(LinearLayout.HORIZONTAL);
        top.setGravity(Gravity.CENTER_VERTICAL);

        LinearLayout info = new LinearLayout(this);
        info.setOrientation(LinearLayout.VERTICAL);

        TextView t1 = new TextView(this);
        t1.setText(title);
        t1.setTextColor(TEXT_MAIN);
        t1.setTextSize(15f);
        t1.setTypeface(Typeface.DEFAULT_BOLD);

        TextView t2 = new TextView(this);
        t2.setText(subtitle);
        t2.setTextColor(TEXT_SUB);
        t2.setTextSize(12f);

        info.addView(t1);
        info.addView(t2);
        top.addView(info, new LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f));

        Button btnFav = makeBtn(isFav ? "⭐" : "☆", isFav ? 0xFF4C3E1A : BG_INPUT);
        btnFav.setPadding(dp(10), dp(4), dp(10), dp(4));
        btnFav.setOnClickListener(v -> {
            NativeBridge.nativeToggleFavorite(romPath, coreId);
            lastLobbySignature = "";
        });
        top.addView(btnFav);
        card.addView(top);

        LinearLayout btns = new LinearLayout(this);
        btns.setOrientation(LinearLayout.HORIZONTAL);
        btns.setPadding(0, dp(8), 0, 0);

        Button btnHost = makeBtn("🌐 开局域网房", ACCENT);
        btnHost.setTextSize(13f);
        btnHost.setOnClickListener(v -> showHostConfirmDialog(title, romPath, coreId));

        Button btnSolo = makeBtn("🎮 单人游玩", 0xFF2D3552);
        btnSolo.setTextSize(13f);
        btnSolo.setOnClickListener(v -> NativeBridge.nativeStartLocalGame(romPath, coreId, false, ""));

        Button btnCore = makeBtn("⚙ 核心", 0xFF252B42);
        btnCore.setTextSize(12.5f);
        btnCore.setPadding(dp(10), dp(6), dp(10), dp(6));
        btnCore.setOnClickListener(v -> showCorePickerForGame(title, romPath, coreId));

        LinearLayout.LayoutParams b1 = new LinearLayout.LayoutParams(0, dp(38), 1.15f);
        b1.rightMargin = dp(6);
        LinearLayout.LayoutParams b2 = new LinearLayout.LayoutParams(0, dp(38), 1.0f);
        b2.rightMargin = dp(6);
        btns.addView(btnHost, b1);
        btns.addView(btnSolo, b2);
        btns.addView(btnCore, new LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, dp(38)));
        card.addView(btns);
        return card;
    }

    private void showCorePickerForGame(String title, String romPath, String currentCoreId) {
        JSONArray cores = lastStatus.optJSONArray("cores");
        if (cores == null || cores.length() == 0) {
            Toast.makeText(this, "未检测到可用核心", Toast.LENGTH_SHORT).show();
            return;
        }
        java.util.List<String> ids = new java.util.ArrayList<>();
        java.util.List<String> labels = new java.util.ArrayList<>();
        int checked = 0;
        for (int i = 0; i < cores.length(); i++) {
            JSONObject c = cores.optJSONObject(i);
            if (c == null) continue;
            String id = c.optString("id", "");
            String name = c.optString("name", id);
            if (id.isEmpty()) continue;
            if (id.equals(currentCoreId)) checked = ids.size();
            ids.add(id);
            labels.add(name + "  [" + id + "]");
        }
        if (ids.isEmpty()) return;
        CharSequence[] items = labels.toArray(new CharSequence[0]);
        new AlertDialog.Builder(this)
                .setTitle("选择运行核心: " + title)
                .setSingleChoiceItems(items, checked, (d, which) -> {
                    String chosen = ids.get(which);
                    gameCoreOverrides.put(romPath, chosen);
                    d.dismiss();
                    renderGameListOnly();
                    Toast.makeText(this, "已切换核心为: " + chosen, Toast.LENGTH_SHORT).show();
                })
                .setNegativeButton("取消", null)
                .show();
    }

    private void showHostConfirmDialog(String title, String romPath, String coreId) {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(20), dp(12), dp(20), dp(4));

        EditText etRoom = new EditText(this);
        etRoom.setText(lastStatus.optString("room_name", "手机街机房"));
        etRoom.setHint("输入房间名称");
        etRoom.setSingleLine(true);
        box.addView(etRoom);

        TextView tvModeTitle = new TextView(this);
        tvModeTitle.setText("\n联机传输模式：");
        tvModeTitle.setTextSize(13.5f);
        tvModeTitle.setTypeface(Typeface.DEFAULT_BOLD);
        box.addView(tvModeTitle);

        boolean isRollback = "rollback".equals(lastStatus.optString("netplay_mode", "stream"));
        final int[] chosenMode = { isRollback ? 1 : 0 };

        android.widget.RadioGroup rg = new android.widget.RadioGroup(this);
        rg.setOrientation(android.widget.RadioGroup.HORIZONTAL);
        android.widget.RadioButton rbStream = new android.widget.RadioButton(this);
        rbStream.setText("⚡ 极速串流");
        rbStream.setTextSize(14f);
        rbStream.setPadding(0, 0, dp(16), 0);
        rbStream.setId(1001);
        android.widget.RadioButton rbRollback = new android.widget.RadioButton(this);
        rbRollback.setText("🔄 回滚同步");
        rbRollback.setTextSize(14f);
        rbRollback.setId(1002);
        rg.addView(rbStream);
        rg.addView(rbRollback);
        rg.check(isRollback ? 1002 : 1001);
        rg.setOnCheckedChangeListener((g, checkedId) -> chosenMode[0] = (checkedId == 1002) ? 1 : 0);
        box.addView(rg);

        new AlertDialog.Builder(this)
                .setTitle("开房联机: " + title)
                .setView(box)
                .setPositiveButton("🚀 立即开房", (d, w) -> {
                    NativeBridge.nativeSetNetplayMode(chosenMode[0]);
                    NativeBridge.nativeStartLocalGame(romPath, coreId, true, etRoom.getText().toString().trim());
                })
                .setNegativeButton("取消", null)
                .show();
    }

    private void renderSettingsTab() {
        // 0. Netplay Architecture Mode card (Stream vs Rollback)
        LinearLayout netCard = makeCard();
        TextView tNet = new TextView(this);
        tNet.setText("🌐 局域网联机引擎模式");
        tNet.setTextColor(TEXT_MAIN);
        tNet.setTextSize(15f);
        tNet.setTypeface(Typeface.DEFAULT_BOLD);
        netCard.addView(tNet);

        String curNetMode = lastStatus.optString("netplay_mode", "stream");
        boolean isRollbackMode = "rollback".equals(curNetMode);
        TextView tNetSub = new TextView(this);
        tNetSub.setText(isRollbackMode
                ? "当前: 🔄 回滚同步（主分机双端各自运行模拟器，自动同步 ROM，省流量但对分机帧率敏感）"
                : "当前: ⚡ 极速串流（推荐 · 类 RustDesk，主机独跑模拟器并实时推送超低延迟画音，分机免下 ROM 零回滚零不同步！）");
        tNetSub.setTextColor(isRollbackMode ? ACCENT_WARN : ACCENT_CYAN);
        tNetSub.setTextSize(12.5f);
        tNetSub.setPadding(0, dp(6), 0, dp(10));
        netCard.addView(tNetSub);

        LinearLayout netBtnRow = new LinearLayout(this);
        netBtnRow.setOrientation(LinearLayout.HORIZONTAL);
        Button btnStream = makeBtn("⚡ 极速串流 (推荐)", !isRollbackMode ? ACCENT : BG_INPUT);
        btnStream.setTextSize(13f);
        btnStream.setOnClickListener(v -> {
            NativeBridge.nativeSetNetplayMode(0);
            lastLobbySignature = "";
        });
        LinearLayout.LayoutParams lpNet1 = new LinearLayout.LayoutParams(0, dp(40), 1f);
        lpNet1.rightMargin = dp(8);
        netBtnRow.addView(btnStream, lpNet1);

        Button btnRollback = makeBtn("🔄 回滚同步", isRollbackMode ? ACCENT : BG_INPUT);
        btnRollback.setTextSize(13f);
        btnRollback.setOnClickListener(v -> {
            NativeBridge.nativeSetNetplayMode(1);
            lastLobbySignature = "";
        });
        netBtnRow.addView(btnRollback, new LinearLayout.LayoutParams(0, dp(40), 1f));
        netCard.addView(netBtnRow);
        contentHost.addView(netCard);

        // 1. Foldable / Slab Display Layout card
        LinearLayout layoutCard = makeCard();
        TextView tLay = new TextView(this);
        tLay.setText("📐 折叠屏 / 直板屏显示布局");
        tLay.setTextColor(TEXT_MAIN);
        tLay.setTextSize(15f);
        tLay.setTypeface(Typeface.DEFAULT_BOLD);
        layoutCard.addView(tLay);

        TextView tLaySub = new TextView(this);
        tLaySub.setText("当前模式: " + layoutModeName(layoutMode)
                + "\n分屏比例: 上屏 " + Math.round(splitRatio * 100) + "% / 下手柄 " + Math.round((1f - splitRatio) * 100) + "%"
                + "  |  直板按键透明度: " + Math.round(overlayAlpha * 100) + "%"
                + "\n屏幕方向锁定: " + (lockOrientation ? "🔒 已锁定 " + orientationName(lockedOrientationValue) : "🔓 自动旋转"));
        tLaySub.setTextColor(ACCENT_CYAN);
        tLaySub.setTextSize(12.5f);
        tLaySub.setPadding(0, dp(6), 0, dp(10));
        layoutCard.addView(tLaySub);

        LinearLayout layBtnRow = new LinearLayout(this);
        layBtnRow.setOrientation(LinearLayout.HORIZONTAL);
        Button btnEditLayout = makeBtn("📐 调整布局", ACCENT);
        btnEditLayout.setOnClickListener(v -> showLayoutSettingsDialog());
        LinearLayout.LayoutParams lpLay1 = new LinearLayout.LayoutParams(0, dp(42), 1f);
        lpLay1.rightMargin = dp(8);
        layBtnRow.addView(btnEditLayout, lpLay1);

        Button btnLockOri = makeBtn(lockOrientation ? "🔒 解除方向锁定" : "🔓 锁定当前方向",
                lockOrientation ? ACCENT_WARN : 0xFF2B3048);
        if (lockOrientation) btnLockOri.setTextColor(0xFF1A1205);
        btnLockOri.setOnClickListener(v -> setOrientationLockEnabled(!lockOrientation));
        layBtnRow.addView(btnLockOri, new LinearLayout.LayoutParams(0, dp(42), 1f));
        layoutCard.addView(layBtnRow);
        contentHost.addView(layoutCard);

        // 2. Desktop-parity Turbo card
        LinearLayout turboCard = makeCard();
        TextView tTurbo = new TextView(this);
        tTurbo.setText("⚡ 按键连发设置 (与电脑端一致)");
        tTurbo.setTextColor(TEXT_MAIN);
        tTurbo.setTextSize(15f);
        tTurbo.setTypeface(Typeface.DEFAULT_BOLD);
        turboCard.addView(tTurbo);

        TextView tTurboSub = new TextView(this);
        tTurboSub.setText("当前状态: " + describeTurboSummary()
                + "\n支持为 A / B / C / D / E(L) / F(R) 单独勾选连发，并支持按核心自动调速或 33~350ms 自定义速度。");
        tTurboSub.setTextColor(TEXT_SUB);
        tTurboSub.setTextSize(12.5f);
        tTurboSub.setPadding(0, dp(6), 0, dp(10));
        turboCard.addView(tTurboSub);

        Button btnEditTurbo = makeBtn("⚡ 配置单键连发与频率", ACCENT_WARN);
        btnEditTurbo.setTextColor(0xFF1A1205);
        btnEditTurbo.setOnClickListener(v -> showTurboSettingsDialog());
        turboCard.addView(btnEditTurbo);
        contentHost.addView(turboCard);

        // 3. Nickname card
        LinearLayout nickCard = makeCard();
        TextView tNick = new TextView(this);
        tNick.setText("👤 玩家昵称");
        tNick.setTextColor(TEXT_MAIN);
        tNick.setTextSize(15f);
        tNick.setTypeface(Typeface.DEFAULT_BOLD);
        nickCard.addView(tNick);

        LinearLayout nickRow = new LinearLayout(this);
        nickRow.setOrientation(LinearLayout.HORIZONTAL);
        nickRow.setPadding(0, dp(8), 0, 0);

        EditText etNick = new EditText(this);
        etNick.setText(lastStatus.optString("nickname", "Android玩家"));
        etNick.setTextColor(TEXT_MAIN);
        etNick.setBackground(rounded(BG_INPUT, 8));
        etNick.setPadding(dp(10), dp(8), dp(10), dp(8));
        etNick.setSingleLine(true);

        Button btnSaveNick = makeBtn("保存", ACCENT);
        btnSaveNick.setOnClickListener(v -> {
            String n = etNick.getText().toString().trim();
            if (!n.isEmpty()) {
                NativeBridge.nativeSetNickname(n);
                Toast.makeText(this, "昵称已更新为: " + n, Toast.LENGTH_SHORT).show();
            }
        });

        LinearLayout.LayoutParams nLp = new LinearLayout.LayoutParams(0, dp(42), 1f);
        nLp.rightMargin = dp(8);
        nickRow.addView(etNick, nLp);
        nickRow.addView(btnSaveNick);
        nickCard.addView(nickRow);
        contentHost.addView(nickCard);

        // 4. Display mode card
        LinearLayout dmCard = makeCard();
        TextView tDm = new TextView(this);
        tDm.setText("🏷 游戏名显示方式");
        tDm.setTextColor(TEXT_MAIN);
        tDm.setTextSize(15f);
        tDm.setTypeface(Typeface.DEFAULT_BOLD);
        dmCard.addView(tDm);

        int curDm = lastStatus.optInt("display_mode", 0);
        LinearLayout dmRow = new LinearLayout(this);
        dmRow.setOrientation(LinearLayout.HORIZONTAL);
        dmRow.setPadding(0, dp(8), 0, 0);
        String[] labels = {"中英对照", "仅游戏名", "仅文件名"};
        for (int i = 0; i < labels.length; i++) {
            final int mode = i;
            Button b = makeBtn(labels[i], curDm == i ? ACCENT : BG_INPUT);
            b.setTextSize(12.5f);
            b.setOnClickListener(v -> {
                NativeBridge.nativeSetDisplayMode(mode);
                lastLobbySignature = "";
            });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, dp(38), 1f);
            if (i < 2) lp.rightMargin = dp(6);
            dmRow.addView(b, lp);
        }
        dmCard.addView(dmRow);
        contentHost.addView(dmCard);

        // 5. Simple Game Directory Selection card (same as PC)
        LinearLayout dirCard = makeCard();
        TextView tDir = new TextView(this);
        tDir.setText("📂 游戏目录（与电脑端一致，联机同步直接写入此目录）");
        tDir.setTextColor(TEXT_MAIN);
        tDir.setTextSize(15f);
        tDir.setTypeface(Typeface.DEFAULT_BOLD);
        dirCard.addView(tDir);

        String curRomsPath = lastStatus.optString("roms_dir", runtimeDir.getAbsolutePath() + "/roms");
        String customRomPath = lastStatus.optString("custom_rom_dir", "");
        TextView tPath = new TextView(this);
        tPath.setText(curRomsPath);
        tPath.setTextColor(customRomPath.isEmpty() ? TEXT_SUB : ACCENT_CYAN);
        tPath.setTextSize(12f);
        tPath.setPadding(0, dp(6), 0, dp(10));
        dirCard.addView(tPath);

        LinearLayout bindRow = new LinearLayout(this);
        bindRow.setOrientation(LinearLayout.HORIZONTAL);

        Button btnBindDir = makeBtn("📂 选择游戏目录", ACCENT_CYAN);
        btnBindDir.setTextColor(0xFF071318);
        btnBindDir.setOnClickListener(v -> startBindCustomRomDir());
        bindRow.addView(btnBindDir, new LinearLayout.LayoutParams(0, dp(40), 1.3f));

        Button btnScanNow = makeBtn("🔄 刷新", 0xFF2D3552);
        btnScanNow.setOnClickListener(v -> refreshGamesWithToast());
        LinearLayout.LayoutParams scLp = new LinearLayout.LayoutParams(0, dp(40), 0.7f);
        scLp.leftMargin = dp(8);
        bindRow.addView(btnScanNow, scLp);

        if (!customRomPath.isEmpty()) {
            Button btnResetDir = makeBtn("↩ 恢复默认", 0xFF3A304A);
            btnResetDir.setOnClickListener(v -> {
                NativeBridge.nativeSetCustomRomDir("");
                selectedGameCategory = CAT_ALL;
                lastLobbySignature = "";
                pollEngineStatus();
            });
            LinearLayout.LayoutParams rrLp = new LinearLayout.LayoutParams(0, dp(40), 0.8f);
            rrLp.leftMargin = dp(8);
            bindRow.addView(btnResetDir, rrLp);
        }
        dirCard.addView(bindRow);
        contentHost.addView(dirCard);

        // 5b. BIOS management card (PS1 scph*.bin / Arcade neogeo.zip / pgm.zip)
        LinearLayout biosCard = makeCard();
        TextView tBios = new TextView(this);
        tBios.setText("🧩 BIOS 固件管理 (PS1 / 街机)");
        tBios.setTextColor(TEXT_MAIN);
        tBios.setTextSize(15f);
        tBios.setTypeface(Typeface.DEFAULT_BOLD);
        biosCard.addView(tBios);

        boolean hasPs1Bios = lastStatus.optBoolean("ps1_bios_present", false);
        TextView tBiosSub = new TextView(this);
        tBiosSub.setText((hasPs1Bios
                ? "✅ 已检测到 PS1 BIOS（PCSX ReARMed 与 Beetle PSX 均可满血运行）"
                : "⚠ 未检测到 PS1 BIOS（Beetle PSX 需要 scph5501.bin / scph5500.bin / scph5502.bin；PCSX ReARMed 将使用内置 HLE 兼容运行）")
                + "\nBIOS 目录: " + runtimeDir.getAbsolutePath() + "/system");
        tBiosSub.setTextColor(hasPs1Bios ? ACCENT_CYAN : ACCENT_WARN);
        tBiosSub.setTextSize(12f);
        tBiosSub.setPadding(0, dp(6), 0, dp(10));
        biosCard.addView(tBiosSub);

        Button btnImportBios = makeBtn("📥 导入 BIOS 文件 / 文件夹", ACCENT);
        btnImportBios.setOnClickListener(v -> showImportChoiceDialog(true));
        biosCard.addView(btnImportBios);
        contentHost.addView(biosCard);

        // 6. Built-in cores list
        JSONArray cores = lastStatus.optJSONArray("cores");
        LinearLayout coreCard = makeCard();
        TextView tCore = new TextView(this);
        tCore.setText("🧩 已内置安卓 arm64 核心 (" + (cores == null ? 0 : cores.length()) + " 个)");
        tCore.setTextColor(TEXT_MAIN);
        tCore.setTextSize(15f);
        tCore.setTypeface(Typeface.DEFAULT_BOLD);
        coreCard.addView(tCore);

        StringBuilder sb = new StringBuilder();
        if (cores != null) {
            for (int i = 0; i < cores.length(); i++) {
                JSONObject c = cores.optJSONObject(i);
                if (c != null) {
                    sb.append("• ").append(c.optString("name"))
                            .append("  (").append(c.optString("id")).append(")\n");
                }
            }
        }
        TextView tCoreList = new TextView(this);
        tCoreList.setText(sb.length() > 0 ? sb.toString().trim() : "未检测到核心");
        tCoreList.setTextColor(TEXT_SUB);
        tCoreList.setTextSize(12.5f);
        tCoreList.setPadding(0, dp(6), 0, 0);
        coreCard.addView(tCoreList);
        contentHost.addView(coreCard);

        // 7. About & GitHub Release Update card
        LinearLayout aboutCard = makeCard();
        TextView tAbout = new TextView(this);
        tAbout.setText("ℹ 关于 LanRetro  (v" + getAppVersionName() + ")");
        tAbout.setTextColor(TEXT_MAIN);
        tAbout.setTextSize(15f);
        tAbout.setTypeface(Typeface.DEFAULT_BOLD);
        aboutCard.addView(tAbout);

        TextView tAboutSub = new TextView(this);
        tAboutSub.setText("当前版本: v" + getAppVersionName() + " (Build " + getAppVersionCode() + ")"
                + "\n开源仓库: github.com/" + GITHUB_REPO
                + "\n状态: " + updateStatusSummary);
        tAboutSub.setTextColor(TEXT_SUB);
        tAboutSub.setTextSize(12.5f);
        tAboutSub.setPadding(0, dp(6), 0, dp(10));
        aboutCard.addView(tAboutSub);

        LinearLayout aboutRow = new LinearLayout(this);
        aboutRow.setOrientation(LinearLayout.HORIZONTAL);

        Button btnCheckUpd = makeBtn("🔄 检查 GitHub 更新", ACCENT_CYAN);
        btnCheckUpd.setTextColor(0xFF071318);
        btnCheckUpd.setOnClickListener(v -> checkGithubReleaseUpdate());
        LinearLayout.LayoutParams lpUpd = new LinearLayout.LayoutParams(0, dp(42), 1.2f);
        lpUpd.rightMargin = dp(8);
        aboutRow.addView(btnCheckUpd, lpUpd);

        Button btnOpenRel = makeBtn("🌐 发布页", 0xFF2B3048);
        btnOpenRel.setOnClickListener(v -> openUrlInBrowser(GITHUB_RELEASES_WEB));
        aboutRow.addView(btnOpenRel, new LinearLayout.LayoutParams(0, dp(42), 0.8f));

        aboutCard.addView(aboutRow);
        contentHost.addView(aboutCard);
    }

    private String getAppVersionName() {
        try {
            PackageInfo pi = getPackageManager().getPackageInfo(getPackageName(), 0);
            if (pi != null && pi.versionName != null && !pi.versionName.isEmpty()) {
                return pi.versionName;
            }
        } catch (Throwable ignored) {
        }
        return "0.2.3";
    }

    @SuppressWarnings("deprecation")
    private long getAppVersionCode() {
        try {
            PackageInfo pi = getPackageManager().getPackageInfo(getPackageName(), 0);
            if (pi != null) {
                return Build.VERSION.SDK_INT >= 28 ? pi.getLongVersionCode() : pi.versionCode;
            }
        } catch (Throwable ignored) {
        }
        return 23;
    }

    private void showAboutDialog() {
        String ver = getAppVersionName();
        long code = getAppVersionCode();
        String msg = "LanRetro 局域网联机复古掌机\n\n"
                + "• 当前版本：v" + ver + " (Build " + code + ")\n"
                + "• 架构：Android arm64-v8a（内置 19 个 Libretro 核心）\n"
                + "• 联机协议：LAN 自动发现 + 零拷贝自动同步 ROM + 回滚同步\n"
                + "• 开源地址：https://github.com/" + GITHUB_REPO + "\n\n"
                + "可点击下方按钮直接从 GitHub Release 检查并下载安装最新 APK。";
        new AlertDialog.Builder(this)
                .setTitle("ℹ 关于 LanRetro")
                .setMessage(msg)
                .setPositiveButton("🔄 检查 GitHub 更新", (d, w) -> checkGithubReleaseUpdate())
                .setNeutralButton("🌐 打开发布页", (d, w) -> openUrlInBrowser(GITHUB_RELEASES_WEB))
                .setNegativeButton("关闭", null)
                .show();
    }

    private void openUrlInBrowser(String url) {
        try {
            Intent i = new Intent(Intent.ACTION_VIEW, Uri.parse(url));
            startActivity(i);
        } catch (Throwable e) {
            Toast.makeText(this, "无法打开浏览器: " + e.getMessage(), Toast.LENGTH_SHORT).show();
        }
    }

    /** Compare semantic version strings like "v0.2.3" vs "0.2.2". Returns >0 if a > b. */
    private static int compareSemver(String a, String b) {
        String ca = a == null ? "" : a.trim().replaceFirst("^[vV]", "");
        String cb = b == null ? "" : b.trim().replaceFirst("^[vV]", "");
        // Strip any pre-release suffix like "-beta"
        int da = ca.indexOf('-');
        if (da >= 0) ca = ca.substring(0, da);
        int db = cb.indexOf('-');
        if (db >= 0) cb = cb.substring(0, db);
        String[] pa = ca.split("\\.");
        String[] pb = cb.split("\\.");
        int n = Math.max(pa.length, pb.length);
        for (int i = 0; i < n; i++) {
            int va = 0, vb = 0;
            try { if (i < pa.length && !pa[i].isEmpty()) va = Integer.parseInt(pa[i]); } catch (NumberFormatException ignored) {}
            try { if (i < pb.length && !pb[i].isEmpty()) vb = Integer.parseInt(pb[i]); } catch (NumberFormatException ignored) {}
            if (va != vb) return Integer.compare(va, vb);
        }
        return 0;
    }

    private void checkGithubReleaseUpdate() {
        AlertDialog checkingDlg = new AlertDialog.Builder(this)
                .setTitle("🔄 检查更新")
                .setMessage("正在连接 GitHub Release 查询最新版本...")
                .setCancelable(true)
                .show();

        new Thread(() -> {
            HttpURLConnection conn = null;
            try {
                URL url = new URL(GITHUB_RELEASES_API);
                conn = (HttpURLConnection) url.openConnection();
                conn.setRequestMethod("GET");
                conn.setConnectTimeout(12000);
                conn.setReadTimeout(15000);
                conn.setInstanceFollowRedirects(true);
                conn.setRequestProperty("Accept", "application/vnd.github+json");
                conn.setRequestProperty("User-Agent", "LanRetro-Android/" + getAppVersionName());

                int code = conn.getResponseCode();
                InputStream stream = (code >= 200 && code < 300) ? conn.getInputStream() : conn.getErrorStream();
                StringBuilder sb = new StringBuilder();
                if (stream != null) {
                    try (BufferedReader br = new BufferedReader(new InputStreamReader(stream, "UTF-8"))) {
                        String line;
                        while ((line = br.readLine()) != null) sb.append(line).append('\n');
                    }
                }
                if (code < 200 || code >= 300) {
                    throw new Exception("HTTP " + code);
                }

                JSONObject rel = new JSONObject(sb.toString());
                String tag = rel.optString("tag_name", "").trim();
                String relName = rel.optString("name", tag);
                String body = rel.optString("body", "").trim();
                String htmlUrl = rel.optString("html_url", GITHUB_RELEASES_WEB);

                String apkUrl = "";
                String apkName = "lanretro-android-arm64.apk";
                long apkSize = 0;
                JSONArray assets = rel.optJSONArray("assets");
                if (assets != null) {
                    for (int i = 0; i < assets.length(); i++) {
                        JSONObject a = assets.optJSONObject(i);
                        if (a == null) continue;
                        String n = a.optString("name", "");
                        if (n.toLowerCase(Locale.ROOT).endsWith(".apk")) {
                            apkName = n;
                            apkUrl = a.optString("browser_download_url", "");
                            apkSize = a.optLong("size", 0);
                            break;
                        }
                    }
                }

                String curVer = getAppVersionName();
                boolean hasUpdate = !tag.isEmpty() && compareSemver(tag, curVer) > 0;
                final String fTag = tag;
                final String fRelName = relName;
                final String fBody = body;
                final String fHtmlUrl = htmlUrl;
                final String fApkUrl = apkUrl;
                final String fApkName = apkName;
                final long fApkSize = apkSize;

                uiHandler.post(() -> {
                    if (checkingDlg.isShowing()) checkingDlg.dismiss();
                    updateStatusSummary = hasUpdate
                            ? "发现新版本 " + fTag + "（当前 v" + curVer + "）"
                            : "当前 v" + curVer + " 已是最新（线上 " + (fTag.isEmpty() ? "-" : fTag) + "）";
                    lastLobbySignature = "";
                    if (!"playing".equals(currentMode)) renderLobbyContent();

                    String sizeStr = fApkSize > 0
                            ? String.format(Locale.US, "%.2f MB", fApkSize / (1024.0 * 1024.0))
                            : "未知大小";
                    String previewNotes = fBody.length() > 600 ? fBody.substring(0, 600) + "\n..." : fBody;
                    String msg = (hasUpdate ? "🎉 发现新版本：" + fTag : "✅ 当前已是最新版本")
                            + "\n当前版本：v" + curVer
                            + "\n线上最新：" + (fTag.isEmpty() ? fRelName : fTag)
                            + "\nAPK 大小：" + sizeStr
                            + (previewNotes.isEmpty() ? "" : "\n\n更新说明：\n" + previewNotes);

                    AlertDialog.Builder b = new AlertDialog.Builder(this)
                            .setTitle(hasUpdate ? "⬆ 发现新版本 " + fTag : "✅ 已是最新版本")
                            .setMessage(msg)
                            .setNeutralButton("🌐 浏览器打开", (d, w) -> openUrlInBrowser(fHtmlUrl))
                            .setNegativeButton("关闭", null);
                    if (!fApkUrl.isEmpty()) {
                        b.setPositiveButton(hasUpdate ? "⬇ 立即下载并安装" : "⬇ 重新下载安装",
                                (d, w) -> downloadAndInstallApk(fApkUrl, fApkName, fTag, fApkSize));
                    }
                    b.show();
                });
            } catch (Throwable e) {
                final String err = e.getMessage() != null ? e.getMessage() : e.getClass().getSimpleName();
                uiHandler.post(() -> {
                    if (checkingDlg.isShowing()) checkingDlg.dismiss();
                    updateStatusSummary = "检查失败（" + err + "）";
                    lastLobbySignature = "";
                    if (!"playing".equals(currentMode)) renderLobbyContent();
                    new AlertDialog.Builder(this)
                            .setTitle("⚠ 检查更新失败")
                            .setMessage("无法访问 GitHub Release（" + err + "）。\n\n如果当前网络无法直连 GitHub，可点下方用浏览器打开或切换网络后重试。")
                            .setPositiveButton("🌐 浏览器打开", (d, w) -> openUrlInBrowser(GITHUB_RELEASES_WEB))
                            .setNegativeButton("关闭", null)
                            .show();
                });
            } finally {
                if (conn != null) conn.disconnect();
            }
        }, "LanRetro-UpdateCheck").start();
    }

    private void downloadAndInstallApk(String downloadUrl, String assetName, String tag, long expectedSize) {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(20), dp(14), dp(20), dp(8));

        TextView tvInfo = new TextView(this);
        tvInfo.setText("正在连接下载 " + assetName + " ...");
        tvInfo.setTextSize(13f);
        box.addView(tvInfo);

        ProgressBar pb = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        pb.setMax(100);
        pb.setProgress(0);
        LinearLayout.LayoutParams pbLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
        pbLp.topMargin = dp(10);
        box.addView(pb, pbLp);

        AtomicBoolean cancelled = new AtomicBoolean(false);
        AlertDialog dlg = new AlertDialog.Builder(this)
                .setTitle("⬇ 正在下载 " + (tag.isEmpty() ? "更新" : tag))
                .setView(box)
                .setCancelable(false)
                .setNegativeButton("取消下载", (d, w) -> cancelled.set(true))
                .show();

        new Thread(() -> {
            File updatesDir = ApkFileProvider.getUpdatesDir(this);
            String safeTag = tag.replaceAll("[^A-Za-z0-9._-]", "");
            File outFile = new File(updatesDir, "lanretro-" + (safeTag.isEmpty() ? "update" : safeTag) + ".apk");
            File tmpFile = new File(updatesDir, outFile.getName() + ".part");
            HttpURLConnection conn = null;
            try {
                // Follow cross-host redirects manually (github.com -> objects.githubusercontent.com)
                String curUrl = downloadUrl;
                for (int hop = 0; hop < 8; hop++) {
                    if (conn != null) conn.disconnect();
                    conn = (HttpURLConnection) new URL(curUrl).openConnection();
                    conn.setConnectTimeout(15000);
                    conn.setReadTimeout(30000);
                    conn.setInstanceFollowRedirects(false);
                    conn.setRequestProperty("User-Agent", "LanRetro-Android/" + getAppVersionName());
                    int rc = conn.getResponseCode();
                    if (rc == 301 || rc == 302 || rc == 303 || rc == 307 || rc == 308) {
                        String loc = conn.getHeaderField("Location");
                        if (loc == null || loc.isEmpty()) throw new Exception("空重定向地址");
                        curUrl = new URL(new URL(curUrl), loc).toString();
                        continue;
                    }
                    if (rc < 200 || rc >= 300) {
                        throw new Exception("下载失败 HTTP " + rc);
                    }
                    break;
                }

                long total = conn.getContentLengthLong();
                if (total <= 0) total = expectedSize;
                final long fTotal = total;

                try (InputStream is = conn.getInputStream();
                     FileOutputStream fos = new FileOutputStream(tmpFile)) {
                    byte[] buf = new byte[32768];
                    long done = 0;
                    long lastUiMs = 0;
                    int read;
                    while ((read = is.read(buf)) != -1) {
                        if (cancelled.get()) {
                            throw new Exception("已取消下载");
                        }
                        fos.write(buf, 0, read);
                        done += read;
                        long now = System.currentTimeMillis();
                        if (now - lastUiMs >= 150 || (fTotal > 0 && done >= fTotal)) {
                            lastUiMs = now;
                            final long fDone = done;
                            uiHandler.post(() -> {
                                if (fTotal > 0) {
                                    int pct = (int) Math.min(100, (fDone * 100L) / fTotal);
                                    pb.setIndeterminate(false);
                                    pb.setProgress(pct);
                                    tvInfo.setText(String.format(Locale.US, "已下载 %.2f MB / %.2f MB (%d%%)",
                                            fDone / (1024.0 * 1024.0), fTotal / (1024.0 * 1024.0), pct));
                                } else {
                                    pb.setIndeterminate(true);
                                    tvInfo.setText(String.format(Locale.US, "已下载 %.2f MB ...",
                                            fDone / (1024.0 * 1024.0)));
                                }
                            });
                        }
                    }
                }

                if (tmpFile.length() < 1024 * 1024) {
                    throw new Exception("下载文件不完整（大小异常）");
                }
                if (outFile.exists()) outFile.delete();
                if (!tmpFile.renameTo(outFile)) {
                    throw new Exception("保存安装包失败");
                }

                uiHandler.post(() -> {
                    if (dlg.isShowing()) dlg.dismiss();
                    triggerApkInstallWithPermissionCheck(outFile);
                });
            } catch (Throwable e) {
                if (tmpFile.exists()) tmpFile.delete();
                final boolean wasCancelled = cancelled.get();
                final String err = e.getMessage() != null ? e.getMessage() : e.getClass().getSimpleName();
                uiHandler.post(() -> {
                    if (dlg.isShowing()) dlg.dismiss();
                    if (wasCancelled) {
                        Toast.makeText(this, "已取消下载", Toast.LENGTH_SHORT).show();
                    } else {
                        new AlertDialog.Builder(this)
                                .setTitle("⚠ 下载失败")
                                .setMessage("下载 APK 失败：" + err + "\n\n可点下方用浏览器直接下载。")
                                .setPositiveButton("🌐 浏览器下载", (d, w) -> openUrlInBrowser(downloadUrl))
                                .setNegativeButton("关闭", null)
                                .show();
                    }
                });
            } finally {
                if (conn != null) conn.disconnect();
            }
        }, "LanRetro-ApkDownload").start();
    }

    private void triggerApkInstallWithPermissionCheck(File apkFile) {
        if (Build.VERSION.SDK_INT >= 26 && !getPackageManager().canRequestPackageInstalls()) {
            pendingInstallApk = apkFile;
            new AlertDialog.Builder(this)
                    .setTitle("需要「安装未知应用」权限")
                    .setMessage("新版本 APK 已下载完成！请在系统设置中开启「允许来自此来源的应用」，开启后返回即可自动安装。")
                    .setPositiveButton("去开启权限", (d, w) -> {
                        try {
                            Intent i = new Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                                    Uri.parse("package:" + getPackageName()));
                            startActivity(i);
                        } catch (Throwable e) {
                            Toast.makeText(this, "无法打开权限页: " + e.getMessage(), Toast.LENGTH_SHORT).show();
                        }
                    })
                    .setNegativeButton("取消", (d, w) -> pendingInstallApk = null)
                    .show();
            return;
        }
        launchApkInstaller(apkFile);
    }

    private void launchApkInstaller(File apkFile) {
        try {
            Uri uri = ApkFileProvider.uriForFile(apkFile);
            Intent intent = new Intent(Intent.ACTION_VIEW);
            intent.setDataAndType(uri, "application/vnd.android.package-archive");
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(intent);
        } catch (Throwable e) {
            Toast.makeText(this, "调起系统安装器失败: " + e.getMessage(), Toast.LENGTH_LONG).show();
        }
    }

    private boolean hasAllFilesPermission() {
        if (Build.VERSION.SDK_INT >= 30) {
            return Environment.isExternalStorageManager();
        }
        return true;
    }

    private void startBindCustomRomDir() {
        if (!hasAllFilesPermission()) {
            new AlertDialog.Builder(this)
                    .setTitle("需要「所有文件访问权限」")
                    .setMessage("开启此权限后：\n"
                            + "1. 可直接绑定手机里现有的 ROM 文件夹，不用复制，不占双倍空间\n"
                            + "2. 作为客户端联机时，主机同步的新游戏会直接存入你设定的 ROM 目录下对应的模拟器子文件夹（和电脑端完全一致）")
                    .setPositiveButton("去开启权限", (d, w) -> {
                        pendingBindAfterPerm = true;
                        try {
                            Intent i = new Intent(Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION);
                            i.setData(Uri.parse("package:" + getPackageName()));
                            startActivityForResult(i, REQ_ALL_FILES_PERM);
                        } catch (Throwable e) {
                            try {
                                startActivityForResult(new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION), REQ_ALL_FILES_PERM);
                            } catch (Throwable e2) {
                                Toast.makeText(this, "无法打开权限页: " + e2.getMessage(), Toast.LENGTH_SHORT).show();
                            }
                        }
                    })
                    .setNegativeButton("取消", null)
                    .show();
            return;
        }
        launchFolderPicker(REQ_BIND_ROM_FOLDER);
    }

    private void showManualRomDirDialog() {
        EditText et = new EditText(this);
        String cur = lastStatus.optString("custom_rom_dir", "");
        et.setText(cur.isEmpty() ? "/storage/emulated/0/" : cur);
        et.setHint("例如 /storage/emulated/0/Roms");
        et.setSingleLine(true);

        new AlertDialog.Builder(this)
                .setTitle("✏️ 手动输入 ROM 目录路径")
                .setMessage("请确认已开启所有文件访问权限，并输入完整的手机目录路径：")
                .setView(et)
                .setPositiveButton("绑定此目录", (d, w) -> applyCustomRomDirWithConfirm(et.getText().toString().trim()))
                .setNegativeButton("取消", null)
                .show();
    }

    private String resolveTreeUriToRealPath(Uri treeUri) {
        if (treeUri == null) return null;
        try {
            String docId = DocumentsContract.getTreeDocumentId(treeUri);
            if (docId == null) return null;
            if (docId.startsWith("raw:")) {
                return docId.substring(4);
            }
            String[] parts = docId.split(":", 2);
            String type = parts[0];
            String rel = parts.length > 1 ? parts[1] : "";
            String base;
            if ("primary".equalsIgnoreCase(type)) {
                base = Environment.getExternalStorageDirectory().getAbsolutePath();
            } else if ("home".equalsIgnoreCase(type)) {
                base = new File(Environment.getExternalStorageDirectory(), "Documents").getAbsolutePath();
            } else {
                base = "/storage/" + type;
            }
            if (rel.isEmpty()) return base;
            return new File(base, rel).getAbsolutePath();
        } catch (Throwable e) {
            return null;
        }
    }

    private void applyCustomRomDirWithConfirm(String realPath) {
        if (realPath == null || realPath.trim().isEmpty()) {
            Toast.makeText(this, "目录路径为空", Toast.LENGTH_SHORT).show();
            return;
        }
        File dir = new File(realPath.trim());
        if (!dir.exists() || !dir.isDirectory()) {
            new AlertDialog.Builder(this)
                    .setTitle("目录无法访问")
                    .setMessage("路径不存在或无读写权限：\n" + realPath + "\n\n请确认已开启「所有文件访问权限」，或点击重试。")
                    .setPositiveButton("手动输入路径", (d, w) -> showManualRomDirDialog())
                    .setNegativeButton("关闭", null)
                    .show();
            return;
        }
        NativeBridge.nativeSetCustomRomDir(dir.getAbsolutePath());
        lastLobbySignature = "";
        pollEngineStatus();
        JSONArray g = lastStatus.optJSONArray("games");
        int count = g == null ? 0 : g.length();
        new AlertDialog.Builder(this)
                .setTitle("✅ 已绑定外部 ROM 目录")
                .setMessage("当前 ROM 目录：\n" + dir.getAbsolutePath()
                        + "\n\n• 已直接扫描到 " + count + " 个游戏（无需复制，不占双倍空间）\n"
                        + "• 作为客户端联机时，主机传来的新游戏将直接同步保存到此目录下对应的模拟器子文件夹！")
                .setPositiveButton("前往游戏库查看", (d, w) -> {
                    currentTab = 1;
                    selectedGameCategory = CAT_ALL;
                    updateTabStyles();
                    lastLobbySignature = "";
                    renderLobbyContent();
                })
                .show();
    }

    private void showImportChoiceDialog(boolean biosOnly) {
        if (biosOnly) {
            String[] opts = {
                    "📂 选择整个 BIOS 文件夹（推荐，点底部「使用此文件夹」确认）",
                    "📄 选择单个或多个 BIOS 文件（如 neogeo.zip / pgm.zip）",
                    "🔄 重新扫描本地游戏库"
            };
            new AlertDialog.Builder(this)
                    .setTitle("🧩 导入 BIOS 文件")
                    .setItems(opts, (d, which) -> {
                        if (which == 0) launchFolderPicker(REQ_IMPORT_BIOS_FOLDER);
                        else if (which == 1) launchFilePicker(REQ_IMPORT_BIOS_FILES);
                        else refreshGamesWithToast();
                    })
                    .setNegativeButton("取消", null)
                    .show();
        } else {
            String customDir = lastStatus.optString("custom_rom_dir", "");
            java.util.List<String> opts = new java.util.ArrayList<>();
            opts.add("📂 设定外部 ROM 目录（推荐！直读直写不复制，联机直接同步进该目录）");
            opts.add("✏️ 手动输入外部 ROM 目录路径");
            if (!customDir.isEmpty()) {
                opts.add("↩ 恢复默认应用 ROM 目录");
            }
            opts.add("📥 复制整个 ROM 文件夹到当前游戏目录");
            opts.add("📄 复制单个或多个 ROM 文件到当前游戏目录");
            opts.add("🧩 导入 BIOS 文件夹 / 文件");
            opts.add("🔄 重新扫描本地游戏库");

            new AlertDialog.Builder(this)
                    .setTitle("📂 ROM 目录管理与导入")
                    .setItems(opts.toArray(new String[0]), (d, which) -> {
                        String chosen = opts.get(which);
                        if (chosen.startsWith("📂")) startBindCustomRomDir();
                        else if (chosen.startsWith("✏️")) showManualRomDirDialog();
                        else if (chosen.startsWith("↩")) {
                            NativeBridge.nativeSetCustomRomDir("");
                            lastLobbySignature = "";
                            pollEngineStatus();
                        } else if (chosen.startsWith("📥")) launchFolderPicker(REQ_IMPORT_ROM_FOLDER);
                        else if (chosen.startsWith("📄")) launchFilePicker(REQ_IMPORT_ROM_FILES);
                        else if (chosen.startsWith("🧩")) showImportChoiceDialog(true);
                        else refreshGamesWithToast();
                    })
                    .setNegativeButton("取消", null)
                    .show();
        }
    }

    private void refreshGamesWithToast() {
        NativeBridge.nativeRefreshGames();
        lastLobbySignature = "";
        pollEngineStatus();
        JSONArray g = lastStatus.optJSONArray("games");
        Toast.makeText(this, "扫描完成，当前共有 " + (g == null ? 0 : g.length()) + " 个游戏", Toast.LENGTH_SHORT).show();
    }

    private void launchFolderPicker(int reqCode) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        try {
            startActivityForResult(intent, reqCode);
        } catch (Throwable e) {
            Toast.makeText(this, "无法打开文件夹选择器: " + e.getMessage(), Toast.LENGTH_SHORT).show();
        }
    }

    private void launchFilePicker(int reqCode) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true);
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
        try {
            startActivityForResult(intent, reqCode);
        } catch (Throwable e) {
            Toast.makeText(this, "无法打开文件选择器: " + e.getMessage(), Toast.LENGTH_SHORT).show();
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);

        if (requestCode == REQ_ALL_FILES_PERM) {
            if (pendingBindAfterPerm) {
                pendingBindAfterPerm = false;
                if (hasAllFilesPermission()) {
                    launchFolderPicker(REQ_BIND_ROM_FOLDER);
                } else {
                    Toast.makeText(this, "未授予「所有文件访问权限」，仍可使用复制导入模式", Toast.LENGTH_LONG).show();
                }
            }
            return;
        }

        if (resultCode != RESULT_OK || data == null) return;

        if (requestCode == REQ_BIND_ROM_FOLDER) {
            Uri treeUri = data.getData();
            String realPath = resolveTreeUriToRealPath(treeUri);
            if (realPath == null) {
                new AlertDialog.Builder(this)
                        .setTitle("未能解析所选目录路径")
                        .setMessage("系统文件选择器返回了特殊路径，建议改为手动输入真实路径（如 /storage/emulated/0/Roms）。")
                        .setPositiveButton("手动输入路径", (d, w) -> showManualRomDirDialog())
                        .setNegativeButton("取消", null)
                        .show();
                return;
            }
            applyCustomRomDirWithConfirm(realPath);
            return;
        }

        if (requestCode == REQ_IMPORT_ROM_FOLDER || requestCode == REQ_IMPORT_BIOS_FOLDER) {
            Uri treeUri = data.getData();
            if (treeUri == null) {
                Toast.makeText(this, "未获取到文件夹路径，请重试", Toast.LENGTH_SHORT).show();
                return;
            }
            try {
                getContentResolver().takePersistableUriPermission(
                        treeUri, Intent.FLAG_GRANT_READ_URI_PERMISSION);
            } catch (Throwable ignored) {
            }
            importTreeInBackground(treeUri, requestCode == REQ_IMPORT_BIOS_FOLDER);
            return;
        }

        if (requestCode == REQ_IMPORT_ROM_FILES || requestCode == REQ_IMPORT_BIOS_FILES) {
            java.util.List<Uri> uris = new java.util.ArrayList<>();
            ClipData clip = data.getClipData();
            if (clip != null) {
                for (int i = 0; i < clip.getItemCount(); i++) {
                    Uri u = clip.getItemAt(i).getUri();
                    if (u != null) uris.add(u);
                }
            } else if (data.getData() != null) {
                uris.add(data.getData());
            }
            if (uris.isEmpty()) {
                Toast.makeText(this, "未选中任何文件", Toast.LENGTH_SHORT).show();
                return;
            }
            importFilesInBackground(uris, requestCode == REQ_IMPORT_BIOS_FILES);
        }
    }

    private static boolean isSupportedRomOrDataFile(String name, boolean biosOnly) {
        if (name == null) return false;
        String lower = name.toLowerCase(Locale.ROOT);
        if (biosOnly) {
            return lower.endsWith(".zip") || lower.endsWith(".bin") || lower.endsWith(".rom")
                    || lower.endsWith(".pce") || lower.endsWith(".bios") || lower.endsWith(".img")
                    || lower.endsWith(".dat");
        }
        String[] exts = {
                ".zip", ".7z", ".nes", ".fds", ".unf", ".sfc", ".smc", ".swc", ".fig",
                ".gba", ".gb", ".gbc", ".md", ".gen", ".smd", ".sms", ".gg", ".sg",
                ".pce", ".cue", ".bin", ".chd", ".pbp", ".iso", ".nds", ".ngp", ".ngc",
                ".ws", ".wsc", ".a26", ".xml"
        };
        for (String e : exts) {
            if (lower.endsWith(e)) return true;
        }
        return false;
    }

    private static boolean isKnownBiosFile(String name) {
        if (name == null) return false;
        String lower = name.toLowerCase(Locale.ROOT);
        return lower.equals("neogeo.zip") || lower.equals("pgm.zip") || lower.equals("qsound.zip")
                || lower.equals("skns.zip") || lower.equals("cpzn1.zip") || lower.equals("cpzn2.zip")
                || lower.equals("taitofx1.zip") || lower.equals("konamigx.zip") || lower.equals("neocdz.zip")
                || lower.equals("gba_bios.bin") || lower.equals("syscard3.pce")
                || lower.equals("bios7.bin") || lower.equals("bios9.bin") || lower.equals("firmware.bin")
                || (lower.startsWith("scph") && lower.endsWith(".bin"));
    }

    private File resolveTargetFile(String fileName, String relFolder, boolean biosOnly) {
        if (biosOnly) {
            File sysDir = new File(runtimeDir, "system");
            sysDir.mkdirs();
            return new File(sysDir, fileName);
        }
        String sub = "";
        if (relFolder != null && !relFolder.trim().isEmpty()) {
            sub = relFolder.trim();
        } else {
            String lower = fileName.toLowerCase(Locale.ROOT);
            if (lower.endsWith(".nes") || lower.endsWith(".fds") || lower.endsWith(".unf")) sub = "nes";
            else if (lower.endsWith(".sfc") || lower.endsWith(".smc") || lower.endsWith(".swc")) sub = "snes";
            else if (lower.endsWith(".gba")) sub = "gba";
            else if (lower.endsWith(".gb") || lower.endsWith(".gbc")) sub = "gb";
            else if (lower.endsWith(".md") || lower.endsWith(".gen") || lower.endsWith(".smd") || lower.endsWith(".sms") || lower.endsWith(".gg")) sub = "md";
            else if (lower.endsWith(".pce")) sub = "pce";
            else if (lower.endsWith(".cue") || lower.endsWith(".chd") || lower.endsWith(".pbp") || lower.endsWith(".iso")) sub = "psx";
            else sub = "arcade";
        }
        String activeRomsRoot = lastStatus.optString("roms_dir", "");
        File romsBase = (activeRomsRoot != null && !activeRomsRoot.isEmpty() && new File(activeRomsRoot).isDirectory())
                ? new File(activeRomsRoot)
                : new File(runtimeDir, "roms");
        File dir = new File(romsBase, sub);
        dir.mkdirs();
        return new File(dir, fileName);
    }

    private AlertDialog showImportProgressDialog(String title, TextView[] statusOut, ProgressBar[] barOut) {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(20), dp(14), dp(20), dp(14));

        TextView tv = new TextView(this);
        tv.setText("正在扫描文件...");
        tv.setTextSize(14f);
        box.addView(tv);

        ProgressBar pb = new ProgressBar(this, null, android.R.attr.progressBarStyleHorizontal);
        pb.setIndeterminate(true);
        pb.setMax(1000);
        LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(16));
        lp.topMargin = dp(12);
        box.addView(pb, lp);

        statusOut[0] = tv;
        barOut[0] = pb;

        AlertDialog dlg = new AlertDialog.Builder(this)
                .setTitle(title)
                .setView(box)
                .setCancelable(false)
                .create();
        dlg.show();
        return dlg;
    }

    private void finishImportUi(AlertDialog dlg, int imported, int skipped, int failed, boolean biosOnly) {
        NativeBridge.nativeRefreshGames();
        lastLobbySignature = "";
        pollEngineStatus();
        try { if (dlg != null && dlg.isShowing()) dlg.dismiss(); } catch (Throwable ignored) {}

        JSONArray g = lastStatus.optJSONArray("games");
        int totalGames = (g == null) ? 0 : g.length();
        String msg = String.format(Locale.US,
                "新增导入：%d 个文件\n已存在跳过：%d 个\n失败：%d 个\n\n当前本地游戏库共：%d 个可玩游戏",
                imported, skipped, failed, totalGames);

        new AlertDialog.Builder(this)
                .setTitle(biosOnly ? "✅ BIOS 导入完成" : "✅ ROM 导入完成")
                .setMessage(msg)
                .setPositiveButton(biosOnly ? "确定" : "前往游戏库查看", (d, w) -> {
                    if (!biosOnly) {
                        currentTab = 1;
                        selectedGameCategory = CAT_ALL;
                        updateTabStyles();
                        lastLobbySignature = "";
                        renderLobbyContent();
                    }
                })
                .show();
    }

    private void importFilesInBackground(java.util.List<Uri> uris, boolean biosOnly) {
        TextView[] tvHolder = new TextView[1];
        ProgressBar[] pbHolder = new ProgressBar[1];
        AlertDialog dlg = showImportProgressDialog(biosOnly ? "🧩 正在导入 BIOS..." : "📄 正在导入 ROM 文件...", tvHolder, pbHolder);

        new Thread(() -> {
            int imported = 0, skipped = 0, failed = 0;
            int total = uris.size();
            for (int i = 0; i < total; i++) {
                Uri u = uris.get(i);
                String name = queryDisplayName(u);
                if (name == null || name.isEmpty()) name = "rom_" + System.currentTimeMillis() + ".zip";
                final int idx = i + 1;
                final String showName = name;
                uiHandler.post(() -> {
                    pbHolder[0].setIndeterminate(false);
                    pbHolder[0].setProgress(idx * 1000 / Math.max(total, 1));
                    tvHolder[0].setText(String.format(Locale.US, "正在导入 (%d/%d): %s", idx, total, showName));
                });

                File dst = resolveTargetFile(name, "", biosOnly);
                long expectedSize = queryFileSize(u);
                if (dst.exists() && expectedSize > 0 && dst.length() == expectedSize) {
                    skipped++;
                } else if (copyUriToFile(u, dst)) {
                    imported++;
                    // Mirror known arcade/console BIOS files into runtime/system too
                    if (!biosOnly && isKnownBiosFile(name)) {
                        File sysDir = new File(runtimeDir, "system");
                        sysDir.mkdirs();
                        copyFileToFile(dst, new File(sysDir, name));
                    }
                } else {
                    failed++;
                }
            }
            final int fImp = imported, fSkip = skipped, fFail = failed;
            uiHandler.post(() -> finishImportUi(dlg, fImp, fSkip, fFail, biosOnly));
        }, "LanRetro-ImportFiles").start();
    }

    private static class PendingTreeFile {
        final Uri docUri;
        final String name;
        final String relFolder;
        final long size;
        PendingTreeFile(Uri docUri, String name, String relFolder, long size) {
            this.docUri = docUri;
            this.name = name;
            this.relFolder = relFolder;
            this.size = size;
        }
    }

    private void importTreeInBackground(Uri treeUri, boolean biosOnly) {
        TextView[] tvHolder = new TextView[1];
        ProgressBar[] pbHolder = new ProgressBar[1];
        AlertDialog dlg = showImportProgressDialog(biosOnly ? "📂 正在扫描 BIOS 文件夹..." : "📂 正在扫描 ROM 文件夹...", tvHolder, pbHolder);

        new Thread(() -> {
            java.util.List<PendingTreeFile> found = new java.util.ArrayList<>();
            try {
                String rootDocId = DocumentsContract.getTreeDocumentId(treeUri);
                String rootFolderName = "";
                if (rootDocId != null) {
                    int slash = rootDocId.lastIndexOf('/');
                    String tail = slash >= 0 ? rootDocId.substring(slash + 1) : rootDocId;
                    int colon = tail.lastIndexOf(':');
                    tail = colon >= 0 ? tail.substring(colon + 1) : tail;
                    String tl = tail.toLowerCase(Locale.ROOT);
                    if (tl.equals("arcade") || tl.equals("fbneo") || tl.equals("mame") || tl.equals("cps")
                            || tl.equals("neogeo") || tl.equals("nes") || tl.equals("fc") || tl.equals("snes")
                            || tl.equals("sfc") || tl.equals("gba") || tl.equals("gb") || tl.equals("gbc")
                            || tl.equals("md") || tl.equals("megadrive") || tl.equals("pce") || tl.equals("psx")
                            || tl.equals("nds")) {
                        rootFolderName = tl;
                    }
                }
                collectTreeFiles(treeUri, rootDocId, rootFolderName, 0, biosOnly, found, tvHolder[0]);
            } catch (Throwable ignored) {
            }

            if (found.isEmpty()) {
                uiHandler.post(() -> {
                    try { if (dlg.isShowing()) dlg.dismiss(); } catch (Throwable ignored) {}
                    new AlertDialog.Builder(this)
                            .setTitle("未找到可导入的游戏文件")
                            .setMessage("所选文件夹内没有检测到支持的 ROM 文件（.zip / .7z / .nes / .sfc / .gba / .gb / .md / .pce / .chd / .nds 等）。\n\n请确认是否选对了存放游戏的子文件夹。")
                            .setPositiveButton("重新选择文件夹", (d, w) -> launchFolderPicker(biosOnly ? REQ_IMPORT_BIOS_FOLDER : REQ_IMPORT_ROM_FOLDER))
                            .setNegativeButton("关闭", null)
                            .show();
                });
                return;
            }

            int imported = 0, skipped = 0, failed = 0;
            int total = found.size();
            for (int i = 0; i < total; i++) {
                PendingTreeFile pf = found.get(i);
                final int idx = i + 1;
                uiHandler.post(() -> {
                    pbHolder[0].setIndeterminate(false);
                    pbHolder[0].setProgress(idx * 1000 / Math.max(total, 1));
                    tvHolder[0].setText(String.format(Locale.US, "正在导入 (%d/%d): %s", idx, total, pf.name));
                });

                File dst = resolveTargetFile(pf.name, pf.relFolder, biosOnly);
                if (dst.exists() && pf.size > 0 && dst.length() == pf.size) {
                    skipped++;
                } else if (copyUriToFile(pf.docUri, dst)) {
                    imported++;
                    if (!biosOnly && isKnownBiosFile(pf.name)) {
                        File sysDir = new File(runtimeDir, "system");
                        sysDir.mkdirs();
                        copyFileToFile(dst, new File(sysDir, pf.name));
                    }
                } else {
                    failed++;
                }
            }
            final int fImp = imported, fSkip = skipped, fFail = failed;
            uiHandler.post(() -> finishImportUi(dlg, fImp, fSkip, fFail, biosOnly));
        }, "LanRetro-ImportTree").start();
    }

    private void collectTreeFiles(
            Uri treeUri,
            String parentDocId,
            String relFolder,
            int depth,
            boolean biosOnly,
            java.util.List<PendingTreeFile> out,
            TextView progressTv) {
        if (depth > 4 || out.size() >= 3000) return;
        Uri childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(treeUri, parentDocId);
        String[] proj = {
                DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                DocumentsContract.Document.COLUMN_MIME_TYPE,
                DocumentsContract.Document.COLUMN_SIZE
        };
        try (Cursor c = getContentResolver().query(childrenUri, proj, null, null, null)) {
            if (c == null) return;
            while (c.moveToNext()) {
                String docId = c.getString(0);
                String name = c.getString(1);
                String mime = c.getString(2);
                long size = c.isNull(3) ? -1L : c.getLong(3);
                if (name == null || name.startsWith(".")) continue;
                if (DocumentsContract.Document.MIME_TYPE_DIR.equals(mime)) {
                    String nextRel = relFolder.isEmpty() ? name : (relFolder + "/" + name);
                    collectTreeFiles(treeUri, docId, nextRel, depth + 1, biosOnly, out, progressTv);
                } else if (isSupportedRomOrDataFile(name, biosOnly)) {
                    Uri docUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, docId);
                    out.add(new PendingTreeFile(docUri, name, relFolder, size));
                    if (out.size() % 20 == 0) {
                        final int n = out.size();
                        uiHandler.post(() -> progressTv.setText("已扫描发现 " + n + " 个游戏文件..."));
                    }
                }
            }
        } catch (Throwable ignored) {
        }
    }

    private boolean copyUriToFile(Uri uri, File out) {
        try {
            File parent = out.getParentFile();
            if (parent != null) parent.mkdirs();
            try (InputStream in = getContentResolver().openInputStream(uri);
                 FileOutputStream fos = new FileOutputStream(out)) {
                if (in == null) return false;
                byte[] buf = new byte[65536];
                int n;
                while ((n = in.read(buf)) > 0) {
                    fos.write(buf, 0, n);
                }
                return true;
            }
        } catch (Throwable e) {
            return false;
        }
    }

    private void copyFileToFile(File src, File dst) {
        if (dst.exists() && dst.length() == src.length()) return;
        try (InputStream in = new java.io.FileInputStream(src);
             FileOutputStream fos = new FileOutputStream(dst)) {
            byte[] buf = new byte[65536];
            int n;
            while ((n = in.read(buf)) > 0) {
                fos.write(buf, 0, n);
            }
        } catch (Throwable ignored) {
        }
    }

    private long queryFileSize(Uri uri) {
        try (Cursor c = getContentResolver().query(uri, new String[]{OpenableColumns.SIZE}, null, null, null)) {
            if (c != null && c.moveToFirst() && !c.isNull(0)) {
                return c.getLong(0);
            }
        } catch (Throwable ignored) {
        }
        return -1L;
    }

    private String queryDisplayName(Uri uri) {
        try (Cursor c = getContentResolver().query(uri, null, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) return c.getString(idx);
            }
        } catch (Throwable ignored) {
        }
        return uri.getLastPathSegment();
    }

    // ---- In-game callbacks ----

    @Override
    public void onToggleTurboQuick() {
        // Quick single-tap turbo picker right in-game so user can pick A / B / C / D / combo / off
        final int BIT_A_GAME = NativeBridge.BIT_B; // Arcade A
        final int BIT_B_GAME = NativeBridge.BIT_A; // Arcade B
        final int BIT_C_GAME = NativeBridge.BIT_Y; // Arcade C
        final int BIT_D_GAME = NativeBridge.BIT_X; // Arcade D
        final int BIT_ALL4   = BIT_A_GAME | BIT_B_GAME | BIT_C_GAME | BIT_D_GAME;

        String[] labels = {
                (!turboEnabled || turboMask == 0 ? "✓ " : "   ") + "⏹ 关闭连发",
                (turboEnabled && turboMask == BIT_A_GAME ? "✓ " : "   ") + "⚡ 仅 A 键连发",
                (turboEnabled && turboMask == BIT_B_GAME ? "✓ " : "   ") + "⚡ 仅 B 键连发",
                (turboEnabled && turboMask == BIT_C_GAME ? "✓ " : "   ") + "⚡ 仅 C 键连发",
                (turboEnabled && turboMask == BIT_D_GAME ? "✓ " : "   ") + "⚡ 仅 D 键连发",
                (turboEnabled && turboMask == (BIT_A_GAME | BIT_B_GAME) ? "✓ " : "   ") + "⚡ A + B 键连发",
                (turboEnabled && turboMask == BIT_ALL4 ? "✓ " : "   ") + "⚡ A + B + C + D 全部连发",
                "   ⚙ 自定义多键组合与连发频率..."
        };

        new AlertDialog.Builder(this)
                .setTitle("⚡ 快捷连发选择 (" + describeTurboSummary() + ")")
                .setItems(labels, (d, which) -> {
                    if (which == 0) {
                        turboEnabled = false;
                    } else if (which == 1) {
                        turboEnabled = true;
                        turboMask = BIT_A_GAME;
                    } else if (which == 2) {
                        turboEnabled = true;
                        turboMask = BIT_B_GAME;
                    } else if (which == 3) {
                        turboEnabled = true;
                        turboMask = BIT_C_GAME;
                    } else if (which == 4) {
                        turboEnabled = true;
                        turboMask = BIT_D_GAME;
                    } else if (which == 5) {
                        turboEnabled = true;
                        turboMask = BIT_A_GAME | BIT_B_GAME;
                    } else if (which == 6) {
                        turboEnabled = true;
                        turboMask = BIT_ALL4;
                    } else if (which == 7) {
                        showTurboSettingsDialog();
                        return;
                    }
                    savePrefs();
                    applyControlPrefsToView();
                    Toast.makeText(this,
                            turboEnabled ? ("⚡ 连发已设置: " + describeTurboSummary()) : "连发已关闭",
                            Toast.LENGTH_SHORT).show();
                })
                .setNegativeButton("取消", null)
                .show();
    }

    @Override
    public void onH264ViewportChanged(boolean active, int left, int top, int width, int height) {
        if (h264VideoView == null) return;
        if (!active || width <= 0 || height <= 0) {
            h264VideoView.setVisibility(View.GONE);
            return;
        }
        FrameLayout.LayoutParams lp = new FrameLayout.LayoutParams(width, height);
        lp.leftMargin = left;
        lp.topMargin = top;
        h264VideoView.setLayoutParams(lp);
        if (h264VideoView.getVisibility() != View.VISIBLE) {
            h264VideoView.setVisibility(View.VISIBLE);
        }
        if (h264VideoView.isAvailable() && h264Surface == null) {
            SurfaceTexture st = h264VideoView.getSurfaceTexture();
            if (st != null) {
                h264Surface = new Surface(st);
                gameView.setH264OutputSurface(h264Surface);
            }
        }
    }

    @Override
    public void onCycleLayoutQuick() {
        layoutMode = (layoutMode + 1) % 4;
        savePrefs();
        if ("playing".equals(currentMode)) {
            applyPlayingOrientation();
        }
        applyControlPrefsToView();
        Toast.makeText(this, "📐 布局切换: " + layoutModeName(layoutMode), Toast.LENGTH_SHORT).show();
    }

    @Override
    public void onOpenMenu() {
        boolean isClient = lastStatus.optBoolean("is_client", false);
        String gameTitle = lastStatus.optString("game_title", "游戏中");
        String hudShort = lastStatus.optString("hud_short", "");
        String hudDetail = lastStatus.optString("hud_detail", lastStatus.optString("hud_text", ""));
        int rFps = (gameView != null) ? gameView.getRenderFps() : 0;
        int hz = (gameView != null) ? gameView.getDisplayRefreshHz() : 60;
        String liveSummary = (hudShort.isEmpty() ? "" : (hudShort + " · ")) + rFps + " FPS";

        java.util.List<String> items = new java.util.ArrayList<>();
        items.add("📊 联机状态与帧率 (" + liveSummary + ")");
        items.add(lockOrientation
                ? "🔒 方向已锁定：" + orientationName(lockedOrientationValue) + "（点击解锁）"
                : "🔓 锁定当前屏幕方向（" + orientationName(captureCurrentScreenOrientation()) + "）");
        items.add("📐 折叠屏/直板布局 (" + layoutModeName(layoutMode) + ")");
        items.add("⚡ 连发设置 (" + describeTurboSummary() + ")");
        items.add("🪑 切换座位 (1P~4P / 观战)");
        items.add("✨ 金手指 / 作弊码");
        if (isClient) {
            items.add("🔄 强制与房主重新同步画面");
        } else {
            items.add("🔁 重置游戏");
        }
        items.add("🚪 退出当前游戏返回大厅");

        new AlertDialog.Builder(this)
                .setTitle("菜单 — " + gameTitle)
                .setItems(items.toArray(new String[0]), (d, which) -> {
                    String chosen = items.get(which);
                    if (chosen.startsWith("📊")) {
                        String fullInfo = (hudDetail.isEmpty() ? liveSummary : hudDetail)
                                + "\n真实渲染: " + rFps + " FPS  (" + hz + "Hz 屏)";
                        new AlertDialog.Builder(this)
                                .setTitle("📊 联机状态与帧率")
                                .setMessage(fullInfo)
                                .setPositiveButton("确定", null)
                                .show();
                    } else if (chosen.startsWith("🔒") || chosen.startsWith("🔓")) {
                        setOrientationLockEnabled(!lockOrientation);
                    } else if (chosen.startsWith("📐")) {
                        showLayoutSettingsDialog();
                    } else if (chosen.startsWith("⚡")) {
                        showTurboSettingsDialog();
                    } else if (chosen.startsWith("🪑")) {
                        showSeatDialog();
                    } else if (chosen.startsWith("✨")) {
                        showCheatsDialog(isClient);
                    } else if (chosen.startsWith("🔄")) {
                        NativeBridge.nativeRequestResync();
                        Toast.makeText(this, "已请求房主同步快照", Toast.LENGTH_SHORT).show();
                    } else if (chosen.startsWith("🔁")) {
                        NativeBridge.nativeResetGame();
                    } else if (chosen.startsWith("🚪")) {
                        NativeBridge.nativeLeaveGame();
                    }
                })
                .setNegativeButton("继续游戏", null)
                .show();
    }

    private void showLayoutSettingsDialog() {
        ScrollView sv = new ScrollView(this);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(18), dp(12), dp(18), dp(12));
        sv.addView(box);

        TextView tMode = new TextView(this);
        tMode.setText("选择屏幕显示模式：");
        tMode.setTypeface(Typeface.DEFAULT_BOLD);
        tMode.setPadding(0, 0, 0, dp(6));
        box.addView(tMode);

        final int[] tempMode = {layoutMode};
        final float[] tempSplit = {splitRatio};
        final float[] tempAlpha = {overlayAlpha};

        String[] modeLabels = {
                "🤖 自动识别（折叠展开=上下分屏，直板=横屏悬浮）",
                "📱 折叠分屏掌机（上半屏纯画面 + 下半屏独立手柄）",
                "📲 直板横屏悬浮（全屏画面 + 屏幕虚拟按键）",
                "🎮 纯净全屏（外接蓝牙/USB手柄，隐藏虚拟按键）"
        };
        Button[] modeBtns = new Button[modeLabels.length];
        Runnable refreshModeBtns = () -> {
            for (int i = 0; i < modeBtns.length; i++) {
                modeBtns[i].setBackground(rounded(tempMode[0] == i ? ACCENT : 0xFF2B3048, 8));
            }
        };
        for (int i = 0; i < modeLabels.length; i++) {
            final int idx = i;
            Button b = makeBtn(modeLabels[i], BG_INPUT);
            b.setTextSize(13f);
            b.setGravity(Gravity.START | Gravity.CENTER_VERTICAL);
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT);
            lp.bottomMargin = dp(6);
            b.setOnClickListener(v -> {
                tempMode[0] = idx;
                refreshModeBtns.run();
            });
            modeBtns[i] = b;
            box.addView(b, lp);
        }
        refreshModeBtns.run();

        // Split ratio presets for foldable mode
        TextView tSplit = new TextView(this);
        tSplit.setText("\n折叠分屏上下比例（一半画面 / 一半键盘）：");
        tSplit.setTypeface(Typeface.DEFAULT_BOLD);
        box.addView(tSplit);

        LinearLayout spRow = new LinearLayout(this);
        spRow.setOrientation(LinearLayout.HORIZONTAL);
        spRow.setPadding(0, dp(6), 0, dp(8));
        float[] ratios = {0.46f, 0.50f, 0.55f};
        String[] rLabels = {"大按键 46/54", "对折 50/50", "大画面 55/45"};
        Button[] rBtns = new Button[ratios.length];
        Runnable refreshRatioBtns = () -> {
            for (int i = 0; i < rBtns.length; i++) {
                boolean eq = Math.abs(tempSplit[0] - ratios[i]) < 0.02f;
                rBtns[i].setBackground(rounded(eq ? ACCENT_CYAN : 0xFF2B3048, 8));
                rBtns[i].setTextColor(eq ? 0xFF071318 : Color.WHITE);
            }
        };
        for (int i = 0; i < ratios.length; i++) {
            final int idx = i;
            Button rb = makeBtn(rLabels[i], 0xFF2B3048);
            rb.setTextSize(12f);
            rb.setOnClickListener(v -> {
                tempSplit[0] = ratios[idx];
                refreshRatioBtns.run();
            });
            rBtns[i] = rb;
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, dp(38), 1f);
            if (i < ratios.length - 1) lp.rightMargin = dp(6);
            spRow.addView(rb, lp);
        }
        refreshRatioBtns.run();
        box.addView(spRow);

        // Slab overlay opacity slider
        TextView tAlpha = new TextView(this);
        tAlpha.setText("直板模式虚拟按键不透明度：" + Math.round(tempAlpha[0] * 100) + "%");
        tAlpha.setTypeface(Typeface.DEFAULT_BOLD);
        box.addView(tAlpha);

        SeekBar sbAlpha = new SeekBar(this);
        sbAlpha.setMax(70); // 30%..100%
        sbAlpha.setProgress(Math.round(tempAlpha[0] * 100) - 30);
        sbAlpha.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar seekBar, int progress, boolean fromUser) {
                int pct = 30 + progress;
                tempAlpha[0] = pct / 100f;
                tAlpha.setText("直板模式虚拟按键不透明度：" + pct + "%");
            }
            @Override public void onStartTrackingTouch(SeekBar seekBar) {}
            @Override public void onStopTrackingTouch(SeekBar seekBar) {}
        });
        box.addView(sbAlpha);

        // Explicit orientation lock selector (concrete orientations survive Home/Resume & ignore system auto-rotate!)
        TextView tOri = new TextView(this);
        tOri.setText("\n屏幕方向锁定（不受系统旋转影响，切桌面返回保持不变）：");
        tOri.setTypeface(Typeface.DEFAULT_BOLD);
        box.addView(tOri);

        final boolean[] tempLock = {lockOrientation};
        final int[] tempLockVal = {lockOrientation ? lockedOrientationValue : captureCurrentScreenOrientation()};

        LinearLayout oriRow = new LinearLayout(this);
        oriRow.setOrientation(LinearLayout.HORIZONTAL);
        oriRow.setPadding(0, dp(6), 0, dp(4));
        String[] oriLabels = {"🔓 自动", "🔒 横屏(正)", "🔒 横屏(反)", "🔒 竖屏"};
        int[] oriVals = {
                -999,
                ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE,
                ActivityInfo.SCREEN_ORIENTATION_REVERSE_LANDSCAPE,
                ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        };
        Button[] oriBtns = new Button[oriLabels.length];
        Runnable refreshOriBtns = () -> {
            for (int i = 0; i < oriBtns.length; i++) {
                boolean sel = (i == 0) ? !tempLock[0] : (tempLock[0] && tempLockVal[0] == oriVals[i]);
                oriBtns[i].setBackground(rounded(sel ? ACCENT_WARN : 0xFF2B3048, 8));
                oriBtns[i].setTextColor(sel ? 0xFF1A1205 : Color.WHITE);
            }
        };
        for (int i = 0; i < oriLabels.length; i++) {
            final int idx = i;
            Button ob = makeBtn(oriLabels[i], 0xFF2B3048);
            ob.setTextSize(11.5f);
            ob.setPadding(dp(4), 0, dp(4), 0);
            ob.setOnClickListener(v -> {
                if (idx == 0) {
                    tempLock[0] = false;
                } else {
                    tempLock[0] = true;
                    tempLockVal[0] = oriVals[idx];
                }
                refreshOriBtns.run();
            });
            oriBtns[i] = ob;
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, dp(38), 1f);
            if (i < oriLabels.length - 1) lp.rightMargin = dp(5);
            oriRow.addView(ob, lp);
        }
        refreshOriBtns.run();
        box.addView(oriRow);

        new AlertDialog.Builder(this)
                .setTitle("📐 折叠屏 / 直板屏布局设置")
                .setView(sv)
                .setPositiveButton("保存并生效", (d, w) -> {
                    layoutMode = tempMode[0];
                    splitRatio = tempSplit[0];
                    overlayAlpha = tempAlpha[0];
                    boolean newLock = tempLock[0];
                    boolean lockChanged = (newLock != lockOrientation) || (newLock && tempLockVal[0] != lockedOrientationValue);
                    lockOrientation = newLock;
                    if (lockOrientation) {
                        lockedOrientationValue = tempLockVal[0];
                    }
                    savePrefs();
                    if (lockOrientation) {
                        setRequestedOrientation(lockedOrientationValue);
                    } else if ("playing".equals(currentMode)) {
                        applyPlayingOrientation();
                    } else if (lockChanged) {
                        setRequestedOrientation(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED);
                    }
                    applyControlPrefsToView();
                    lastLobbySignature = "";
                    if (!"playing".equals(currentMode)) {
                        renderLobbyContent();
                    }
                    Toast.makeText(this, "已应用: " + layoutModeName(layoutMode)
                            + (lockOrientation ? "（🔒" + orientationName(lockedOrientationValue) + "）" : ""), Toast.LENGTH_SHORT).show();
                })
                .setNegativeButton("取消", null)
                .show();
    }

    private void showTurboSettingsDialog() {
        ScrollView sv = new ScrollView(this);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(18), dp(12), dp(18), dp(12));
        sv.addView(box);

        final boolean[] tempEnabled = {turboEnabled};
        final int[] tempMask = {turboMask};
        final boolean[] tempAuto = {turboAutoPlatform};
        final int[] tempCustomMs = {turboCustomMs};

        CheckBox cbMaster = new CheckBox(this);
        cbMaster.setText("开启按住连发 (Turbo 总开关)");
        cbMaster.setTypeface(Typeface.DEFAULT_BOLD);
        cbMaster.setChecked(tempEnabled[0]);
        cbMaster.setOnCheckedChangeListener((b, c) -> tempEnabled[0] = c);
        box.addView(cbMaster);

        TextView tKeys = new TextView(this);
        tKeys.setText("\n选择需要连发的按键（按钮右上角会显示 ⚡ 标记）：");
        tKeys.setTypeface(Typeface.DEFAULT_BOLD);
        box.addView(tKeys);

        int[] bits = {
                NativeBridge.BIT_B,
                NativeBridge.BIT_A,
                NativeBridge.BIT_Y,
                NativeBridge.BIT_X,
                NativeBridge.BIT_L,
                NativeBridge.BIT_R
        };
        String[] names = {
                "A 键 (街机A / FC-B / 轻拳)",
                "B 键 (街机B / FC-A / 跳跃)",
                "C 键 (街机C / SFC-Y / 重拳)",
                "D 键 (街机D / SFC-X / 重脚)",
                "E / L 键 (街机5键 / 肩键L)",
                "F / R 键 (街机6键 / 肩键R)"
        };
        CheckBox[] keyCbs = new CheckBox[bits.length];
        for (int i = 0; i < bits.length; i++) {
            final int bit = bits[i];
            CheckBox cb = new CheckBox(this);
            cb.setText(names[i]);
            cb.setChecked((tempMask[0] & bit) != 0);
            cb.setOnCheckedChangeListener((b, checked) -> {
                if (checked) {
                    tempMask[0] |= bit;
                    if (!tempEnabled[0]) {
                        tempEnabled[0] = true;
                        cbMaster.setChecked(true);
                    }
                } else {
                    tempMask[0] &= ~bit;
                }
            });
            keyCbs[i] = cb;
            box.addView(cb);
        }

        // Quick single-key presets row: 仅 A | 仅 B | 仅 C | 仅 D
        LinearLayout singleRow = new LinearLayout(this);
        singleRow.setOrientation(LinearLayout.HORIZONTAL);
        singleRow.setPadding(0, dp(4), 0, dp(6));
        int[] singleBits = {NativeBridge.BIT_B, NativeBridge.BIT_A, NativeBridge.BIT_Y, NativeBridge.BIT_X};
        String[] singleLabels = {"仅 A", "仅 B", "仅 C", "仅 D"};
        for (int i = 0; i < singleBits.length; i++) {
            final int sb = singleBits[i];
            Button btnS = makeBtn(singleLabels[i], 0xFF2B3048);
            btnS.setTextSize(12f);
            btnS.setOnClickListener(v -> {
                tempMask[0] = sb;
                tempEnabled[0] = true;
                cbMaster.setChecked(true);
                for (int k = 0; k < bits.length; k++) keyCbs[k].setChecked((tempMask[0] & bits[k]) != 0);
            });
            LinearLayout.LayoutParams slp = new LinearLayout.LayoutParams(0, dp(36), 1f);
            if (i < singleBits.length - 1) slp.rightMargin = dp(5);
            singleRow.addView(btnS, slp);
        }
        box.addView(singleRow);

        // Quick combo select buttons
        LinearLayout qRow = new LinearLayout(this);
        qRow.setOrientation(LinearLayout.HORIZONTAL);
        qRow.setPadding(0, 0, 0, dp(10));
        Button bAll4 = makeBtn("全选 A~D", 0xFF2B3048);
        bAll4.setTextSize(12f);
        bAll4.setOnClickListener(v -> {
            tempMask[0] = NativeBridge.BIT_B | NativeBridge.BIT_A | NativeBridge.BIT_Y | NativeBridge.BIT_X;
            tempEnabled[0] = true;
            cbMaster.setChecked(true);
            for (int i = 0; i < bits.length; i++) keyCbs[i].setChecked((tempMask[0] & bits[i]) != 0);
        });
        Button bAB = makeBtn("仅 A + B", 0xFF2B3048);
        bAB.setTextSize(12f);
        bAB.setOnClickListener(v -> {
            tempMask[0] = NativeBridge.BIT_B | NativeBridge.BIT_A;
            tempEnabled[0] = true;
            cbMaster.setChecked(true);
            for (int i = 0; i < bits.length; i++) keyCbs[i].setChecked((tempMask[0] & bits[i]) != 0);
        });
        Button bClr = makeBtn("全清/关", 0xFF3E2438);
        bClr.setTextSize(12f);
        bClr.setOnClickListener(v -> {
            tempMask[0] = 0;
            tempEnabled[0] = false;
            cbMaster.setChecked(false);
            for (CheckBox c : keyCbs) c.setChecked(false);
        });
        LinearLayout.LayoutParams qLp1 = new LinearLayout.LayoutParams(0, dp(36), 1f);
        qLp1.rightMargin = dp(6);
        LinearLayout.LayoutParams qLp2 = new LinearLayout.LayoutParams(0, dp(36), 1f);
        qLp2.rightMargin = dp(6);
        qRow.addView(bAll4, qLp1);
        qRow.addView(bAB, qLp2);
        qRow.addView(bClr, new LinearLayout.LayoutParams(0, dp(36), 0.8f));
        box.addView(qRow);

        // Cadence section (mirrors desktop keymap.rs)
        String activeCore = lastStatus.optString("core_id", "");
        TextView tRate = new TextView(this);
        tRate.setText("连发频率控制（与电脑端同步精度，防吞键）：");
        tRate.setTypeface(Typeface.DEFAULT_BOLD);
        box.addView(tRate);

        CheckBox cbAuto = new CheckBox(this);
        cbAuto.setText("按平台核心自动推荐最佳频率\n→ " + recommendedTurboLabel(activeCore));
        cbAuto.setChecked(tempAuto[0]);
        box.addView(cbAuto);

        TextView tSlider = new TextView(this);
        Runnable updateSliderLabel = () -> {
            double hz = 1000.0 / Math.max(33, tempCustomMs[0]);
            tSlider.setText(String.format(Locale.US,
                    "自定义连发周期：%d ms（约 %.1f 次/秒）%s",
                    tempCustomMs[0], hz, tempAuto[0] ? " [自动模式已接管]" : ""));
        };
        updateSliderLabel.run();
        tSlider.setPadding(0, dp(6), 0, dp(4));
        box.addView(tSlider);

        SeekBar sbMs = new SeekBar(this);
        sbMs.setMax(350 - 33);
        sbMs.setProgress(Math.max(0, Math.min(350 - 33, tempCustomMs[0] - 33)));
        sbMs.setEnabled(!tempAuto[0]);
        sbMs.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener() {
            @Override public void onProgressChanged(SeekBar seekBar, int progress, boolean fromUser) {
                tempCustomMs[0] = 33 + progress;
                updateSliderLabel.run();
            }
            @Override public void onStartTrackingTouch(SeekBar seekBar) {}
            @Override public void onStopTrackingTouch(SeekBar seekBar) {}
        });
        box.addView(sbMs);

        cbAuto.setOnCheckedChangeListener((b, checked) -> {
            tempAuto[0] = checked;
            sbMs.setEnabled(!checked);
            updateSliderLabel.run();
        });

        // Quick speed preset pills
        LinearLayout pRow = new LinearLayout(this);
        pRow.setOrientation(LinearLayout.HORIZONTAL);
        pRow.setPadding(0, dp(6), 0, 0);
        int[] presetMs = {50, 67, 100, 133};
        String[] presetLbl = {"极速50", "FC 67", "街机100", "稳健133"};
        for (int i = 0; i < presetMs.length; i++) {
            final int ms = presetMs[i];
            Button pb = makeBtn(presetLbl[i], 0xFF2B3048);
            pb.setTextSize(11.5f);
            pb.setOnClickListener(v -> {
                tempAuto[0] = false;
                cbAuto.setChecked(false);
                tempCustomMs[0] = ms;
                sbMs.setEnabled(true);
                sbMs.setProgress(ms - 33);
                updateSliderLabel.run();
            });
            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(0, dp(36), 1f);
            if (i < presetMs.length - 1) lp.rightMargin = dp(4);
            pRow.addView(pb, lp);
        }
        box.addView(pRow);

        new AlertDialog.Builder(this)
                .setTitle("⚡ 连发设置 (Turbo)")
                .setView(sv)
                .setPositiveButton("保存并生效", (d, w) -> {
                    turboEnabled = tempEnabled[0];
                    turboMask = tempMask[0];
                    turboAutoPlatform = tempAuto[0];
                    turboCustomMs = tempCustomMs[0];
                    savePrefs();
                    applyControlPrefsToView();
                    lastLobbySignature = "";
                    Toast.makeText(this, "连发设置已保存: " + describeTurboSummary(), Toast.LENGTH_SHORT).show();
                })
                .setNegativeButton("取消", null)
                .show();
    }

    private void showSeatDialog() {
        int maxP = Math.max(2, Math.min(4, lastStatus.optInt("max_players", 4)));
        String[] opts = new String[maxP + 1];
        for (int i = 0; i < maxP; i++) opts[i] = (i + 1) + "P 玩家座位";
        opts[maxP] = "👀 观战模式";

        new AlertDialog.Builder(this)
                .setTitle("选择游戏座位")
                .setItems(opts, (d, which) -> {
                    int seat = (which >= maxP) ? -1 : which;
                    NativeBridge.nativeRequestSeat(seat);
                })
                .show();
    }

    private void showCheatsDialog(boolean isClient) {
        LinearLayout wrap = new LinearLayout(this);
        wrap.setOrientation(LinearLayout.VERTICAL);
        wrap.setPadding(dp(18), dp(10), dp(18), dp(10));

        JSONArray cheats = lastStatus.optJSONArray("cheats");
        if (cheats == null || cheats.length() == 0) {
            TextView tv = new TextView(this);
            tv.setText(isClient ? "当前房间没有启用的金手指（由房主控制）" : "暂无金手指，可点击下方「添加金手指」");
            wrap.addView(tv);
        } else {
            for (int i = 0; i < cheats.length(); i++) {
                JSONObject c = cheats.optJSONObject(i);
                if (c == null) continue;
                final int idx = i;
                CheckBox cb = new CheckBox(this);
                cb.setText(c.optString("description", "Cheat") + " [" + c.optString("code", "") + "]");
                cb.setChecked(c.optBoolean("enabled", false));
                cb.setEnabled(!isClient);
                cb.setOnCheckedChangeListener((b, checked) -> NativeBridge.nativeToggleCheat(idx, checked));
                wrap.addView(cb);
            }
        }

        AlertDialog.Builder b = new AlertDialog.Builder(this)
                .setTitle("✨ 金手指列表")
                .setView(wrap)
                .setNegativeButton("关闭", null);
        if (!isClient) {
            b.setPositiveButton("➕ 添加金手指", (d, w) -> showAddCheatDialog());
        }
        b.show();
    }

    private void showAddCheatDialog() {
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setPadding(dp(18), dp(10), dp(18), dp(10));

        EditText etDesc = new EditText(this);
        etDesc.setHint("名称（例如：无限血）");
        EditText etCode = new EditText(this);
        etCode.setHint("代码（例如：01FF1000 或 GameGenie）");
        box.addView(etDesc);
        box.addView(etCode);

        new AlertDialog.Builder(this)
                .setTitle("添加金手指 (联机自动同步给全员)")
                .setView(box)
                .setPositiveButton("添加并启用", (d, w) -> {
                    String desc = etDesc.getText().toString().trim();
                    String code = etCode.getText().toString().trim();
                    if (!code.isEmpty()) {
                        NativeBridge.nativeAddCheat(desc.isEmpty() ? code : desc, code);
                    }
                })
                .setNegativeButton("取消", null)
                .show();
    }

    // ---- Low-latency AudioTrack thread ----

    private void startAudioThread() {
        if (audioRunning) return;
        audioRunning = true;
        audioThread = new Thread(() -> {
            final int sampleRate = 48000;
            int minBuf = AudioTrack.getMinBufferSize(
                    sampleRate,
                    AudioFormat.CHANNEL_OUT_STEREO,
                    AudioFormat.ENCODING_PCM_16BIT);
            int bufSize = Math.max(minBuf * 2, 4096);
            AudioTrack track = null;
            try {
                track = new AudioTrack.Builder()
                        .setAudioAttributes(new AudioAttributes.Builder()
                                .setUsage(AudioAttributes.USAGE_GAME)
                                .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                                .build())
                        .setAudioFormat(new AudioFormat.Builder()
                                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                                .setSampleRate(sampleRate)
                                .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                                .build())
                        .setBufferSizeInBytes(bufSize)
                        .setTransferMode(AudioTrack.MODE_STREAM)
                        .build();
                track.play();
                short[] pcm = new short[1024];
                while (audioRunning) {
                    if (!isPlayingScreen) {
                        try { Thread.sleep(30); } catch (InterruptedException ignored) {}
                        continue;
                    }
                    int pulled = NativeBridge.nativePullAudio(pcm);
                    if (pulled > 0) {
                        track.write(pcm, 0, pulled, AudioTrack.WRITE_BLOCKING);
                    } else {
                        try { Thread.sleep(4); } catch (InterruptedException ignored) {}
                    }
                }
            } catch (Throwable ignored) {
            } finally {
                if (track != null) {
                    try { track.stop(); } catch (Throwable ignored) {}
                    try { track.release(); } catch (Throwable ignored) {}
                }
            }
        }, "LanRetro-Audio");
        audioThread.start();
    }

    private void stopAudioThread() {
        audioRunning = false;
        if (audioThread != null) {
            try { audioThread.join(400); } catch (InterruptedException ignored) {}
            audioThread = null;
        }
    }
}
