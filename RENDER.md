# 谱面渲染

把谱面以自动游玩（Autoplay）方式离线渲染成视频，移植自 Phi Recorder 的
“离屏 MSAA → 逐帧读回 → ffmpeg 编码”流程，渲染的是本工程的 prpr 实机画面。

## 命令行

```powershell
# 1920x1080 / 60fps / 有音乐和打击音
.\Phira-Vrenxz-main.exe --render <谱面目录或 .pez/.zip> --output out.mp4

# 1080p120，指定质量
... --render <chart> -o out.mp4 --fps 120 --width 1920 --height 1080 --crf 16

# 只渲染前 30 秒、不要音频
... --render <chart> -o out.mp4 --end 30 --no-audio
```

参数：

- `--render <chart>`：谱面目录，或 `.pez` / `.zip`
- `-o, --output`：输出 mp4；不传时写到 `recordings/<谱面名>_<时间>.mp4`
- `--fps`：默认 60
- `-w/--width`、`-h/--height`：默认 1920×1080
- `--crf`：x264 质量，默认 18
- `--preset`：x264 preset，默认 veryfast
- `--end`：只渲染到指定秒数
- `--no-audio`：不混入音乐/打击音

## 游戏内

谱面详情页底部右侧有“渲染”按钮。点击后会启动一个隐藏的渲染子进程，
完成后输出到 `recordings/`，父窗口继续正常游玩。

渲染从谱面时间轴 0 秒开始，不包含游玩前 0.7 秒的开场动画；音乐、打击音和
note 共用同一条 `chart.offset` 时间轴，避免音画错位。

## 依赖

需要 `ffmpeg` 在 `PATH` 中（包含 libx264 与 aac）。渲染期间不依赖声卡，
音乐与 click/drag/flick 打击音会离线混成 WAV 后交给 ffmpeg。

渲染进度写在输出文件同目录的 `<输出名>.render.log`。
