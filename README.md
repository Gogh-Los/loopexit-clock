<p align="center">
  <img src="assets/logo-rounded.png" alt="LoopExit logo" width="120">
</p>

<h1 align="center">LoopExit</h1>

LoopExit 是一个 Windows 桌面小窗，用 Rust 和 Win32 显示本地时钟、日期和久坐倒计时。界面用逐像素透明度、渐变和高光绘制玻璃效果，桌面背景直接透过面板。[Win32 分层窗口](https://learn.microsoft.com/en-us/windows/win32/winmsg/window-features#layered-windows)

## 使用

- 启动后默认置顶，并开始 45 分钟专注。拖动面板空白处移动窗口，右上角图钉切换置顶，减号隐藏到通知区域。
- 点击齿轮进入设置。专注和休息默认分别为 45 分钟和 5 分钟，可拖动滑块按整分钟调节，范围为 1–180 分钟。两侧按钮和使用 Tab 选中滑块后的方向键均每次增减一分钟。秒钟显示、提示音和开机自启动也在这里设置，提示音可试听。保存后偏好保留到下次启动。修改当前计时阶段的时长会重开该阶段的计时。
- 专注进度从左向右增加。到期后发送一次系统通知，点击「我已起身」开始休息。休息进度从满格向左收回，结束后自动进入下一轮专注，也可提前结束休息。
- 点击全屏或按 F11，在当前显示器全屏显示黑灰配色的翻页时钟。小窗、设置和全屏中的文字和数字均使用微软雅黑。按 Esc 或双击空白处恢复小窗。小窗和全屏可通过右键或 F10 打开菜单。
- 隐藏后点击通知区域图标恢复窗口。系统睡眠或休眠期间不计时。还可用 --minutes 50 临时指定启动时的专注间隔，范围为 1–180 分钟。
- 开机自启动通过当前用户的 Windows 登录启动项运行。如果移动 EXE，重新开启一次自启动以更新路径。

## 构建和发布

发布目标为 Windows 11 x64，使用 `x86_64-pc-windows-msvc`。构建需要 Rust 1.88 或更高、MSVC x64 C++ 工具和 Windows SDK。首次构建需要 Cargo 下载锁定的两个 crate（`windows-sys` 和它依赖的 `windows-link`）。

```powershell
.\scripts\release.ps1
```

脚本采用单个 Cargo 构建任务，在临时目录中执行完整链接时优化，结束后清理本次构建的中间文件。成功后输出 `target\dist\loopexit-clock.exe` 的大小、构建耗时和 SHA-256。发布时可直接分发 EXE。VC 运行库已静态链接，其余导入项由 Windows 提供。程序图标会嵌入 EXE，运行时无需单独分发图标文件；界面使用系统字体。

```powershell
cargo fmt --all -- --check
cargo test --locked --target x86_64-pc-windows-msvc
cargo clippy --locked --all-targets --target x86_64-pc-windows-msvc -- -D warnings
```

本地时间由 `GetLocalTime` 读取。久坐截止时间由 `QueryUnbiasedInterruptTimePrecise` 计算，计时消息只用于唤醒 UI。可见时按秒更新，并在数字翻页时短暂增加刷新频率。隐藏后只保留到期唤醒。DPI 变化时重建位图和字体，平时复用绘制缓冲区。退出时释放窗口、消息定时器、通知区域图标、菜单和 GDI 资源。

## 本机测量

此前在 Windows 构建 26300、Rust 1.100.1、MSVC x64 上测量了全屏渲染。当时依赖已下载，从空构建目录生成的 EXE 为 302,592 字节，耗时 4.82 秒。全屏缓存当前和上一张数字卡片的位图，只让有变化的卡片和底部状态进入重绘。退出全屏后释放这些位图。

同一台机器开启秒钟，全屏各采样约 20 秒。旧版进程累计用时 0.67 秒 CPU，工作集 63.4 MiB，私有内存 37.1 MiB。新版累计用时 0.38 秒 CPU，工作集 75.6 MiB，私有内存 47.8 MiB。每版各采样一次，CPU 时间和实际显示帧率是不同指标。

