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

## 发版顺序

1. 改版本号：`package.json`、`package-lock.json`、`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`（`Cargo.lock` 跟着 `cargo check` 更新）。
2. 提交，打 tag `vX.Y.Z`，推送 tag：`git tag vX.Y.Z && git push origin vX.Y.Z`。
3. GitHub Actions 的 `Release` 工作流构建 NSIS、签名、生成 `latest.json`，创建/更新 Release；最后上传 feed。
4. 已装旧版本的应用启动 8 秒后检查，之后手动检查也可以；下载完成显示“重启并安装”。

## 本地验证

不要覆盖本机装着的正式版。用单独的 `productName` / 输出目录打两个测试版本，启动一个本地 HTTP 服务放 `latest.json` 和安装包，把测试版的 updater endpoint 指向它，走一遍检查 → 下载 → 安装。测完卸载测试版本、删掉测试目录和缓存。

macOS / Linux 的签名和更新源不同，等对应平台开始发版再补；当前只保证 Windows。
