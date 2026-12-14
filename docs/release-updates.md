# 发行与软件升级

Quaker 的正式版本发布在 [izhimu/Quaker GitHub Releases](https://github.com/izhimu/Quaker/releases)。Linux `x86_64` 和 `aarch64` 各提供 DEB、RPM、AppImage 和 tar.gz。Windows x64 提供 MSI、内置同一 MSI 的 Setup.exe 和便携 ZIP，macOS Intel 和 Apple Silicon 各有一个包含 Quaker.app 的 DMG。

## 发布流程

1. 在准备发行的提交中，把 `Cargo.toml` 的 `[package].version` 更新为目标 `MAJOR.MINOR.PATCH`，并用 Cargo 更新 `Cargo.lock`。在[更新日志](../CHANGELOG.md)中以二级标题记录版本、日期及用户可见的变化，并与版本文件一起提交。
2. 在该提交上创建并推送同版本的 `vMAJOR.MINOR.PATCH` 标签。发布工作流会检查清单、锁文件和实际可执行文件的版本，在 Linux 检查四种包的可执行文件，在 macOS 挂载 DMG，在 Windows 安装并卸载 MSI 和 Setup.exe、解压 ZIP。MSI 和 DMG 还会使用包内的 CLI 验证服务启停、监听端口、日志及历史记录。
3. 各平台都验证成功后，发布任务上传全部 13 个附件，使用更新日志中对应版本的正文作为发行说明，并将 Release 公开发布。缺少对应版本说明时使用 GitHub 自动生成的说明。GitHub 的 CLI 会先创建草稿、上传附件，再公开发行。[GitHub CLI 发布说明](https://cli.github.com/manual/gh_release_create)

本机按平台运行 `packaging/linux/package-linux.sh`、`packaging/macos/bundle-macos.sh` 或 `packaging/windows/package-windows.ps1`，以版本标签作为参数。

## 桌面升级

- 用户点击「检查更新」后，客户端请求官方仓库的 `GET /repos/izhimu/Quaker/releases/latest`。客户端用 SemVer 比较正式标签与自身版本，并按操作系统和 CPU 架构匹配附件。没有正式发行、当前已是最新、缺少可校验附件以及请求失败时均有对应提示。[GitHub Releases API](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)
- Windows 安装版沿用 MSI 或 Setup.exe 升级，便携版退出后解压新版 ZIP，macOS 退出后用新版 DMG 替换应用。Windows 升级前请停止运行中的项目，按安装程序提示关闭进程。
- Linux 四种发行包均可在设置中确认下载安装。客户端下载与架构、安装形态匹配的官方附件，校验已发布的大小及 SHA-256；下载时可取消。DEB 和 RPM 须从软件包拥有的 `/usr/bin/quaker` 启动。客户端核对已安装包及新包的名称、版本和架构，再通过 polkit 请求 apt-get 或 dnf 安装。取消授权或安装器返回错误时，界面显示失败原因；成功安装和版本验证后才可重启。
- 从原文件启动的 AppImage 在其所在目录暂存并运行新版的 `--version`，成功后原子替换外层 AppImage，在原文件名后加 `.previous` 保留旧版。请保留目录写权限；从解压目录启动可手动更新。
- Linux `.tar.gz` 用户点击「下载并安装」后，客户端下载匹配的附件，验证 GitHub 提供的文件大小和 SHA-256。安装器只读取压缩包内指定路径的普通 `quaker` 文件，在同一安装目录暂存新文件并验证其 `--version`。替换通过同一文件系统内的原子重命名完成，并用文件锁避免两个 Quaker 实例同时更新同一安装。原可执行文件保留为 `quaker.previous`。[GitHub Release 附件 API](https://docs.github.com/en/rest/releases/assets)
- 安装完成后选择重启。新版进程先确认能够启动，再等待旧桌面正常退出，随后打开窗口。命令行入口沿用原路径。正在运行的后台和项目继续工作，后台下次启动时载入新版。因此发布时需要保持新客户端与上一版后台 IPC 兼容。便携包里随附的 Skill 及许可文件可随新版完整包一同获取，安装后的 CLI 也可用 `quaker skill` 导出新版 Skill。

## Linux tar.gz 失败恢复

下载、校验或运行验证失败时，当前可执行文件仍可继续使用。源码构建、只读安装和无法创建硬链接备份的目录可通过下载完整发行包升级。需要回滚时，退出 Quaker 后在安装目录执行 `mv -- quaker.previous quaker`，再重新打开；后台也会在下一次启动时使用磁盘上的版本。项目配置和运行记录保存在独立的 XDG 状态目录。
