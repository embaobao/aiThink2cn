# 发布流程

一次发布 = 一个版本号、一段变更记录、一个 DMG、一个 GitHub Release。全程在 macOS 上做(`scripts/build_app.py` 要 `swiftc`、`codesign`、`hdiutil`)。tag 和 Release 发出去就是对外的东西,下面每一步的「确认」都过了再走下一步。

## 1. 定版本号和变更记录

- 版本号只有一处:根目录 `Cargo.toml` 的 `[workspace.package] version`。应用、网关、DMG 的文件名都从它取。
- 出厂清单 `plugins/*/tcn-plugin.json5` 写的是 `engine: "^0.2"`。0.x 阶段的 `^` 锁 minor:网关升到 0.3,用户已装的适配器会全部变成不兼容。**要升 minor,先同步放宽清单的 `engine`**;否则留在 0.2.x。
- `CHANGELOG.md`:把 `[Unreleased]` 改成 `[x.y.z] - 日期`,文件末尾补上 `[x.y.z]` 的链接,`[Unreleased]` 的比较起点改成新版本,再开一个空的 `[Unreleased]`。

确认:`grep -n '^version' Cargo.toml` 和 `CHANGELOG.md` 的新段落是同一个版本号。

## 2. 全量检查

```bash
checks/all.sh          # 最后一行 ALL CHECKS PASSED
```

## 3. 打包

先从菜单栏退出正在运行的 tcn(`checks/tcn-app.py` 遇到它在跑会拒绝运行)。

```bash
python3 scripts/build_app.py          # dist/tcn.app + dist/tcn-<版本>-macos-<架构>.dmg
checks/tcn-app.py --skip-build        # 最后一行 N/N passed
codesign --verify --deep --strict dist/tcn.app && echo "签名完整"
cd dist && shasum -a 256 tcn-<版本>-macos-arm64.dmg > SHA256SUMS.txt && cd ..
```

确认:DMG 的文件名带着新版本号;`SHA256SUMS.txt` 里只有这一个文件。

## 4. 提交,等 CI

```bash
git push origin main
```

确认:`main` 上这次的 `checks` 全绿。红了先修,不带病打 tag。

## 5. 打 tag,发 Release

```bash
git tag -a vX.Y.Z -m "vX.Y.Z — 一句话说最要紧的变化"
git push origin vX.Y.Z
gh release create vX.Y.Z dist/tcn-X.Y.Z-macos-arm64.dmg dist/SHA256SUMS.txt \
  --title "vX.Y.Z — 一句话说最要紧的变化" --notes-file <说明文件>
```

Release 说明取自 `CHANGELOG.md` 的这一段:开头一两句说最要紧的变化,下面按「新增 / 变更 / 修复 / 文档」分节,中英标题并列。DMG 和 `SHA256SUMS.txt` 一起上传。

## 6. 发布后验证

按[安装指南](install.md)从 DMG 装一次,而不是用 `dist/` 里的包:

```bash
hdiutil attach dist/tcn-X.Y.Z-macos-arm64.dmg -nobrowse -readonly -mountpoint /Volumes/tcn
ditto /Volumes/tcn/tcn.app /Applications/tcn.app && hdiutil detach /Volumes/tcn
open /Applications/tcn.app && curl -s http://127.0.0.1:18080/healthz
```

确认:`healthz` 里的 `version` 是新版本;管理界面能打开;「插件」页里出厂的线路都是 ready;对助手说一句话能译出中文。

## 现状

- 安装包是 ad-hoc 签名,没有经过 Apple 公证(`spctl --assess` 的结论是 `rejected`),别人第一次打开要在「系统设置 › 隐私与安全性」里点「仍要打开」。去掉这一步需要 Apple 开发者计划的 Developer ID 证书,`scripts/build_app.py` 目前没有接签名和公证。
- 发布物只有 Apple Silicon 的 DMG;Intel 包要在 Intel 机器上自己打。
- 所有步骤都是手动的,没有 CI 自动发布。
