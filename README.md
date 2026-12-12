<p align="center">
  <img src="assets/logo-rounded.png" alt="LoopExit logo" width="120">
</p>

<h1 align="center">LoopExit</h1>

LoopExit 是一个 Windows 桌面时钟，提供日期、久坐提醒和全屏翻页时钟。小窗采用半透明玻璃样式，可以置顶或隐藏到通知区域。

## 运行

发布目标为 Windows 11 x64。获取 `loopexit-clock.exe` 后，双击即可运行。发布版已静态链接 Visual C++ 运行库，程序图标已嵌入 EXE。运行时只需 Windows 自带的系统组件和字体，无需安装 Rust、PowerShell 7 或 Visual C++ Redistributable。

## 使用

- 启动后默认置顶，点击「开始专注」或按空格开始 45 分钟专注。拖动面板空白处移动窗口，右上角图钉切换置顶，减号隐藏到通知区域。
- 点击齿轮进入设置。专注和休息默认分别为 45 分钟和 5 分钟，可拖动滑块按整分钟调节，范围为 1–180 分钟。两侧按钮和使用 Tab 选中滑块后的方向键均每次增减一分钟。秒钟显示、提示音和开机自启动也在这里设置，提示音可试听。保存后偏好保留到下次启动。修改当前计时阶段的时长会重开该阶段的计时。
- 专注进度从左向右增加。到期后发送一次系统通知，点击「我已起身」开始休息。休息进度从满格向左收回，也可点击「提前结束休息」。休息结束后，点击「开始专注」或按空格开始下一轮倒计时。
- 点击全屏或按 F11，在当前显示器显示翻页时钟。按 Esc 或双击空白处恢复小窗。小窗和全屏可通过右键或 F10 打开菜单。
- 隐藏后点击通知区域图标恢复窗口。系统睡眠或休眠期间不计时。也可在 PowerShell 中运行 `.\loopexit-clock.exe --minutes 50`，临时指定本次启动的专注间隔，范围为 1–180 分钟。
- 开机自启动通过当前用户的 Windows 登录启动项运行。如果移动 EXE，重新开启一次自启动以更新路径。

## 从源码构建

### 构建依赖

- Rust 1.88 或更高版本（含 Cargo），目标为 `x86_64-pc-windows-msvc`。通过 rustup 安装时，可用 `rustup target add x86_64-pc-windows-msvc` 补齐目标。
- Visual Studio 或 Visual Studio Build Tools。安装「使用 C++ 的桌面开发」工作负载，并确认包含 MSVC x64 工具和 Windows SDK。Windows SDK 提供构建图标资源所需的 `rc.exe`。
- Cargo 依赖由 `Cargo.lock` 锁定。`windows-sys` 0.61.2 是调用 Win32 API 的直接依赖，`windows-link` 0.2.1 是它的传递依赖。未缓存时，Cargo 会自动从 crates.io 下载。

### 开发运行

在配置了 x64 工具的 Visual Studio Developer PowerShell 中，进入仓库根目录执行以下命令。若当前终端找不到 `rc.exe`，可将环境变量 `RC` 设为 Windows SDK 中 `rc.exe` 的完整路径。

```powershell
cargo run --locked --target x86_64-pc-windows-msvc
```

### 生成发布版

在仓库根目录用 PowerShell 7 运行以下命令。脚本在 `RC` 未设置且 `PATH` 中找不到 `rc.exe` 时，会尝试从已安装的 Windows SDK 中查找。

```powershell
# 在项目根目录
.\scripts\release.ps1
```

生成的 `target\dist\loopexit-clock.exe` 可单独分发。脚本会输出文件大小、构建耗时与 SHA-256。

### 测试与代码检查

使用与开发运行相同的构建环境。如果通过 rustup 安装 Rust，可用 `rustup component add rustfmt clippy` 安装格式检查和静态检查所需的组件。

```powershell
cargo fmt --all -- --check
cargo test --locked --target x86_64-pc-windows-msvc
cargo clippy --locked --all-targets --target x86_64-pc-windows-msvc -- -D warnings
```

## TODO: Bugs & Features
### Features:
- [ ] 考虑时钟和倒计时的主次，进而调整显示的主次
- [ ] 多种提示音
- [x] ~~时间截止通知样式（现使用win默认通知）~~ `2026-12-12`
- [ ] 时间进度条环绕进行
- [ ] 记录每天专注、活动次数，生成可视化图表
- [x] ~~长按最小化为退出键~~ `2026-12-12`
- [ ] 版本更新推送
### Bugs:
- [x] ~~结束休息后会自动开始专注时间倒计时~~ `2026-12-12`
- [x] ~~启动后自动开始倒计时~~ `2026-12-12`
- [x] ~~全屏读秒换页卡顿掉帧~~ `2026-12-12`
