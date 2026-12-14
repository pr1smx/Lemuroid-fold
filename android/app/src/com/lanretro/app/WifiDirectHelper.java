package com.lanretro.app;

import android.Manifest;
import android.annotation.SuppressLint;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.PackageManager;
import android.net.wifi.WifiManager;
import android.net.wifi.WpsInfo;
import android.net.wifi.p2p.WifiP2pConfig;
import android.net.wifi.p2p.WifiP2pDevice;
import android.net.wifi.p2p.WifiP2pDeviceList;
import android.net.wifi.p2p.WifiP2pGroup;
import android.net.wifi.p2p.WifiP2pInfo;
import android.net.wifi.p2p.WifiP2pManager;
import android.os.Build;
import android.os.Looper;

import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/**
 * Zero-dependency Android Wi-Fi Direct (P2P) manager for offline face-to-face netplay
 * (no Wi-Fi router and no cellular data needed — similar to PSP Ad-Hoc direct link).
 */
public final class WifiDirectHelper {

    public interface Listener {
        void onDirectStateChanged();
        void onDirectPeersUpdated(List<WifiP2pDevice> peers);
        void onDirectMessage(String msg, boolean isError);
    }

    private final Context appCtx;
    private final Listener listener;
    private WifiP2pManager manager;
    private WifiP2pManager.Channel channel;
    private boolean receiverRegistered = false;

    public volatile boolean p2pEnabled = false;
    public volatile boolean discovering = false;
    public volatile boolean groupFormed = false;
    public volatile boolean isGroupOwner = false;
    public volatile String groupOwnerIp = "";
    public volatile String groupSsid = "";
    public volatile String groupPassphrase = "";
    public volatile int connectedClients = 0;
    public volatile String statusText = "未开启（无需路由器/流量，两台手机直接面对面互联）";
    private final List<WifiP2pDevice> peers = new ArrayList<>();

    private final BroadcastReceiver receiver = new BroadcastReceiver() {
        @Override
        @SuppressLint("MissingPermission")
        public void onReceive(Context context, Intent intent) {
            if (intent == null || intent.getAction() == null) return;
            String action = intent.getAction();
            if (WifiP2pManager.WIFI_P2P_STATE_CHANGED_ACTION.equals(action)) {
                int state = intent.getIntExtra(WifiP2pManager.EXTRA_WIFI_STATE, -1);
                p2pEnabled = (state == WifiP2pManager.WIFI_P2P_STATE_ENABLED);
                if (!p2pEnabled) {
                    clearGroupState("请先打开手机 Wi-Fi 开关（无需连路由器）");
                }
                listener.onDirectStateChanged();
            } else if (WifiP2pManager.WIFI_P2P_PEERS_CHANGED_ACTION.equals(action)) {
                if (manager != null && channel != null && hasRequiredPermissions()) {
                    try {
                        manager.requestPeers(channel, peerListListener);
                    } catch (Throwable ignored) {
                    }
                }
            } else if (WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION.equals(action)) {
                if (manager != null && channel != null) {
                    try {
                        manager.requestConnectionInfo(channel, connectionInfoListener);
                    } catch (Throwable ignored) {
                    }
                }
            } else if (WifiP2pManager.WIFI_P2P_DISCOVERY_CHANGED_ACTION.equals(action)) {
                int dState = intent.getIntExtra(WifiP2pManager.EXTRA_DISCOVERY_STATE,
                        WifiP2pManager.WIFI_P2P_DISCOVERY_STOPPED);
                discovering = (dState == WifiP2pManager.WIFI_P2P_DISCOVERY_STARTED);
                listener.onDirectStateChanged();
            }
        }
    };

    private final WifiP2pManager.PeerListListener peerListListener = new WifiP2pManager.PeerListListener() {
        @Override
        public void onPeersAvailable(WifiP2pDeviceList peerList) {
            List<WifiP2pDevice> list = new ArrayList<>();
            if (peerList != null && peerList.getDeviceList() != null) {
                list.addAll(peerList.getDeviceList());
            }
            // Sort active Group Owners (Hosts) to the top so clients spot the host immediately
            Collections.sort(list, (a, b) -> {
                boolean ao = a.isGroupOwner();
                boolean bo = b.isGroupOwner();
                if (ao != bo) return ao ? -1 : 1;
                String an = a.deviceName != null ? a.deviceName : "";
                String bn = b.deviceName != null ? b.deviceName : "";
                return an.compareToIgnoreCase(bn);
            });
            synchronized (peers) {
                peers.clear();
                peers.addAll(list);
            }
            listener.onDirectPeersUpdated(list);
            listener.onDirectStateChanged();
        }
    };

