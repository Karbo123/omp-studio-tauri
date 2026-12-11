# 应用自身的自动更新

omp-studio 自己的版本更新，和 omp 的更新是两套（omp 的见 `omp-install.md`）。当前状态：**更新器还没有启用**；`getUpdateState` 返回 `disabled` / `no-feed`，`installUpdate` 明确报错。下面是接上 GitHub Releases 需要的东西。

## Tauri 更新的三个概念

1. **发布 feed**：一个静态 JSON 文件（通常叫 `latest.json`），放在能公开访问的 URL 上。Tauri 的 updater 只认这个文件，不会自己读 GitHub Release API。文件里有版本、发布时间、各平台的安装包 URL 和签名。
2. **签名公钥**：一对 minisign 密钥。私钥在发版时给安装包和 `latest.json` 签名，公钥写进应用配置，应用下载后用公钥验签。公钥不是账号密钥，可以公开；私钥不能进仓库。
3. **安装包发布源**：`latest.json` 里 `url` 指向的实际安装包。用 GitHub Releases 时，安装包和 `latest.json` 都作为同一个 Release 的资产上传。

GitHub Releases 可以同时充当 1 和 3，但 `latest.json` 和签名不会凭空出现：发版时由 Tauri CLI / GitHub Actions 生成并上传。

## 接上 GitHub Releases（Windows）

1. 生成密钥（只做一次，私钥保存在仓库外）：
   ```bash
   cargo tauri signer generate -w ~/.tauri/omp-studio.key
   ```
   记下输出的公钥。
2. 在 `src-tauri/tauri.conf.json` 里配置：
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
3. 在 GitHub 仓库 Secrets 里加：
   - `TAURI_SIGNING_PRIVATE_KEY`：私钥文件内容（或路径，CI 用内容）。
   - `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`：生成密钥时设的密码；没设密码就留空。
4. 发版工作流用 `tauri-apps/tauri-action@v0` 打 `nsis`，把安装包、签名和 `latest.json` 传到 Release。tag 必须比应用当前版本高。
5. 应用启动后检查 `plugins.updater.endpoints`，下载、验签、安装。Windows 只出 NSIS；免安装 exe 不参与更新。

没有公钥 / 没有 Release 时不要把 `updater` 插件接进命令路径：检查会失败，界面应继续显示 `disabled`，而不是卡在 `checking` 或显示假进度。

## 发版顺序

1. 改版本号、CHANGELOG，提交并打 tag。
2. CI 构建安装包，签名，生成 `latest.json`，上传到 GitHub Release。
3. 先传安装包，最后传 `latest.json`，避免应用读到 feed 时安装包还没上传完。
4. 已装旧版本的应用下一次检查看到新版本；下载完成后退出或点“重启并安装”。

## 本地验证

不要覆盖本机装着的正式版。用单独的 `productName` / 输出目录打两个测试版本，启动一个本地 HTTP 服务放 `latest.json` 和安装包，把测试版的 updater endpoint 指向它，走一遍检查 → 下载 → 安装。测完卸载测试版本、删掉测试目录和缓存。

macOS / Linux 的签名和更新源不同，等对应平台开始发版再补；当前只保证 Windows。
