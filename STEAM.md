# Steam（Steamworks）接入说明

PC 端（`Phira-Vrenxz-main`）已经接上 Steamworks，安卓 / iOS 构建完全不受影响：
`steam` 是可选 feature，实现全部锁在 `cfg(all(target_os = "windows", feature = "steam"))`，
其它平台调用的是同名空函数。

## 组成

| 位置 | 作用 |
| --- | --- |
| `Phira-Vrenxz/src/steam.rs` | Steam 初始化、回调泵、富状态、统计、成就推送 |
| `Phira-Vrenxz/src/achievement.rs` | 1.3.1~1.3.15fix 成绩系统的移植版（20 个成就、阈值、反作弊难度校验、`data/achievements.json`） |
| `Phira-Vrenxz/src/lib.rs::quad_main` | 开窗前 `steam::init()`；`the_main` 里 `achievement::reconcile_steam()` |
| `Phira-Vrenxz/src/scene/song.rs::on_result` | 结算时 `steam::on_song_result` + `achievement::record_play` |
| `Phira-Vrenxz/src/data.rs` | 收藏夹增删/改写后 `achievement::set_favorites_count` |

进度文件沿用老结构 `data/achievements.json`（`stats` + `progress`），老玩家的存档读完直接生效；
之前离线解锁的成就，下次启动会由 `reconcile_steam()` 一次性补推给 Steam。

## AppID

解析顺序：`PHIRA_STEAM_APP_ID` → `SteamAppId`（Steam 客户端启动时注入）→
exe 同目录 / 当前目录 `steam_appid.txt` → 兜底 `480`（Spacewar，开发测试用）。
初始化失败（Steam 没开、没登录、没买这款游戏）只打一条 warn，游戏按无 Steam 模式继续跑。

随包必须有 `steam_api64.dll` 与 exe 同目录。

## 需要在 Steamworks 后台创建的成就（20 条）

API 名、中英文名与描述如下，控制台语言填中文、其它语言填英文即可。

| API 名 | 中文名 | 英文名 | 条件 | 中文描述 | 英文描述 | 图标序号 |
| --- | --- | --- | --- | --- | --- | --- |
| `ACH_FIRST_PLAY` | 开门红 | Good Start | 完成 1 首 | 完成第一首谱面 | Complete your first chart | 16 |
| `ACH_PLAY_10` | 渐入佳境 | Getting Better | 累计 10 首 | 累计完成10首谱面 | Complete 10 charts total | 17 |
| `ACH_PLAY_50` | 乐此不疲 | Can't Stop Playing | 累计 50 首 | 累计完成50首谱面 | Complete 50 charts total | 9 |
| `ACH_PLAY_100` | 百曲斩 | Chart Slayer | 累计 100 首 | 累计完成100首谱面 | Complete 100 charts total | 4 |
| `ACH_SCORE_A` | 小试牛刀 | First Steps | 任意谱面 ≥800000 | 任意谱面达到A级（800000分） | Reach Rank A (800000 points) on any chart | 18 |
| `ACH_SCORE_S` | 技惊四座 | Impressive | 任意谱面 ≥960000 | 任意谱面达到S级（960000分） | Reach Rank S (960000 points) on any chart | 10 |
| `ACH_SCORE_PHI` | φ之境界 | Realm of φ | 任意谱面 1000000 | 任意谱面达到满分（1000000分） | Reach full score (1000000 points) on any chart | 1 |
| `ACH_ACC_99` | 百发百中 | Perfect Aim | 任意谱面准确率 ≥99% | 任意谱面准确率达到99% | Reach 99% accuracy on any chart | 11 |
| `ACH_FC_1` | 一气呵成 | Flawless | 首次全连 | 首次达成全连 | Achieve your first Full Combo | 12 |
| `ACH_FC_10` | 行云流水 | Smooth Flow | 累计 10 次全连 | 累计10次全连 | Achieve 10 Full Combos total | 5 |
| `ACH_CLEAR_HD` | 初出茅庐 | Beginner's Luck | 完成 HD 1 首 | 完成一首HD难度谱面 | Clear an HD difficulty chart | 19 |
| `ACH_CLEAR_IN` | 如鱼得水 | In the Zone | 完成 IN 1 首 | 完成一首IN难度谱面 | Clear an IN difficulty chart | 13 |
| `ACH_CLEAR_AT` | 登峰造极 | Peak Performer | 完成 AT 1 首 | 完成一首AT难度谱面 | Clear an AT difficulty chart | 6 |
| `ACH_CLEAR_HD_10` | 水滴石穿 | Persistence Pays | 完成 HD 10 首 | 完成10首HD难度谱面 | Clear 10 HD difficulty charts | 14 |
| `ACH_CLEAR_IN_10` | 久经沙场 | Battle-Tested | 完成 IN 10 首 | 完成10首IN难度谱面 | Clear 10 IN difficulty charts | 7 |
| `ACH_CLEAR_IN_25` | 身经百战 | Veteran | 完成 IN 25 首 | 完成25首IN难度谱面 | Clear 25 IN difficulty charts | 8 |
| `ACH_CLEAR_AT_5` | 夜不能寐 | Sleepless Nights | 完成 AT 5 首 | 完成5首AT难度谱面 | Clear 5 AT difficulty charts | 2 |
| `ACH_FAV_1` | 心有所属 | First Favorite | 收藏 1 首 | 收藏第一首谱面 | Favorite your first chart | 20 |
| `ACH_FAV_10` | 满载而归 | Collector | 收藏 10 首 | 收藏10首谱面 | Favorite 10 charts | 15 |
| `ACH_FAV_50` | 富可敌国 | Curator | 收藏 50 首 | 收藏50首谱面 | Favorite 50 charts | 3 |

图标序号对应老版本的 `assets/achievements_icon/{序号}.png`（`Many_achievements.png` 是“同时解锁多个”的汇总图），
1.3.3PRO 里这套图被清掉了，要用的话从 `Release_version_1315fix` 里取回来再上传到 Steamworks。

难度计数沿用老版本的反作弊规则：EZ 1-7 / HD 3-12 / IN 6-15 / AT 13-16.9，
标签与数值不在同一区间（比如 HD 标成 16.9）就不计数；联网谱面优先用服务端给的难度与等级。

## 统计（Stats）

| API 名 | 类型 | 含义 |
| --- | --- | --- |
| `stat_plays_total` | int | 累计游玩局数 |
| `stat_best_score` | int | 历史最高分 |
| `stat_best_accuracy` | float | 历史最高准确率（0~1） |

## 富状态

配两条本地化 token：`#Status_Playing`（内含 `{#chart}`）与 `#Status_MainMenu`。
进谱面写 `steam_display = #Status_Playing` 且 `chart = 曲名`，结算后清回主菜单。

## 代码里能直接调的接口

```rust
crate::steam::available();            // Steam 是否连上
crate::steam::steam_name();           // 当前 Steam 昵称
crate::steam::unlock("ACH_XXX");      // 手动解锁
crate::steam::open_overlay();         // 拉 overlay（等同 Shift+Tab）
crate::steam::set_playing("曲名");     // 富状态

crate::achievement::record_play(score, level, difficulty, accuracy, full_combo, authority);
crate::achievement::sync_favorites(); // 收藏数已变更时手动同步
crate::achievement::recheck();        // 重判一遍
crate::achievement::stats_snapshot(); // (plays, best_score, best_acc, fc, hd, in, at, fav)
```
