# Helium 便携版 · x86_64 自包含构建

把 [Helium](https://github.com/imputnet/helium) 的 Windows **x86_64（x64）** 版本打包成开箱即用的便携版，附带 Chrome++ 便携化增强，由 GitHub Actions 全自动构建与发布。

这个仓库是 [Piracola/Helium_Portable](https://github.com/Piracola/Helium_Portable) 与 [Piracola/ChromiumPortable](https://github.com/Piracola/ChromiumPortable) 的合体，但**只有这一个文件夹**：

- 构建引擎的 Rust 源码在 `crates/` 里，Actions 现场 `cargo build`，不调用外部仓库的可复用 workflow，也不下载别人发布的预编译引擎。
- 浏览器目标配置、Chrome++ 覆盖层、setdll 注入组件、启动脚本，全部自带。
- 自动更新只做一件事：**比时间**。上游最新正式版的发布时间比本仓库最近一次构建时间新，就重新打包；否则直接跳过。

## 目录结构

```
.
├─ .github/workflows/build.yml   # 唯一的流水线：编译引擎 → 检查 → 打包 → 校验 → 发布
├─ browser.json                  # 构建目标配置（只含 x64 的 helium_stable）
├─ crates/portable-builder/      # 构建引擎源码（Rust，CLI）
├─ setdll/                       # Chrome++ 基线：setdll-x64.exe、version-x64.dll、chrome++.ini
├─ chrome++/chrome++.override.ini# 本项目对 Chrome++ 的覆盖项（只写差异）
├─ 开始.bat                      # 解压后运行，生成 Helium.lnk 快捷方式
├─ 清理Helium安装版注册表.bat     # 可选恢复工具：清理误装的安装版 Helium 关联
├─ Cargo.toml / Cargo.lock       # 引擎的 workspace
├─ _migration/pe-golden/         # 引擎自带测试用的黄金样本（不参与发布）
├─ catalog/ examples/            # 引擎自带的 catalog 与示例配置（仅测试/prepare-target 用）
```

运行时产物一律在 `build/`、`target/`，都不进版本库。

## 自动更新：只比时间

`build.yml` 每个步骤都由同一个判定控制：

| 触发方式 | 行为 |
| --- | --- |
| 定时（每 3 小时） | 取上游 `imputnet/helium-windows` 最新的**正式版**发布时间，与本仓库最近一次 Release 的发布时间（以及其上资源的更新时间）比较；上游更新才构建 |
| 手动 `workflow_dispatch` | 强制构建 |
| `push` 到 `main`（配置/引擎/setdll 等路径） | 强制构建，用于验证改动 |

判定结果写进 job summary，方便回看“为什么这次没构建”。时间对比留在 2 分钟容差内，避免时钟抖动造成的重复构建。

之所以比时间而不是只比版本号，是为了覆盖“上游同版本重发”这种只更新了构建产物的情形；而版本升级时时间必然会前移，所以时间对比本身就已经覆盖了版本变化。判定为需要构建时，流水线会把引擎的 `UPDATE_NEEDED` / `HELIUM_STABLE_UPDATE` 强制打开，让同版本重发也走完整的打包与发布流程。

发布策略由 `browser.json` 的 `create_new_release_on: upgrade` 决定：**版本升级就新建一条 Release**（历史可回溯），同版本重发则替换现有一条 Release 里的资产。

## 启用方式

1. 在 GitHub 上新建一个空仓库，把本文件夹推到 `main`。
2. 仓库 `Settings → Actions → General → Workflow permissions` 选 **Read and write permissions**（打 Release 需要）。
3. 进入 `Actions → Helium Portable x64 → Run workflow` 手动跑一次，验证链路。
4. 之后每 3 小时自动检查上游，无需人工干预。

## 本地构建

需要 Rust（<https://rustup.rs>）与能访问 GitHub 的网络：

```powershell
# 1. 编译引擎
cargo build --release -p portable-builder

# 2. 打包（用仓库自带的 setdll 基线 + chrome++ 覆盖层）
$env:GITHUB_TOKEN = (gh auth token)   # 查上游 release 不带 token 容易触发限流
target\release\portable-builder.exe --config browser.json --workdir . --builder-dir . build-targets helium_stable

# 3. 校验（解压归档、检查 PE 导入表、启动一次确认 Data/ 落在解压目录里）
target\release\portable-builder.exe --config browser.json --workdir . --builder-dir . --target helium_stable verify-targets
```

产物在 `build/assets/Helium_<版本>_<日期>.7z`。`--builder-dir .` 告诉引擎到本仓库根目录找 `setdll/`，不要指到别处。

其他常用子命令：`check-targets`（查上游版本与发布状态）、`render-release-targets`（生成 Release 标题/正文）、`update-release-targets`（改已有 Release）。

## 发布出来的压缩包

- 解压后得到 `Helium/`、`Data/`、`Cache/`、`开始.bat`。双击 `开始.bat` 生成桌面同级的 `Helium.lnk`。
- 用户数据在 `Data/`、缓存 `Cache/`，与 `Helium/` 同级，整体搬目录不丢配置。
- 更新时只覆盖 `Helium/` 文件夹，`Data/`、`Cache/` 保持不动。
- 整体更新已被阻断：`chrome++.override.ini` 把 Helium 的 WinSparkle 更新源指向保留域名 `updates.invalid`，同时关闭默认浏览器检查，避免它偷偷装一份安装版到 `%LOCALAPPDATA%` 覆盖系统关联。Chromium 组件更新不受影响。
- 只提供 x64 包。上游仍有 ARM64 构建，如需恢复见下文。

## 维护约定

- **改版本渠道**：`browser.json` 里 `provider.channel` 支持 `stable` / `prerelease` / `latest`。上游目前只发正式版，保持 `stable`。
- **重新加回 ARM64**：把 `browser.json` 里复制一份 `helium_stable` 改成 `helium_arm64`（`architecture: arm64`、`asset_pattern` 换成 `_arm64-windows`、`env_prefix: HELIUM_ARM64`、`archive_name` 加 `arm64`），补回 `setdll/setdll-arm64.exe` 与 `setdll/version-arm64.dll`，然后流水线里的 `TARGETS` 改成 `helium_stable,helium_arm64`。注意 ARM64 包只能在 ARM64 机器上验证启动，CI 只能做静态校验。
- **改 Chrome++ 参数**：只动 `chrome++/chrome++.override.ini`，别拷整份 `chrome++.ini`——覆盖层只写差异，上游新增的键会自动合并进来；写错键名会直接构建失败（这是故意的）。
- **升级引擎**：`crates/portable-builder` 与 `setdll/` 都来自 ChromiumPortable，需要时整目录替换即可，本仓库不依赖它的 Release 产物。
- `Cargo.lock` 沿用上游 workspace，里面还留着已移除的 GUI crate 条目；`cargo` 首次构建会自动裁剪，因此流水线不加 `--locked`。
- `catalog/`、`examples/`、`_migration/` 是引擎自带的样本与测试夹具，本仓库构建不读取它们；保留是为了 `cargo test` 和 `prepare-target` 仍然可用。
- `cargo test` 需要仓库根目录有 `7zr.exe`（引擎的测试会断言它存在），CI 不跑测试。

## 常见问题

**构建成功但 Release 没有新资产？**
看那次 job 的 summary：如果上游时间没有前移，判定就是“跳过”，属于正常行为。想强制重发就手动 `Run workflow`。

**x64 包能在 ARM64 Windows 上跑吗？**
能跑（Windows 的 x64 模拟），但性能不如原生 ARM64 包。

**解压后弹“已过期 / 请重启”？**
便携版不带更新器，旧包会出现清不掉的过期提示。`setdll/chrome++.defaults.ini` 里的 `suppress_false_upgrade_notification=1` 已经处理这一类假提示。