    private final WifiP2pManager.ConnectionInfoListener connectionInfoListener = new WifiP2pManager.ConnectionInfoListener() {
        @Override
        @SuppressLint("MissingPermission")
        public void onConnectionInfoAvailable(WifiP2pInfo info) {
            if (info == null || !info.groupFormed) {
                if (groupFormed) {
                    clearGroupState("面对面直连已断开");
                    listener.onDirectStateChanged();
                }
                return;
            }
            groupFormed = true;
            isGroupOwner = info.isGroupOwner;
            if (info.groupOwnerAddress != null && info.groupOwnerAddress.getHostAddress() != null) {
                groupOwnerIp = info.groupOwnerAddress.getHostAddress();
            } else {
                groupOwnerIp = "192.168.49.1";
            }
            discovering = false;
            if (isGroupOwner) {
                statusText = "直连主机已就绪 · IP: " + groupOwnerIp;
            } else {
                statusText = "已面对面直连到主机 · IP: " + groupOwnerIp;
            }
            if (manager != null && channel != null && hasRequiredPermissions()) {
                try {
                    manager.requestGroupInfo(channel, groupInfoListener);
                } catch (Throwable ignored) {
                }
            }
            listener.onDirectStateChanged();
        }
    };

    private final WifiP2pManager.GroupInfoListener groupInfoListener = new WifiP2pManager.GroupInfoListener() {
        @Override
        public void onGroupInfoAvailable(WifiP2pGroup group) {
            if (group == null) return;
            groupSsid = group.getNetworkName() != null ? group.getNetworkName() : "";
            groupPassphrase = group.getPassphrase() != null ? group.getPassphrase() : "";
            connectedClients = group.getClientList() != null ? group.getClientList().size() : 0;
            if (isGroupOwner) {
                statusText = "直连主机已就绪 · IP: " + groupOwnerIp + " · 已连入 " + connectedClients + " 台设备";
            } else {
                String ownerName = (group.getOwner() != null && group.getOwner().deviceName != null)
                        ? group.getOwner().deviceName : "主机";
                statusText = "已直连至 " + ownerName + " (" + groupOwnerIp + ")";
            }
            listener.onDirectStateChanged();
        }
    };

    public WifiDirectHelper(Context context, Listener listener) {
        this.appCtx = context.getApplicationContext();
        this.listener = listener;
        try {
            this.manager = (WifiP2pManager) appCtx.getSystemService(Context.WIFI_P2P_SERVICE);
            if (this.manager != null) {
                this.channel = this.manager.initialize(appCtx, Looper.getMainLooper(), null);
            }
        } catch (Throwable ignored) {
        }
        registerReceiver();
    }

    private void registerReceiver() {
        if (receiverRegistered || manager == null || channel == null) return;
        IntentFilter f = new IntentFilter();
        f.addAction(WifiP2pManager.WIFI_P2P_STATE_CHANGED_ACTION);
        f.addAction(WifiP2pManager.WIFI_P2P_PEERS_CHANGED_ACTION);
        f.addAction(WifiP2pManager.WIFI_P2P_CONNECTION_CHANGED_ACTION);
        f.addAction(WifiP2pManager.WIFI_P2P_DISCOVERY_CHANGED_ACTION);
        try {
            if (Build.VERSION.SDK_INT >= 33) {
                appCtx.registerReceiver(receiver, f, Context.RECEIVER_NOT_EXPORTED);
            } else {
                appCtx.registerReceiver(receiver, f);
            }
            receiverRegistered = true;
        } catch (Throwable ignored) {
        }
    }

    public boolean isSupported() {
        return manager != null && channel != null;
    }

