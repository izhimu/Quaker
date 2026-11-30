# 发行与软件升级

Quaker 的正式版本发布在 [izhimu/Quaker GitHub Releases](https://github.com/izhimu/Quaker/releases)。Linux `x86_64` 和 `aarch64` 复用现有便携包结构，每次发布完整压缩包。

## 发布流程

1. 在准备发行的提交中，把 `Cargo.toml` 和 `desktop/Cargo.toml` 的 `[package].version` 更新为同一个 `MAJOR.MINOR.PATCH`，并用 Cargo 更新对应的锁文件。提交两个清单及其锁文件。
2. 在该提交上创建并推送同版本的 `vMAJOR.MINOR.PATCH` 标签。发布工作流会检查两个清单、锁文件和实际可执行文件的版本，并在两种架构的 Ubuntu 22.04 runner 上构建及验证解包后的 `quaker --version`。
3. 两种架构都构建成功后，发布任务上传 `quaker-MAJOR.MINOR.PATCH-linux-x86_64.tar.gz` 和 `quaker-MAJOR.MINOR.PATCH-linux-aarch64.tar.gz`，生成发行说明，并将 Release 公开发布。GitHub 的 CLI 会先创建草稿、上传附件，再公开发行。[GitHub CLI 发布说明](https://cli.github.com/manual/gh_release_create)

本机可用 `./scripts/package-linux.sh vMAJOR.MINOR.PATCH` 验证指定版本并生成当前架构的包。

## 桌面升级

- 用户点击「检查更新」后，客户端请求官方仓库的 `GET /repos/izhimu/Quaker/releases/latest`。客户端用 SemVer 比较正式标签与自身版本，并按当前 CPU 架构匹配附件。没有正式发行、当前已是最新、缺少可校验附件以及请求失败时均有对应提示。[GitHub Releases API](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)
- 用户点击「下载并安装」后，客户端下载匹配的附件，验证 GitHub 提供的文件大小和 SHA-256。安装器只读取压缩包内指定路径的普通 `quaker` 文件，在同一安装目录暂存新文件并验证其 `--version`。替换通过同一文件系统内的原子重命名完成，并用文件锁避免两个 Quaker 实例同时更新同一安装。原可执行文件保留为 `quaker.previous`。[GitHub Release 附件 API](https://docs.github.com/en/rest/releases/assets)
- 重开 Quaker 后加载新版界面，命令行入口沿用原路径。正在运行的后台和项目继续工作，后台下次启动时载入新版。因此发布时需要保持新客户端与上一版后台 IPC 兼容。便携包里随附的 Skill 及许可文件可随新版完整包一同获取，安装后的 CLI 也可用 `quaker skill` 导出新版 Skill。

## 失败恢复

下载、校验或运行验证失败时，当前可执行文件仍可继续使用。源码构建、只读安装和无法创建硬链接备份的目录可通过下载完整发行包升级。需要回滚时，退出 Quaker 后在安装目录执行 `mv -- quaker.previous quaker`，再重新打开；后台也会在下一次启动时使用磁盘上的版本。项目配置和运行记录保存在独立的 XDG 状态目录。
