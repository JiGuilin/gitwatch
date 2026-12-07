# 贡献指南

## 环境

- Windows 10/11
- Rust 1.80+（MSVC 工具链）
- git（运行时依赖，程序通过命令行调用 git）

## 本地开发

    git clone https://github.com/<your-name>/gitwatch.git
    cd gitwatch
    cargo build
    cargo run

提交前请确保：

    cargo fmt --all -- --check
    cargo clippy --all-targets
    cargo build --release

## 代码结构

- `src/git.rs`：唯一的 git 调用出口，新增 git 能力请加在这里，注意沿用超时与 `CREATE_NO_WINDOW` 的写法
- `src/worker.rs`：后台线程，负责调度/检查/更新/克隆，禁止阻塞 UI 线程
- `src/app.rs`：界面，所有耗时操作都通过 `Cmd` 通道发给 worker
- `src/model.rs`：持久化模型，改动字段注意加 `#[serde(default)]` 以兼容旧配置

## 提交信息

推荐 Conventional Commits：

    feat: 支持 Gitee 私有仓库鉴权
    fix: 主窗口隐藏时弹窗不出现
    docs: 补充常见问题

## 发布

打 tag 即可触发 Release 工作流（构建 Windows exe 并上传到 Release）：

    git tag v0.1.1
    git push origin v0.1.1
