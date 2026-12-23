# 开发指南

## 环境要求

- **通用**：Rust 工具链（`stable`）
- **Windows Server / Client**：MSVC 工具链、Windows 10/11 SDK（含 `rc.exe`）
- **Android**：Android SDK（API 35 / Build-Tools 35.0.0）、NDK r27c、JDK 17、`rustup target add aarch64-linux-android`
- **HarmonyOS**：DevEco Studio SDK（6.0.0 / API 20）、`ohrs`、`hvigorw`、`ohpm`
- **iOS / iPadOS**：macOS、Xcode、`rustup target add aarch64-apple-ios`

## 构建命令

所有构建产物统一输出至根目录 `release/`，默认版本号为 `0.2.2`（可通过 `-Version` 覆盖）。

### Windows Server

```powershell
.\scripts\build-win-server.ps1 -Version 0.2.2
```

产物：`release/PLS-0.2.2.exe`

### Windows Client

```powershell
.\scripts\build-win-client.ps1 -Version 0.2.2
```

产物：`release/PLC-0.2.2.exe`

### Android (arm64)

```powershell
.\scripts\build-android.ps1 -Version 0.2.2
```

附加 `-Install` 可直接通过 `adb` 安装。产物：`release/PLC-0.2.2.apk`

### HarmonyOS (arm64)

```powershell
.\scripts\build-ohos.ps1 -Version 0.2.2
```

附加 `-HdcTarget 192.168.11.1:34885` 可自动推送到设备下载目录。产物：`release/PLC-0.2.2.hap`

### iOS / iPadOS (arm64)

在 macOS 上构建二进制：

```bash
./scripts/build-ios-lib.sh
```

完整未签名 `.ipa` 打包流程见 `.github/workflows/release.yml`。

## 测试与网络环境模拟

执行全套弱网丢包、断链重连、四人赛事并发选图与单文件启动测试：

```powershell
.\scripts\test-stability.ps1
```

启动独立的本地网络损伤代理（用于对真实 `PLC` 与 `PLS` 注入延迟、抖动、丢包阻塞、限速与周期断链）：

```powershell
.\scripts\test-stability.ps1 -StartLiveProxy -Listen 127.0.0.1:29583 -Target 127.0.0.1:29483 -LatencyMs 60 -JitterMs 40 -LossPct 20 -BandwidthKbps 256 -DropEveryMs 15000 -BlackoutMs 2500
```

## 架构说明

- `core/prpr` 通过 Cargo feature 隔离两端：
  - `server`：启用 PLD / PLT / PLM、Spout2、SMTC、`weblive` 与 `rephi` 离线渲染，不依赖 `apps/client-core`。
  - `client`：仅保留客户端联机发送与渲染逻辑，剔除全部服务端模块。
- Windows 两端编译时将所需 `assets/` 以 zstd 压缩内嵌进 `.exe`，运行时无需外挂 `assets/` 目录。
- Windows 运行数据与日志目录相互隔离，支持同机同时启动 Server 与 Client：
  - Server：`%APPDATA%\PhiraLive\server`
  - Client：`%APPDATA%\PhiraLive\client`
