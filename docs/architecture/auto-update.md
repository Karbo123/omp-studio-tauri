# 应用自身的自动更新

omp-studio 自己的版本更新，和 omp 的更新是两套（omp 的见 `omp-install.md`）。实现：`src-tauri/src/features/update.rs` + `tauri-plugin-updater`，发布源是 GitHub Releases。开发版 `getUpdateState` 返回 `disabled` / `not-packaged`；安装版启动 8 秒后检查，设置页和侧栏读同一个状态。

## Tauri 更新的三个概念

1. **发布 feed**：一个静态 JSON 文件（通常叫 `latest.json`），放在能公开访问的 URL 上。Tauri 的 updater 只认这个文件，不会自己读 GitHub Release API。文件里有版本、发布时间、各平台的安装包 URL 和签名。
2. **签名公钥**：一对 minisign 密钥。私钥在发版时给安装包和 `latest.json` 签名，公钥写进应用配置，应用下载后用公钥验签。公钥不是账号密钥，可以公开；私钥不能进仓库。
3. **安装包发布源**：`latest.json` 里 `url` 指向的实际安装包。用 GitHub Releases 时，安装包和 `latest.json` 都作为同一个 Release 的资产上传。

GitHub Releases 可以同时充当 1 和 3，但 `latest.json` 和签名不会凭空出现：发版时由 Tauri CLI / GitHub Actions 生成并上传。

## 接上 GitHub Releases（Windows）

1. 密钥已经生成，私钥和密码在仓库外由仓库所有者保管；公钥已写进 `src-tauri/tauri.conf.json`。
2. 配置（已接）：
   ```json
   "bundle": { "createUpdaterArtifacts": true },
   "plugins": {
     "updater": {
       "pubkey": "<公钥>",
       "endpoints": [
         "https://github.com/Karbo123/omp-studio-tauri/releases/latest/download/latest.json"
       ]
     }
   }
   ```
3. GitHub 仓库 Secrets 已设置：`TAURI_SIGNING_PRIVATE_KEY`、`TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。
4. 发版工作流 `.github/workflows/release.yml` 在推 `v*` tag 时用 `tauri-apps/tauri-action@v0` 打 `nsis`，把安装包、签名和 `latest.json` 传到 Release；同一次构建还会把免安装 exe 作为 `omp-studio_<version>_x64_portable.exe` 上传到同一个 Release。tag 必须比应用当前版本高。
5. 应用启动后检查 `plugins.updater.endpoints`，下载、验签、安装。Windows 的自动更新只走 NSIS 安装包；免安装 exe 作为普通 Release 资产提供，不参与更新。

没有 Release 时 `check()` 返回 `ReleaseNotFound`，实现把它当成 `up-to-date`，不会让界面停在 `checking`。网络错误、签名错误显示 `error`，可以再点检查重试。

## 更新源覆盖（本地测试 / 临时切换）

`STUDIO_UPDATE_URL` 优先于编译进 `tauri.conf.json` 的 endpoints：

- 本机目录（绝对路径或 `file://`）：应用在 127.0.0.1 随机端口起只读静态服务，只提供目录第一层普通文件（GET/HEAD，无 Range，子目录 / `..` / 盘符 404），endpoint 是 `http://127.0.0.1:<port>/latest.json`。
- `http(s)` 地址：直接当 manifest 地址用；不是 `.json` 结尾时按 feed 目录处理，补 `/latest.json`。
- 目录不存在、URL 非法：`check` 进 `error`，不悄悄退回正式源。
- **显式指定了更新源时，404 就是配置错误**（`error`）；没有覆盖时 `ReleaseNotFound` 仍是 `up-to-date`（GitHub 还没有 Release 的正常状态）。
- Tauri 的 updater 没有差分下载，本地目录也不需要额外关闭。

测试钩子（只影响测试）：`STUDIO_UPDATE_FEED_PORT` 固定本地 feed 端口，让 `latest.json` 里的绝对下载地址能指回来；`STUDIO_E2E_NO_AUTO_UPDATE=1` 跳过启动 8 秒后的自动检查，让用例自己控制状态机。

## 发版顺序

1. 改版本号：`package.json`、`package-lock.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`（`Cargo.lock` 跟着 `cargo check` 更新）。
2. 提交，打 tag `vX.Y.Z`，推送 tag：`git tag vX.Y.Z && git push origin vX.Y.Z`。
3. GitHub Actions 的 `Release` 工作流构建 NSIS、签名、生成 `latest.json`，创建/更新 Release；最后上传 feed。
4. 已装旧版本的应用启动 8 秒后检查，之后手动检查也可以；下载完成显示“重启并安装”。点击“重启并安装”前，如果还有 `starting` / `running` / `needs_you` 的任务，或者任务挂着 owned 的 `running` / `pending` 工作流（这时主会话可能是 idle），会先弹确认框；默认焦点在“稍后”，确认按钮才会执行 `installUpdate`，避免误触退出中断工作流。

## 自动化验收

`test/parity/update-feed-e2e.mjs`（本机；需要非提权会话）：

1. 临时目录生成 minisign 测试密钥，编译一个写 marker 的 dummy 安装器并签名。
2. 用 `src-tauri/tauri.test.conf.json` + 临时公钥覆盖构建测试版（`identifier=dev.omp-studio.update-e2e`、`dangerousInsecureTransportProtocol=true`、私有 `CARGO_TARGET_DIR`），不覆盖用户安装。
3. 隔离 userData / agent 目录启动，经 CDP 调 `checkForUpdate` / `installUpdate`，断言：404 → `error`；签名错误 → 下载被拒；正确签名 → `downloaded`；feed 版本变化 → 拒绝安装且应用 / 任务池可用；再次下载 → dummy 安装器写 marker → 应用按 updater 的 Windows 语义退出。

测试私钥只在临时目录 / CI 生成，不进仓库；`tauri.test.conf.json` 里的 pubkey 是占位值，由测试脚本用 `--config` 覆盖。生产 NSIS 安装仍在独立 VM / 测试实例验收；本机不运行安装器。

macOS / Linux 的签名和更新源不同，等对应平台开始发版再补；当前只保证 Windows。
