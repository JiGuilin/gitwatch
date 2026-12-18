# GitWatch · git 仓库更新监视

<p align="center"><img src="assets/logo-256.png" width="112" alt="GitWatch logo"></p>

> Windows 桌面端小工具：定时检查一批 git 仓库（GitHub / Gitee / GitLab / 任意远程）有没有新提交，
> 有更新就在屏幕角落弹窗提醒，可一键更新，全程留日志。Rust + eframe/egui，单文件 exe。

[![ci](https://github.com/JiGuilin/gitwatch/actions/workflows/ci.yml/badge.svg)](https://github.com/JiGuilin/gitwatch/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/JiGuilin/gitwatch?sort=semver)](https://github.com/JiGuilin/gitwatch/releases)
[![license](https://img.shields.io/github/license/JiGuilin/gitwatch)](LICENSE)
[![stars](https://img.shields.io/github/stars/JiGuilin/gitwatch)](https://github.com/JiGuilin/gitwatch/stargazers)
[![issues](https://img.shields.io/github/issues/JiGuilin/gitwatch)](https://github.com/JiGuilin/gitwatch/issues)
![platform](https://img.shields.io/badge/platform-Windows-0078d4)
![rust](https://img.shields.io/badge/rust-1.80%2B-orange)

## 功能

- **两种添加方式**
  - 远程 URL：用 `git ls-remote` 比对远程 HEAD，**不占磁盘**，只告诉你「有没有新提交」
  - 本地已 clone 的目录：`git fetch` 后统计 `HEAD..origin/<branch>` 的落后/领先提交数
  - 拖拽添加：把文件夹拖进窗口即可；拖入普通目录会自动扫描其中所有 git 仓库
  - 一键扫描：左栏「扫描目录」按「扫描深度」（默认 3 层）递归批量添加
- **Git / SVN 双支持**：本地工作副本按 `.git` / `.svn` 自动识别（添加时可手动指定），SVN 用 `svn info` 比对本地与远程版本号
- **界面与主题**：紧凑浅色桌面界面，支持跟随系统 / 浅色 / 深色；无边框一体化自绘标题栏
  （品牌、版本号、操作按钮与窗口控制，支持拖动、双击最大化、边缘缩放）；
  底部状态栏实时显示检查 / Star 进度、项目数量、更新 / 失败数、下次检查时间和 GitHub API 限流提示；
  支持 Esc 关闭浮窗、Ctrl+F 聚焦筛选
- **定时检查**：默认 30 分钟，可设 0 = 只手动；支持启动时立即检查一次
- **后台常驻**：托盘图标 + 菜单（显示主界面 / 立即检查 / 退出）；关闭窗口默认隐藏到托盘
- **开机自启**：写入 HKCU 的 Run 注册表项，带 `--background` 启动
- **自定义弹窗**：四角位置、宽度、显示时长、最多列几项、开关；设置页可直接发测试通知
- **一键更新**：`git pull`，策略可选 `--ff-only` / `--rebase` / `--no-rebase`，输出写进日志；
  只对本地存在且落后/分叉的项目可用，批量更新期间按钮保持禁用
- **操作状态**：列表用自绘图标区分已是最新 / 落后 / 领先 / 失败 / 分叉 / 未知，执行中显示加载指示；
  后台任务进行中相关操作按钮禁用，整批结束才恢复；Star、版本列表、日志与提交翻译独立执行，
  不阻塞检查和更新
- **列表与排序**：整行点选（手型光标、悬停/选中底色）；右键菜单可置顶、复制名称 / 路径 / 远程地址；
  排序支持 添加顺序 / 名称 / 远程更新时间 / Star 数 / 落后提交数 / 最近检查，可切换升降序，置顶项永远在最前；
  全部 / 本地 / URL 筛选标签等宽等距，数量显示在底部状态栏
- **Star 数**：GitHub / Gitee / GitLab 项目按需读取远程 Star（6 小时冷却），列表显示 1.2k 简写；
  手动「立即检查」、批量检查或详情「检查此项目」会顺带补齐缺失 / 过期 Star，详情「刷新」强制重读；
  设置页「★ 补齐」可一次性补全所有项目并显示进度；触发 API 限流后全局暂停 60 分钟并跨重启保留
- **详情页**：Git 提交记录 / SVN 版本日志（含完整提交说明）与该项目日志分页查看；支持克隆到本地、删除本地文件夹（二次确认、不进回收站）；
  发布版本优先读 Releases API，限流或失败时自动降级为 Git 标签列表
- **设置页**：定时检查 / 通知 / Git 行为 / 外观与数据 四个分页，每项带说明，支持「恢复本页默认」
- **日志**：界面内按项目/关键字过滤、复制、打开文件，可开关自动滚动；同时落盘
- **适配国内网络**：「忽略 git 代理」开关（失效的 `http.proxy` 会让 fetch 直接失败）、镜像前缀（如 `https://gh-proxy.com/`）

## 截图

![GitWatch 主界面](docs/screenshot.png)

![GitWatch 界面截图](docs/screenshot-2.png)

## 下载

最新版在 [Releases](https://github.com/JiGuilin/gitwatch/releases) 页面，下载 `gitwatch.exe` 双击即可运行：单文件、免安装，配置存在 `%APPDATA%\GitWatch`。

程序内也能看版本列表：设置 → 外观与数据 → 「版本与下载」，列出已发布的版本（标签、日期、exe 体积），点「下载」直接打开对应版本。

## 构建与运行

需要 Rust 1.80+（MSVC 工具链）、git；监控 SVN 项目额外需要 svn 命令行客户端。

    git clone https://github.com/JiGuilin/gitwatch.git
    cd gitwatch
    cargo build --release
    .	argetelease\gitwatch.exe

调试构建带控制台，方便看输出：

    cargo run -- --selftest
    cargo run -- --check

## 命令行参数

| 参数 | 作用 |
|---|---|
| （无） | 启动图形界面 |
| `--background` / `-b` | 启动后隐藏主窗口，只在托盘/后台运行（开机自启用它） |
| `--check` | 无界面检查一遍所有启用项目并打印结果，适合任务计划程序 |
| `--selftest` | 自检：配置读写、git 可用性、项目列表（不联网检查） |
| `--help` | `--scan <dir>` | 扫描目录下所有 git 仓库并打印，不写入配置 |
| 用法 |

## 数据位置

| 内容 | 路径 |
|---|---|
| 配置 | `%APPDATA%GitWatchconfig.json` |
| 日志 | `%APPDATA%GitWatchlogsgitwatch.log` |
| 默认克隆目录 | `%APPDATA%GitWatchepos`（设置里可改） |

## 行为说明

- 本地项目检查 = `git fetch` 后统计提交差异，**不会改动工作区**
- 只有点「更新」/「全部更新」才会执行 `git pull`；有未提交改动时按策略可能失败，原因写进日志
- 远程 URL 项目（未克隆）比对的是「上次记录到的远程 HEAD」，首次检查只建立基线
- 主窗口隐藏时用 `ViewportCommand::RequestPaintWhileHidden` 保持帧循环，弹窗仍能出现
- 托盘菜单事件来自 muda 的 `MenuEvent` 通道，每帧轮询一次

## 常见问题

**界面中文显示成方块？**
程序会按顺序探测 `C:WindowsFontssimhei.ttf`、`msyh.ttc` 等字体。若仍是方块，在「设置 → 中文字体」填字体文件绝对路径，点「重新加载」。

**所有项目都检查失败，报 unable to access ... proxy？**
系统 git 里配了失效代理。到设置里勾选「忽略 git 代理」，或执行 `git config --global --unset http.proxy`。

**托盘没有图标？**
少数精简系统缺少 shell 通知区域组件；此时“关闭窗口”会自动退化为直接退出，功能仍可用但不再后台常驻。

**右键托盘「立即检查」没反应？**
托盘事件依赖 GUI 线程的消息泵；若主窗口被隐藏且系统挂起了事件循环，点一次托盘「显示主界面」即可恢复。

## 源码结构

    src/main.rs       入口 / --check / --selftest
    src/model.rs      Settings、Project、日志、共享状态
    src/config.rs     配置读写（%APPDATA%GitWatch）
    src/git.rs        git 命令封装（超时、无黑窗、代理绕过、镜像前缀）
    src/worker.rs     后台线程：定时调度、检查、更新、克隆
    src/app.rs        egui 界面（列表 / 详情 / 日志 / 设置 / 弹窗视口）
    src/tray.rs       托盘图标与菜单（tray-icon）
    src/autostart.rs  开机自启（winreg）
    src/logging.rs    日志落盘

## 贡献

见 [CONTRIBUTING.md](CONTRIBUTING.md)。提交前请跑：

    cargo fmt --all
    cargo clippy --all-targets
    cargo build --release

## 许可证

[MIT](LICENSE)
