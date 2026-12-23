# Phira Live

基于 [Phira](https://github.com/TeamFlos/phira)（v0.8.3）衍生的音游客户端与直播/赛事套件，由 **MINI OpenSource** 维护，**kaokao221** 负责开发。

## 组成

- **PLS（Phira Live Server，Windows）**：单文件接收端与导播台，包含画面合成（PL / PLT / PLM）、Spout2 推流、多设备赛事同步、网页监看（`:29488`）、SMTC 广播与离线视频渲染。
- **PLC（Phira Live Client，Windows / Android / HarmonyOS / iOS）**：本地谱面客户端，支持局域网直连 PLS、默认 / Phigros / 课题模式判定与赛事模式。

## 发布产物

| 平台 | 文件名 | 说明 |
| :--- | :--- | :--- |
| Windows Server | `PLS-<version>.exe` | 单文件可执行程序 |
| Windows Client | `PLC-<version>.exe` | 单文件可执行程序 |
| Android (arm64) | `PLC-<version>.apk` | 已使用调试证书签名 |
| HarmonyOS (arm64) | `PLC-<version>.hap` | 未签名 HAP，需自行签名安装 |
| iOS / iPadOS (arm64) | `PLC-<version>.ipa` | 未签名 IPA，需自签或巨魔安装 |

## 目录结构

```text
├── apps/
│   ├── client-core/   # 四端共用客户端核心
│   ├── client-win/    # Windows 单文件客户端
│   └── server-win/    # Windows 单文件服务端
├── core/              # prpr 核心引擎与辅助 crate
├── platforms/         # Android / HarmonyOS / iOS 平台壳
├── scripts/           # 本地构建脚本
├── assets/            # 共享资源
└── vendor/            # 修改后的 miniquad 与 sasa
```

## 开发与构建

参见 [DEVELOPMENT.md](DEVELOPMENT.md) 与 [CHANGELOG.md](CHANGELOG.md)。

## 协议与声明

本项目遵循 [GPL-3.0](LICENSE) 协议，基于 `TeamFlos/phira`（v0.8.3）衍生，与 Phira 官方、南京鸽游网络有限公司及《Phigros》官方无关联。
