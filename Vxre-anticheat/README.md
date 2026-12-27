# Vxre反作弊（Phira-Vrenxz 反作弊独立进程版）

`Phira-Vrenxz/src/anticheat.rs` + `ban.rs` 的**外部进程**版本：反作弊不再跑在游戏进程里，
而是一个独立 exe（`Vxre反作弊.exe`），**无控制台窗口、常驻后台、通知区一个原生托盘图标**，
附着到游戏进程做跨进程检测，命中后锁死 + 上报。

判据、机器码算法、封禁缓存格式、上报签名协议全部与游戏内版本**逐字对齐**，
所以服务器和游戏本体的 ban 逻辑不需要任何改动。

## 判据与节奏

| 判据 | 周期 | 说明 |
| --- | --- | --- |
| 调试器附加 | 0.5 s | `CheckRemoteDebuggerPresent` |
| 代码段页属性 | 2 s | `VirtualQueryEx` 扫目标 `.text`，出现 RW/RWX 即命中（CE 打补丁必须改页属性） |
| 代码段完整性 | 2 s | 远程读 `.text` 做 FNV-1a，连续两次与基线不一致才判 |
| 硬件断点 | 10 s | 挂起目标线程读 DR0–DR3（CE「找出是什么改写了地址」的痕迹） |
| 内存修改工具进程 | 5 s | cheatengine / artmoney / mhs / tsearch / processhacker 等 |
| 可疑模块 | 20 s | 目标进程模块表，系统目录/exe 目录/已签名/常见 overlay 之外的 DLL 命中 |

命中后：

1. 写游戏数据目录 `vxre_anticheat_hit.txt`（证据留档）；
2. 写 `ban_state.json`（`banned/permanent/reason` 与游戏 `BanCache` 同构，`reason` 就是
   `使用作弊工具修改内存`，游戏启动读缓存时识别为本地作弊锁，离线也进不去；
   `state_at` 继承旧缓存，后台解封（服务器 `state_at` 变大）仍能落到客户端）；
3. `TerminateProcess` 结束游戏进程；
4. 签名后 `POST {服务器}/device/report`：`{machine, platform, version, cheat, sig}`，
   `sig = sha256("PhiraVrenxz::anticheat::v1::2026" | machine | cheat)`，服务器侧永久封禁。

## 后台形态（ACE 那种）

- exe 子系统是 `windows`：双击 / 被游戏拉起都**不弹黑框**；
- 单实例：`Local\VxreAntiCheat-v1` 互斥体，已经有了就退出（若带 `--launch` 会把游戏照样拉起，交给后台实例接手）；
- 默认**常驻**：拉起的那局游戏退出后自己不退，等下一局出现再自动附着；
  要老行为（游戏关了自己也关）加 `--exit-with-game`；
- 托盘：原生 `Shell_NotifyIconW` + 标准 Win32 弹出菜单，右键：守护状态 / 打开日志 / 打开数据目录 / 退出；
  不想要托盘用 `--no-tray`（纯后台静默）；
- 日志：先落 exe 同目录 `vxre_anticheat.log`，定位到游戏 `data` 后切到 `data/vxre_anticheat.log`；
- 图标 / 版本信息：`icon.ico`（由 `G:\Vxre_Icon.png` 生成 16/32/48/64/128/256 多尺寸）由 `build.rs`
  用 `embed-resource` 编进 exe，属性里能看到「Vxre反作弊 / 1.3.32」。

## 构建

```powershell
cargo build -p vxre-anticheat --release
# 产物: target/release/Vxre反作弊.exe
```

## 用法

**启动器模式**（推荐，反作弊自己拉起游戏，会给子进程设 `PHIRA_NO_ANTICHEAT=1`
避免进程内反作弊双跑）：

```powershell
Vxre反作弊.exe --launch "Phira-Vrenxz-main.exe"
# 或位置参数写法，后面跟的参数原样转给游戏
Vxre反作弊.exe "Phira-Vrenxz-main.exe" --some-game-arg
```

**守护已经在跑的游戏**（不设 `PHIRA_NO_ANTICHEAT` 时游戏内置反作弊也在跑，
两边会各自上报一次，界面无影响，但建议只留一边）：

```powershell
Vxre反作弊.exe --target Phira-Vrenxz-main,phira
```

**自测 / 排障**（这些模式会自动分配控制台）：

```powershell
Vxre反作弊.exe --once                      # 单轮扫描并打印每项判据结果，不封禁
Vxre反作弊.exe --console                   # 后台跑但同时开个控制台看输出
Vxre反作弊.exe --dry-run                   # 守护模式但命中只记日志
Vxre反作弊.exe --verbose                   # 每 10 秒打印心跳
Vxre反作弊.exe --no-hwbp                   # 跳过硬件断点检测（该检测会短暂挂起游戏线程）
Vxre反作弊.exe --data-dir "F:\...\data"    # 手动指定数据目录
```

环境变量：`PHIRA_NO_ANTICHEAT=1` 关闭本进程；`PHIRA_ANTICHEAT_DRYRUN=1` 干跑；
`PHIRA_ANTICHEAT_FORCE=1` 附着后立刻自触发一次命中（验证封禁链路）；
`PHIRA_BAN_SERVER=<url>` 临时覆盖服务器地址（默认 `https://frp-web.com:54768`）。

## 注意

- 只支持 Windows；ARM64 上跳过硬件断点判据（调试寄存器模型不同）。
- 目标是 32 位（WOW64）进程时，64 位反作弊读不到它的线程上下文，硬件断点判据会静默跳过
  （不会误报，只是这一项失效）。
- 附着游戏进程可能受游戏进程安全级别影响，失败会打日志并重试。
- 反作弊进程本身被杀掉不会自动重启（默认常驻只保证「游戏关了还守着」），
  需要开机自启/看护时由启动器或计划任务拉起。
- 单实例互斥体在 `Local\` 命名空间下，同一个登录会话内只允许一个 Vxre反作弊。
