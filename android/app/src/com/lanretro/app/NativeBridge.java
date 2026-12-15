package com.lanretro.app;

public final class NativeBridge {
    static {
        System.loadLibrary("lanretro_android");
    }

    // RetroPad bit flags (match libretro RETRO_DEVICE_ID_JOYPAD_*)
    public static final int BIT_B      = 1 << 0;  // Arcade A (desktop J)
    public static final int BIT_Y      = 1 << 1;  // Arcade C (desktop U)
    public static final int BIT_SELECT = 1 << 2;  // Coin (desktop 1)
    public static final int BIT_START  = 1 << 3;  // Start (desktop 2)
    public static final int BIT_UP     = 1 << 4;
    public static final int BIT_DOWN   = 1 << 5;
    public static final int BIT_LEFT   = 1 << 6;
    public static final int BIT_RIGHT  = 1 << 7;
    public static final int BIT_A      = 1 << 8;  // Arcade B (desktop K)
    public static final int BIT_X      = 1 << 9;  // Arcade D (desktop I)
    public static final int BIT_L      = 1 << 10; // Arcade E / L (desktop O)
    public static final int BIT_R      = 1 << 11; // Arcade F / R (desktop L)

    public static native void nativeInit(String nativeLibDir, String dataDir, String defaultNick);
    public static native String nativeGetStatusJson();
    public static native void nativeTriggerScan();
    public static native void nativeRefreshGames();
    public static native void nativeSetNickname(String nick);
    public static native void nativeSetDisplayMode(int mode);
    public static native void nativeSetNetplayMode(int mode);
    public static native void nativeSetH264Capable(boolean supported);
    public static native boolean nativeIsStreamClient();
    public static native boolean nativeIsH264StreamClient();
    public static native int nativeGetHostH264Flags();
    public static native void nativePushH264Encoded(long frame, int width, int height, float aspect, boolean isKeyframe, byte[] nalBytes);
    public static native byte[] nativePopH264Unit(int[] outMeta);
    public static native void nativeRequestH264Idr();
    public static native void nativeSetCustomRomDir(String dirPath);
    public static native void nativeToggleFavorite(String romPath, String coreId);
    public static native void nativeStartLocalGame(String romPath, String coreId, boolean hostLan, String roomName);
    public static native void nativeJoinRoom(String hostIp, int port, String roomLabel);
    public static native void nativeLeaveGame();
    public static native long nativeGetTargetFrameTimeNs();
    public static native long nativeStepFrame(int inputMask, int turboMask, int turboIntervalMs);
    public static native int nativeCopyFrameArgb(int[] dst);
    public static native int nativePullAudio(short[] dst);
    public static native void nativeRequestSeat(int seat);
    public static native void nativeResetGame();
    public static native void nativeRequestResync();
    public static native void nativeAddCheat(String desc, String code);
    public static native void nativeToggleCheat(int index, boolean enabled);
}
