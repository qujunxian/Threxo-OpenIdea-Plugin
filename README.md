# Threxo Zip for OpenIDEA

把 Threxo 的压缩/解压交互带到 OpenIDEA：在项目视图右键，直接压缩为 ZIP 或解压压缩包。

## 功能

| 操作 | 行为 |
| --- | --- |
| 右键文件/文件夹 → **Threxo: Compress to ZIP** | 在原目录生成 ZIP。单个对象使用自身名称，多个对象命名为 `Archive`；重名自动追加序号（`a.zip` → `a 2.zip`） |
| 右键压缩包 → **Threxo: Extract Here** | 解压到压缩包所在目录；若目标位置已有同名文件/目录，则自动解到新的同名文件夹（`a`、`a 2`…），绝不覆盖 |

其他行为：

- 默认排除 `.DS_Store`、`__MACOSX`、`._*`、`Thumbs.db`、`desktop.ini`。
- 压缩与解压都在可取消的任务中执行，状态栏显示进度；完成后通知并定位到结果。
- 解压前检查条目路径，拒绝 `../`、绝对路径等越界条目。
- 界面文案跟随 OpenIDEA 语言：中文语言环境显示中文，否则英文。
- 支持压缩：ZIP。
- 支持解压：ZIP、JAR、WAR、EAR、7Z、TAR、TAR.GZ/TGZ、TAR.BZ2/TBZ2、TAR.XZ/TXZ、RAR（取决于系统 libarchive 能力）。

## 权限

插件需要两项权限：

| 能力 | 用途 |
| --- | --- |
| `project.read` | 读取项目根目录、判断文件类型、检查目标是否已存在 |
| `process:tar` | 调用系统 `tar`（macOS/Windows 上为 bsdtar/libarchive）完成实际的 ZIP 读写 |

`process:` 是高风险权限，首次启用插件时 OpenIDEA 会要求确认。插件没有声明 `project.write`，压缩包和解压文件由 `tar` 进程写入。`process:` 只在受信任项目中运行，打开项目时请选择信任。

为什么必须使用 `process:tar`：OpenIDEA 的项目文件 API 只能写入 UTF-8 文本，无法在项目内创建或修改二进制 ZIP；本插件用系统 bsdtar/libarchive 完成归档读写，不下载或执行任何额外程序。`tar` 在授权时由 IDE 按路径和内容哈希固定，替换后需要重新授权。

## 环境要求

- OpenIDEA 0.1.60 或更新版本（插件 API `^1.23`）
- 系统 `tar` 必须是 bsdtar（libarchive）：
  - macOS：系统自带 `/usr/bin/tar` 即 bsdtar，开箱可用
  - Windows 10/11：系统自带 bsdtar，开箱可用
  - Linux：GNU tar 不支持 ZIP，仅安装 `libarchive-tools` 不够（Debian/Ubuntu 的 `/usr/bin/tar` 仍是 GNU tar）。需要让 `process:tar` 指向 bsdtar：可以在 **设置 › 插件 › Threxo Zip** 的权限中把 `process:tar` 指定为 `/usr/bin/bsdtar`，或让 `PATH` 中的 `tar` 指向 bsdtar（例如 `sudo ln -sf /usr/bin/bsdtar /usr/local/bin/tar` 且 `/usr/local/bin` 排在 `/usr/bin` 前）。插件每次执行前都会运行 `tar --version` 校验，若不是 bsdtar 会给出明确提示并中止。
- Rust 工具链（仅构建时需要）：edition 2024，`wasm32-wasip2` target

## 构建

```bash
cargo test
cargo build --release --target wasm32-wasip2
mkdir -p dist
cp target/wasm32-wasip2/release/threxo_openidea_plugin.wasm dist/plugin.wasm
```

安装 OpenIDEA 插件工具后也可以直接：

```bash
openidea-plugin build          # 编译并校验插件包
openidea-plugin link           # 把当前目录链接到 OpenIDEA
```

`plugin.toml` 中的 `wasm` 指向 `dist/plugin.wasm`；链接插件后，在 **设置 › 插件** 中授权 `project.read` 和 `process:tar`，即可在项目视图右键使用。

没有安装 `openidea-plugin` 时，也可以手动把插件目录写进 OpenIDEA 的 `links.json`（macOS 默认在 `~/Library/Application Support/ai.l0ng.openidea/plugins/links.json`）：

```json
{
  "paths": ["/Users/qujunxian/develop/Threxo-OpenIdea-Plugin"]
}
```

然后在 **设置 › 插件** 的“为开发而链接”分组中选中 Threxo Zip，点击 **查看权限…** 并允许 `project.read`、`process:tar`。

## 项目结构

```text
plugin.toml          # 清单：命令、右键菜单、权限、图标
Cargo.toml           # Rust 插件 crate，依赖 openidea-plugin SDK
src/lib.rs           # 压缩/解压命令与 tar 调用
locales/zh-CN.json   # 清单文案的中文翻译
icon.svg, icon-dark.svg
```

## 说明

- 压缩依赖系统 tar 的 `-a -c` 自动选择 ZIP 格式；解压使用 `tar -x`，由 libarchive 识别 ZIP/7Z/TAR 等格式。
- 单文件 `.gz`/`.bz2`/`.xz`（不是 tar 包）不在支持范围内，因为 bsdtar 不处理裸压缩流。
- 不支持加密压缩包。
- 如果目标位置已有同名条目，采取“新建同名文件夹”策略而不是逐文件改名，避免任何覆盖。

## 许可证

本插件代码采用 [MIT](LICENSE) 许可证。插件包含由 Apache-2.0 许可的 OpenIDEA SDK 编译而成的 WebAssembly 组件：SDK 许可证全文见 [LICENSE.md](LICENSE.md)，版权声明见 [NOTICE](NOTICE)。