    public boolean isWifiRadioOn() {
        try {
            WifiManager wm = (WifiManager) appCtx.getSystemService(Context.WIFI_SERVICE);
            return wm != null && wm.isWifiEnabled();
        } catch (Throwable ignored) {
            return true;
        }
    }

    public static String[] requiredPermissions() {
        if (Build.VERSION.SDK_INT >= 33) {
            return new String[] { Manifest.permission.NEARBY_WIFI_DEVICES };
        }
        return new String[] { Manifest.permission.ACCESS_FINE_LOCATION };
    }

    public boolean hasRequiredPermissions() {
        for (String perm : requiredPermissions()) {
            if (appCtx.checkSelfPermission(perm) != PackageManager.PERMISSION_GRANTED) {
                return false;
            }
        }
        return true;
    }

    public List<WifiP2pDevice> getPeersSnapshot() {
        synchronized (peers) {
            return new ArrayList<>(peers);
        }
    }

    /** Refreshes existing group/connection state if already connected before opening the app. */
    @SuppressLint("MissingPermission")
    public void refreshState() {
        if (!isSupported() || !hasRequiredPermissions()) return;
        try {
            manager.requestConnectionInfo(channel, connectionInfoListener);
        } catch (Throwable ignored) {
        }
    }

    /** Host mode: creates a deterministic Wi-Fi Direct Group Owner at 192.168.49.1. */
    @SuppressLint("MissingPermission")
    public void startHostGroup() {
        if (!isSupported()) {
            listener.onDirectMessage("当前设备不支持 Wi-Fi Direct 面对面直连", true);
            return;
        }
        if (!isWifiRadioOn()) {
            listener.onDirectMessage("请先打开手机 Wi-Fi 开关（无需连接路由器，仅需开启无线芯片）", true);
            return;
        }
        statusText = "正在建立面对面直连通道...";
        listener.onDirectStateChanged();

        manager.requestGroupInfo(channel, existing -> {
            if (existing != null && existing.isGroupOwner()) {
                // Already hosting a Wi-Fi Direct group!
                manager.requestConnectionInfo(channel, connectionInfoListener);
                groupInfoListener.onGroupInfoAvailable(existing);
                listener.onDirectMessage("📡 面对面直连主机已就绪！现在去游戏库开房，另一台手机直连即可", false);
                return;
            }
            Runnable doCreate = () -> manager.createGroup(channel, new WifiP2pManager.ActionListener() {
                @Override
                public void onSuccess() {
                    statusText = "面对面直连主机已创建，正在获取本机地址...";
                    listener.onDirectMessage("📡 面对面直连已建立！去「游戏库」开房，好友搜设备直连即可", false);
                    listener.onDirectStateChanged();
                    manager.requestConnectionInfo(channel, connectionInfoListener);
                }

                @Override
                public void onFailure(int reason) {
                    clearGroupState("建立面对面直连失败: " + reasonToText(reason));
                    listener.onDirectMessage("建立面对面直连失败: " + reasonToText(reason), true);
                    listener.onDirectStateChanged();
                }
            });

            if (existing != null) {
                manager.removeGroup(channel, new WifiP2pManager.ActionListener() {
                    @Override public void onSuccess() { doCreate.run(); }
                    @Override public void onFailure(int r) { doCreate.run(); }
                });
            } else {
                doCreate.run();
            }
        });
    }

    /** Client mode: scans nearby phones advertising Wi-Fi Direct. */
    @SuppressLint("MissingPermission")
    public void startPeerDiscovery() {
        if (!isSupported()) {
            listener.onDirectMessage("当前设备不支持 Wi-Fi Direct 面对面直连", true);
            return;
        }
        if (!isWifiRadioOn()) {
            listener.onDirectMessage("请先打开手机 Wi-Fi 开关（无需连接路由器，仅需开启无线芯片）", true);
            return;
        }
        discovering = true;
        statusText = "正在搜索附近面对面设备...";
        listener.onDirectStateChanged();
        manager.discoverPeers(channel, new WifiP2pManager.ActionListener() {
            @Override
            public void onSuccess() {
                manager.requestPeers(channel, peerListListener);
            }

            @Override
            public void onFailure(int reason) {
                discovering = false;
                statusText = "搜索失败: " + reasonToText(reason);
                listener.onDirectMessage("搜索附近设备失败: " + reasonToText(reason), true);
                listener.onDirectStateChanged();
            }
        });
    }

