# LanRetro — 全平台零配置局域网复古联机模拟器（Windows / macOS / Android 折叠屏 & 直板机）

基于 **Rust + Libretro API** 打造的跨平台局域网联机复古游戏模拟器，原生支持 **Windows (x64)**、**macOS (Apple Silicon arm64)**、**Android (arm64 折叠屏分屏掌机 + 直板横屏悬浮)** 四端无缝互通！

> 原 `Lemuroid-fold` 代码与历史提交已完整备份保留在 [`legacy-lemuroid-fold`](../../tree/legacy-lemuroid-fold) 分支。

---

## ✨ 核心特性

### 🌐 跨平台零配置局域网联机（Windows ↔ macOS ↔ Android ↔ Android）
- **局域网自动发现**：多网卡定向广播 + 组播 + 同网段主动扫描，开房即被同 Wi-Fi / 局域网内其他电脑和手机自动发现，也支持手动 IP 直连。
- **缺 ROM 自动增量拉取**：客户端本地没有房主游戏时，自动按 SHA-256 增量拉取 ROM、多轨光盘（`.cue` / `.m3u`）、街机 BIOS（`neogeo.zip` / `pgm.zip` 等）及拆分父包，直接落盘到用户设定的 ROM 目录对应模拟器子文件夹。
- **低延迟帧同步 + 确定性回滚 + 中途热加入（Late Join）**：
  - `UDP + TCP_NODELAY` 双通道无损同步，彻底杜绝手机 Wi-Fi 偶发丢包导致的漏键或画面分叉。
  - 每 60 帧双向 CRC32 状态核验，发现偏差自动无感校准（手机端仅在左上角轻闪极简小图标，不弹窗遮挡画面）。
  - 房主打到一半，好友可随时空降 2P / 3P / 4P 投币出战或观战；掉线自动清键释放座位。

### 📱 Android 折叠屏 & 直板机双形态深度优化
- **折叠屏分屏掌机模式（展开自动启用）**：
  - 上半屏 **100% 纯净无遮挡游戏画面**（默认 50/50 精准对齐折痕，支持 46/54、50/50、55/45 调节及悬停模式）。
  - 中缝铰链功能条：`投币` / `开始` / `⚡连发` / `📐布局` / `☰菜单`。
  - 下半屏独立街机手柄区：大尺寸 8 向摇杆 + 弧形 `A / B / C / D` + `E(L) / F(R)`。
- **直板机全屏悬浮模式（直板机 / 折叠外屏自动启用）**：横屏全屏 + 可调透明度虚拟按键 + 自适应防遮挡顶部状态条。
- **街机级拇指滚压组合键**：支持单指多键掩码 + 触控面积 + 相邻键桥接带，按住 `A` 时拇指放平滚压 `B` 可稳定同时触发 **`A+B` 保险大招**（且开启连发时自动保护组合键不被连发脉冲打断）。
- **外部游戏目录直读直写**：支持直接选择手机外部 ROM 文件夹（免复制、不占双倍空间），按 ROM 文件夹横向分类筛选、支持收藏与历史记录。

### 🎮 全平台统一操控体验
- **内置 18 个黄金 Libretro 核心**：覆盖街机（`FBNeo` / `FBA2012` / `MAME 2003-Plus` / `MAME 2010`）、FC/NES、SFC/SNES、MD/32X、GBA/GB/GBC、PCE、PS1、NDS、NGP、WonderSwan、Atari 2600。
- **与电脑端一致的精细连发（Turbo）**：支持 `A / B / C / D / E(L) / F(R)` 单键独立勾选连发、按核心自动匹配最佳频率（FC `67ms`、街机/16位机 `100ms`、PS1/NDS `133ms`）以及 `33~350ms` 自定义调速。
- **金手指联机同步**：主机统一开关 `.cht` / 手动金手指并实时同步到所有客户端。
- **⭐ 收藏游戏 & 🕒 历史游戏**：电脑与手机均支持一键收藏、游玩历史记录及中英文街机名自动识别。

---

## 🛠 构建指南

### 1. Windows (x64)
```powershell
# 拉取 18 个 Windows x64 Libretro 核心
.\scripts\fetch_cores.ps1 -SkipHeavyMame

# 编译并打包绿色便携版（输出到 dist\lanretro-win64\）
.\scripts\package_portable.ps1
```

### 2. macOS (Apple Silicon arm64)
```bash
# 拉取 18 个 macOS arm64 核心并打包签名 LanRetro.app
bash scripts/package_macos.sh
```

### 3. Android (arm64 APK，内置全套 18 核心)
需要安装 Android SDK (API 35 + Build-Tools 35) 与 NDK 27，并配置 `rustup target add aarch64-linux-android` 与 `android/native/.cargo/config.toml`（指向本机 NDK `aarch64-linux-android24-clang`）：
```powershell
# 1. 下载 18 个 Android arm64-v8a 核心
.\scripts\fetch_cores_android.ps1

# 2. 编译 Rust JNI + Java + 打包签名 APK（输出到 dist\lanretro-android-arm64.apk）
.\scripts\build_android_apk.ps1
```

---

## ⌨ 桌面端默认键位（支持可视化自由改键 & 蓝牙/USB 手柄）
| 功能 | 默认按键 |
| --- | --- |
| 方向 | `W / S / A / D` |
| 投币 / Select | `1` |
| 开始 / Start | `2` |
| 街机 A / B / C / D | `J / K / U / I` |
| 5/6 键（L / R） | `O / L` |
| 游戏内菜单 / 全屏 | `ESC` / `F11` |
