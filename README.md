# Helium 便携版（x64）

把 [Helium](https://github.com/imputnet/helium) 的 Windows **x86_64** 版本做成解压即用的便携版，集成 [Chrome++](https://github.com/Bush2021/chrome_plus) 的便携化增强，由 GitHub Actions 全自动构建与发布。

只做 x64，不出 ARM64。

## 这个仓库是什么

一个**自包含**的构建仓库。构建引擎的源码就在 `crates/` 里，流水线现场 `cargo build` 编译它，不调用其他仓库的可复用 workflow，也不下载别人发布的预编译引擎——仓库里没有任何指向外部构建产物的依赖。

一次运行做四件事：拉上游正式版 → 注入 Chrome++ → 打成 7z → 发 Release。

## 自动化怎么跑

流水线每 3 小时检查一次，判定只看时间：

| 触发方式 | 行为 |
| --- | --- |
| 定时（每 3 小时） | 上游最新正式版发布时间 > 本仓库最近一次构建时间（容差 2 分钟）才构建 |
| 手动 `workflow_dispatch` | 强制构建 |
| `push` 到 `main` | 强制构建（纯 `.md` 改动除外） |

本地时间取最近一条 Release 的 `published_at` 与其资产 `updated_at` 的较大值——同版本重发时 `published_at` 不变，只有资产时间会前移，这样既不漏更新，也不会每次定时都重打一遍。

判定结果写进 job summary，能直接看出某次为什么没构建。发布策略由 `browser.json` 的 `create_new_release_on: upgrade` 决定：版本升级新建一条 Release，同版本重发则替换现有 Release 里的资产。

## 目录

```
.
├─ .github/workflows/build.yml    # 唯一流水线：编译引擎 → 检查 → 打包 → 校验 → 发布
├─ browser.json                   # 构建目标（单个 helium_stable，x64）
├─ crates/portable-builder/       # 构建引擎源码（Rust，CLI）
├─ setdll/                        # Chrome++ 基线：setdll-x64.exe、version-x64.dll、chrome++.ini
├─ chrome++/                      # 本项目对 Chrome++ 的覆盖层（只写差异）
├─ 开始.bat                       # 解压后运行，生成 Helium.lnk 快捷方式
├─ Cargo.toml / Cargo.lock        # 引擎 workspace
└─ LICENSE                        # 引擎（MIT）
```

`target/`、`build/` 是构建中间产物，不进版本库。

## 本地构建

需要 Rust（<https://rustup.rs>）：

```powershell
cargo build --release -p portable-builder

$env:GITHUB_TOKEN = (gh auth token)   # 查上游 Release，不带 token 容易限流
$engine = "target\release\portable-builder.exe"

# 打包：--builder-dir . 表示 setdll/ 与 chrome++/ 都取本仓库里的
& $engine --config browser.json --workdir . --builder-dir . build-targets helium_stable

# 校验：解压归档、核对 PE 导入表、headless 启动一次、确认 Data 落在解压目录内
& $engine --config browser.json --workdir . --builder-dir . --target helium_stable verify-targets
```

产物在 `build/assets/Helium_<版本>_<日期>.7z`。其他子命令：`check-targets`（查上游版本与发布状态）、`render-release-targets`（生成 Release 标题与正文）、`update-release-targets`（改已有 Release）。

## 发布出来的包

- 解压得到 `Helium/`、`Data/`、`Cache/`、`开始.bat`；双击 `开始.bat` 生成 `Helium.lnk`。
- 用户数据在 `Data/`、缓存 `Cache/`，与 `Helium/` 同级，整体挪目录不丢配置。
- 更新时只覆盖 `Helium/`，`Data/`、`Cache/` 不动。
- 已阻断 Helium 自带的 WinSparkle 整体更新（更新源指向保留域名 `updates.invalid`），避免它偷偷装一份安装版到 `%LOCALAPPDATA%` 覆盖默认浏览器关联；Chromium 组件更新不受影响。

## 维护

- **换渠道**：`browser.json` 的 `provider.channel` 支持 `stable` / `prerelease` / `latest`，当前 `stable`。
- **改 Chrome++ 参数**：只改 `chrome++/chrome++.override.ini`。覆盖层只写与基线不同的键，上游新增键会自动合并；写错键名会直接构建失败（故意的，Chrome++ 会静默忽略拼错的键）。
- **升级引擎**：用 `Piracola/ChromiumPortable` 的 `crates/portable-builder` 与 `setdll/` 整目录替换。本仓库的引擎已裁掉两样东西——上游的迁移黄金样本（`_migration/`）和全部单元测试（约 4300 行，全部依赖那些样本），以及只为 `prepare-target` 服务的 `catalog/`。**要跑测试请回上游仓库。**
- **升级 Chrome++ / setdll**：从 <https://github.com/Bush2021/chrome_plus/releases/latest> 下载 `setdll.7z`，只取其中三个文件替换 `setdll/` 下的 `setdll-x64.exe`、`version-x64.dll`、`chrome++.ini`，再把 `setdll/version.txt` 改成对应版本号（它决定 Release 正文里的 Chrome++ 版本）。当前是 1.20.2。
- **`Cargo.lock`**：沿用上游 workspace，里面残留的 GUI crate 条目会被 cargo 首次构建自动裁掉，因此流水线不加 `--locked`。
- **不要给 `on.push` 加 `paths` 白名单**：目录名 `chrome++` 里的连续 `+` 会被按 extglob 解析，GitHub 会判定整个 workflow 非法（`invalid paths patterns`），现在用的是 `paths-ignore`。

## 致谢

这个仓库能成立，靠的是下面这些项目：

| 项目 | 这里用到了什么 |
| --- | --- |
| [Piracola/ChromiumPortable](https://github.com/Piracola/ChromiumPortable) | 构建引擎本体（`crates/portable-builder`）、`setdll/` 基线与其打包流程 |
| [Piracola/Helium_Portable](https://github.com/Piracola/Helium_Portable) | Helium 的构建目标配置、Chrome++ 覆盖层、启动脚本与使用说明 |
| [Bush2021/chrome_plus](https://github.com/Bush2021/chrome_plus) | Chrome++ 便携化组件，以及 `setdll` 注入工具与 `version.dll` |
| [imputnet/helium](https://github.com/imputnet/helium) | 浏览器本体与其 Windows 构建产物 |

## 许可

引擎代码为 MIT，见 [LICENSE](LICENSE)。`setdll/` 下的注入工具为 GPL-3.0，许可见 [setdll/README.md](setdll/README.md)。Chrome++ 与 Helium 的许可归各自上游；本仓库只分发构建脚本与配置，不分发浏览器本体。
