# 更新日志

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 与语义化版本。

## [0.1.0] - 2026-12-07

### 新增

- 项目列表：支持远程 URL（ls-remote 比对）与本地已 clone 目录（fetch + 落后/领先统计）
- 定时检查：间隔可配（0 = 手动），支持启动即检查，后台线程独立调度
- 托盘常驻：显示主界面 / 立即检查 / 退出，关闭窗口可隐藏到托盘
- 开机自启：写入 HKCU Run 注册表项，带 --background 启动
- 右下角弹窗通知：位置/宽度/时长/条数可配，可发测试通知
- 一键更新：git pull（--ff-only / --rebase / --no-rebase），输出写日志
- 日志面板：按项目/关键字过滤、复制全部、打开日志文件，同时落盘
- 设置项：git 超时、fetch 额外参数、忽略 git 代理、镜像前缀、字体、主题、日志上限、克隆目录
- 命令行：--background / --check / --selftest / --help
