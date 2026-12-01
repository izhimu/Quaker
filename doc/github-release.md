# 在 GitHub 发布 Quaker

Quaker 通过推送 `vMAJOR.MINOR.PATCH` 标签触发 GitHub Actions。五个平台与架构组合的构建和验证都通过后，工作流会生成发行说明、上传附件并公开发布 Release。发布前确认 GitHub 仓库已启用 Actions，且你的账号有权限推送标签。[发布工作流](../.github/workflows/release.yml)

## 1. 准备发行提交

以下以 `v0.1.0` 为例。在仓库根目录操作，后续发布时换成实际版本。

- 将 `Cargo.toml` 和 `desktop/Cargo.toml` 的 `[package].version` 设为同一个版本，例如 `0.1.0`。两个清单已有该版本时，可以直接检查锁文件。
- 执行以下命令，让 Cargo 同步两个锁文件，并用发行脚本验证当前 Linux 架构的打包流程。

  ```bash
  cargo check --bin quakerd
  cargo check --manifest-path desktop/Cargo.toml --bin quaker
  ./scripts/package-linux.sh v0.1.0
  ```

- 审查并提交发行内容。版本变更涉及 `Cargo.toml`、`Cargo.lock`、`desktop/Cargo.toml` 和 `desktop/Cargo.lock`。首次发布还要确认目标提交包含 `.github/workflows/release.yml`、`scripts/package-linux.sh` 和 `skills/quaker/SKILL.md`，以及本次要交付的全部源码和资源。把发行提交合入 GitHub 的 `main` 后再打标签。

本地包会生成在 `target/dist/`。GitHub Actions 会从标签指向的提交重新构建全部发行包。要先验证安装流程，可在默认分支包含本工作流后，从 Actions → Release Quaker packages → Run workflow 选定待验证分支。手动运行的安装包保存在该次运行的 Artifacts 中，只有推送版本标签才会公开发布。

## 2. 推送发行标签

同步 GitHub 上已经合入的代码，核对 `origin` 指向 `izhimu/Quaker`，并确保工作区干净。检查当前提交确实是你准备发布的版本。

```bash
git remote get-url origin
git status --short
git switch main
git pull --ff-only origin main
git log -1 --oneline
```

确认本地及 GitHub 都没有同名标签。以下两条查询正常执行且没有输出时，可以继续。

```bash
version=0.1.0
tag="v${version}"
git tag --list "$tag"
git ls-remote --tags --refs origin "refs/tags/$tag"
```

创建附注标签，只推送这个标签。推送成功后即由 Actions 接手发布。

```bash
git tag -a "$tag" -m "Quaker ${version}"
git show --no-patch "$tag"
git push origin "refs/tags/$tag"
```

## 3. 确认 GitHub 已发布

1. 在 Actions 打开 `Release Quaker packages`，确认本次标签对应的 Linux、macOS、Windows 构建和 `publish` 任务全部成功。[GitHub Actions](https://github.com/izhimu/Quaker/actions/workflows/release.yml)
2. 打开该标签对应的 Release，确认它是公开正式版本，并包含以下 13 个附件（以 0.1.0 为例）。[GitHub Releases](https://github.com/izhimu/Quaker/releases)

   | 平台 | Release 附件 |
   | --- | --- |
   | Windows x64 | `quaker-0.1.0-windows-x86_64.msi`、`quaker-0.1.0-windows-x86_64-Setup.exe`、`quaker-0.1.0-windows-x86_64-portable.zip` |
   | macOS Intel | `quaker-0.1.0-macos-x86_64.dmg` |
   | macOS Apple Silicon | `quaker-0.1.0-macos-aarch64.dmg` |
   | Linux x86_64 | `quaker_0.1.0_amd64.deb`、`quaker-0.1.0-linux-x86_64.rpm`、`quaker-0.1.0-linux-x86_64.AppImage`、`quaker-0.1.0-linux-x86_64.tar.gz` |
   | Linux ARM64 | `quaker_0.1.0_arm64.deb`、`quaker-0.1.0-linux-aarch64.rpm`、`quaker-0.1.0-linux-aarch64.AppImage`、`quaker-0.1.0-linux-aarch64.tar.gz` |

3. 检查 GitHub 最新正式发行版接口是否指向本次标签，并确认所有附件都有 `sha256:` 摘要。客户端用这个接口发现更新并校验下载。[GitHub Releases API](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)

   ```bash
   curl -fsS -H 'Accept: application/vnd.github+json' \
     https://api.github.com/repos/izhimu/Quaker/releases/latest
   ```

4. 首次发布时，在 Linux 下载对应架构的 `.tar.gz`，解包后运行 `./quaker --version`，应输出 `Quaker 0.1.0`。Windows 在安装后的开始菜单启动，macOS 在复制到「应用程序」后启动，并分别检查窗口、目录选择器和最小化恢复。后续发版可在上一版 Linux 便携包的「设置 → 软件更新」中检查并安装，再重新打开确认版本。

## 常见问题

| 现象 | 处理方式 |
| --- | --- |
| 推送后没有运行记录 | 确认标签位于 `izhimu/Quaker`，格式为 `vMAJOR.MINOR.PATCH`，且标签指向的提交包含发布工作流。查看仓库中 Actions 是否已启用。 |
| 打包提示版本不一致或锁文件需要更新 | 核对标签、两个 Cargo 清单和锁文件。修复并提交后，用新的正式版本号和标签发布。 |
| 构建或测试失败 | 在 Actions 打开失败任务的日志。临时网络或 runner 故障可重跑原任务。需要修改代码时，提交修复后用新的版本号和标签发布。 |
| `publish` 失败 | 查看日志和 Releases 页面，确认仓库权限以及同名 Release 或草稿是否存在。若已有完整的正式发行，核对附件和摘要即可。若只剩草稿，先核对标签和已上传的附件，再处理草稿或重跑发布任务。 |
| 已发布的版本有问题 | 提交修复并发布更高版本，例如 `v0.1.1`。客户端按版本号判断是否升级，因此保留已发布标签对应的历史内容。 |

客户端安装及回滚行为见[发行与软件升级设计](../docs/release-updates.md)。
