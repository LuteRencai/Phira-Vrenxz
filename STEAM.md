# Steam（Steamworks）接入说明

PC 端（`Phira-Vrenxz-main`）已经接上 Steamworks，安卓 / iOS 构建完全不受影响：
`steam` 是可选 feature，并且实现全部锁在 `cfg(all(target_os = "windows", feature = "steam"))` 里，
其它平台调用的是同名空函数。

## 用到的接口

| 位置 | 作用 |
| --- | --- |
| `Phira-Vrenxz/src/steam.rs` | 初始化、回调泵、富状态、成就、统计、上报 |
| `Phira-Vrenxz/src/lib.rs::quad_main` | 开窗前 `steam::init()`，退出时 `steam::shutdown()` |
| `Phira-Vrenxz/src/scene/song.rs::on_result` | 一局结束后上报成绩 / 全连 / 全完美 |
| `Phira-Vrenxz/src/scene/song.rs::enter` | 进谱面时设置「正在游玩 xxx」富状态 |

## AppID

按顺序解析：`PHIRA_STEAM_APP_ID` → `SteamAppId`（Steam 客户端启动时注入）→
exe 同目录 / 当前目录 `steam_appid.txt` → 兜底 `480`（Valve 的 Spacewar，仅开发测试用）。

正式上架时把 `steam_appid.txt` 里的 `480` 改成自己的 AppID，或者直接从 Steam 客户端启动游戏。
初始化失败（Steam 没开、没登录、没买这款游戏）时不会崩，只在日志里打一条 warn，游戏按无 Steam 模式继续跑。

## 必须随包分发的文件

- `steam_api64.dll`（构建时从 `steamworks-sys` 的 redistributable 里复制到 exe 同目录）
- `steam_appid.txt`

## 需要在 Steamworks 后台创建的同名条目

统计（Stats，整型；`stat_best_accuracy` 为浮点）：

- `stat_plays_total`
- `stat_full_combos`
- `stat_all_perfect`
- `stat_best_score`
- `stat_best_accuracy`

成就（Achievements）：

- `ACH_FIRST_CLEAR` 完成任意一首谱面
- `ACH_FULL_COMBO` 全连
- `ACH_ALL_PERFECT` 全完美（判定准确率 ≥ 99.99%）
- `ACH_TEN_PLAYS` 累计游玩 10 局
- `ACH_HUNDRED_PLAYS` 累计游玩 100 局

富状态需要一条本地化 token `#Status_Playing`（内容用 `{#chart}` 引用曲名）和 `#Status_MainMenu`。

## 代码里还能直接调的接口

```rust
crate::steam::available();            // Steam 是否真的连上了
crate::steam::steam_name();           // 当前 Steam 昵称
crate::steam::unlock("ACH_XXX");      // 手动解锁某个成就
crate::steam::open_overlay();         // 代码里拉 Steam overlay（等同 Shift+Tab）
crate::steam::set_playing("曲名");     // 改富状态
```