    /** Client connects to the selected Host phone via Push-Button (PBC) Wi-Fi Direct. */
    @SuppressLint("MissingPermission")
    public void connectToPeer(WifiP2pDevice device) {
        if (!isSupported() || device == null || device.deviceAddress == null) return;
        WifiP2pConfig config = new WifiP2pConfig();
        config.deviceAddress = device.deviceAddress;
        config.wps.setup = WpsInfo.PBC;
        config.groupOwnerIntent = 0; // Prefer joining Host's group (keeps Host at 192.168.49.1)

        String name = device.deviceName != null && !device.deviceName.isEmpty()
                ? device.deviceName : device.deviceAddress;
        statusText = "正在直连到 " + name + "（若对方弹窗请点允许）...";
        listener.onDirectStateChanged();

        manager.connect(channel, config, new WifiP2pManager.ActionListener() {
            @Override
            public void onSuccess() {
                listener.onDirectMessage("正在与 " + name + " 建立直连，请稍候...", false);
            }

            @Override
            public void onFailure(int reason) {
                statusText = "连接 " + name + " 失败: " + reasonToText(reason);
                listener.onDirectMessage("直连失败: " + reasonToText(reason), true);
                listener.onDirectStateChanged();
            }
        });
    }

    /** Cleanly closes the current Wi-Fi Direct group or pending discovery. */
    @SuppressLint("MissingPermission")
    public void disconnect() {
        if (!isSupported()) return;
        try {
            manager.stopPeerDiscovery(channel, null);
        } catch (Throwable ignored) {
        }
        try {
            manager.cancelConnect(channel, null);
        } catch (Throwable ignored) {
        }
        try {
            manager.removeGroup(channel, new WifiP2pManager.ActionListener() {
                @Override
                public void onSuccess() {
                    clearGroupState("已断开面对面直连");
                    listener.onDirectMessage("已断开面对面直连", false);
                    listener.onDirectStateChanged();
                }

                @Override
                public void onFailure(int reason) {
                    clearGroupState("未开启（无需路由器/流量，两台手机直接面对面互联）");
                    listener.onDirectStateChanged();
                }
            });
        } catch (Throwable ignored) {
            clearGroupState("未开启（无需路由器/流量，两台手机直接面对面互联）");
            listener.onDirectStateChanged();
        }
    }

    public void destroy() {
        if (receiverRegistered) {
            try {
                appCtx.unregisterReceiver(receiver);
            } catch (Throwable ignored) {
            }
            receiverRegistered = false;
        }
        if (groupFormed && isSupported()) {
            try {
                manager.removeGroup(channel, null);
            } catch (Throwable ignored) {
            }
        }
    }

    public String getSignature() {
        return p2pEnabled + "|" + discovering + "|" + groupFormed + "|" + isGroupOwner
                + "|" + groupOwnerIp + "|" + groupSsid + "|" + connectedClients + "|" + statusText;
    }

    private void clearGroupState(String msg) {
        groupFormed = false;
        isGroupOwner = false;
        discovering = false;
        groupOwnerIp = "";
        groupSsid = "";
        groupPassphrase = "";
        connectedClients = 0;
        statusText = msg;
    }

    public static String deviceStatusLabel(int status) {
        switch (status) {
            case WifiP2pDevice.AVAILABLE:   return "可连接";
            case WifiP2pDevice.INVITED:     return "邀请中";
            case WifiP2pDevice.CONNECTED:   return "已连接";
            case WifiP2pDevice.FAILED:      return "连接失败";
            case WifiP2pDevice.UNAVAILABLE: return "不可用";
            default:                        return "未知";
        }
    }

    private static String reasonToText(int reason) {
        switch (reason) {
            case WifiP2pManager.P2P_UNSUPPORTED: return "设备不支持 Wi-Fi Direct";
            case WifiP2pManager.BUSY:            return "系统 Wi-Fi 芯片正忙，请 2 秒后重试";
            default:                             return "操作失败（请确认 Wi-Fi 与定位开关已开启）";
        }
    }
}
