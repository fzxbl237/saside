# saside

基于 **Rust + GPUI** 的 Windows 桌面 SAS IDE：直接通过 COM 驱动本机 SAS 9.4 工作区，提供编辑器、项目资源管理器、日志/结果面板、数据集对比与 RTF 报表排版等一体化功能。

![Rust](https://img.shields.io/badge/Rust-2024-000?logo=rust) ![Platform](https://img.shields.io/badge/Platform-Windows%20x64-0078D6?logo=windows)

## 功能特性

- **SAS 9.4 集成**：在独立 STA 线程托管 SAS 工作区（COM `IDispatch` 后期绑定），支持本地与远程 IOM 连接，自动读取 SAS Enterprise Guide 已保存的服务器配置用于预填连接信息。
- **编辑器**：SAS 语法高亮、代码折叠、查找/替换（当前文件与整个工作区 `Ctrl+Shift+F` / `Ctrl+Shift+H`）、跳转行、多标签页与面包屑。
- **注解系统**：支持 `** @Annotation(...);` 与 `/* @Annotation(...) */` 两种写法，源码保持原生 SAS 兼容；提交前仅在内存中展开为校验宏，不修改源文件，并提供注解补全。
- **运行与日志**：F8 运行全部、F3 运行选中；日志按 Statement / Note / Warning / Error 着色并统计数量，支持导出为带 UTF-8 BOM 的 Windows 文本。
- **调试模式**：调试运行时代码副本改写（`LOG=LOG`），保留 `PRINT=`、`NEW` 与原有行号，便于定位输出。
- **数据集对比**：内置数据对比引擎，支持数值/文本单元格比较、SAS Format 解析与差异视图。
- **RTF 报表排版**：自研 RTF 解析、断行、字体与排版引擎，计算真实页码与分节计划页码，支持导出 PDF / EMF。
- **项目管理**：收藏项目、`projects.json` / `settings.json` 持久化、文件夹类型自动检测与资源管理器展开状态记忆。
- **自动更新**：基于 GitHub Releases，通过 Windows 原生 WinHTTP 检查与下载更新（自动兼容系统代理与企业根证书），内置 ZIP 解压、CRC-32 与 PE 头校验及原位替换重启。
- **桌面体验**：自定义标题栏、活动栏、圆角标签、应用图标、深色/浅色主题，release 构建不弹出控制台窗口。

## 环境要求

- Windows 10/11 x64
- Rust 工具链（edition 2024，建议最新 stable）
- 运行需要本机安装 SAS 9.4（通过 SAS Object Manager 提供 COM 接口）

## 构建与运行

```bash
# 开发构建（保留控制台输出）
cargo run

# 正式构建（Windows GUI 子系统，无控制台窗口）
cargo build --release
# 产物：target/release/saside.exe
```

命令行参数：

- `saside.exe <目录>`：启动时打开指定工作区目录
- `saside.exe --engine-test [SAS 代码]`：在控制台执行一段 SAS 代码并退出（用于调试引擎，debug 构建下可见输出）

## 下载

前往 [GitHub Releases](https://github.com/fzxbl237/saside/releases/latest) 下载最新的 `saside-v<版本>-windows-x64.zip`，解压后直接运行 `saside.exe`。

## 常用快捷键

| 快捷键 | 功能 |
| --- | --- |
| `F8` | 运行全部 |
| `F3` | 运行选中内容 |
| `Ctrl+S` / `Ctrl+N` / `Ctrl+O` | 保存 / 新建 / 打开文件 |
| `Ctrl+F` / `Ctrl+H` | 文件内查找 / 替换 |
| `Ctrl+Shift+F` / `Ctrl+Shift+H` | 工作区查找 / 替换 |
| `Ctrl+G` | 跳转到行 |
| `Ctrl+Z` / `Ctrl+Y` | 撤销 / 重做 |
| `Ctrl+X` / `Ctrl+C` / `Ctrl+V` / `Ctrl+A` | 剪切 / 复制 / 粘贴 / 全选 |

## 配置与数据目录

应用数据默认保存在 `%APPDATA%\saside`（可通过环境变量 `SASIDE_DATA_DIR` 覆盖），包含：

- `projects.json`、`settings.json`：项目列表与设置
- `iom.json`：IOM 连接配置（地址、端口、用户名明文；密码使用 Windows DPAPI 按当前用户加密）
- 资源管理器状态等本地状态文件

IOM 连接也可通过环境变量提供默认值：`SASIDE_SAS_HOST`、`SASIDE_SAS_PROTOCOL`、`SASIDE_SAS_PORT`、`SASIDE_SAS_USER`、`SASIDE_SAS_PASSWORD`。

## 项目结构

```
src/
├─ main.rs           程序入口、窗口与快捷键绑定
├─ ui.rs             主界面（标题栏、活动栏、资源管理器、编辑器、日志/结果面板、状态栏）
├─ projects.rs       项目管理与配置持久化
├─ explorer_state.rs 资源管理器展开状态
├─ iom_config.rs     IOM 连接配置（DPAPI 加密密码）
├─ syntax.rs         SAS 语法高亮
├─ annotations.rs    SAS 注解系统（解析、展开、补全）
├─ components.rs     分段器、Combobox 等通用控件
├─ updater.rs        GitHub Releases 自动更新
├─ sas/              SAS 引擎与 COM 封装（com / engine / eg_config / log）
├─ diff/             数据集对比引擎与视图（engine / sas_format / view）
└─ rtf/              RTF 解析、字体、断行、排版与 PDF/EMF 导出
assets/              应用图标与界面 SVG 图标
```

## 技术栈

- [gpui-kit](https://crates.io/crates/gpui-kit) / GPUI：桌面界面与控件
- `windows` crate：COM、DPAPI、WinHTTP、Shell 等 Windows API
- `serde` / `serde_json`：配置持久化
- `regex`、`globset`、`walkdir`：查找替换与项目扫描
- `flate2`、`crc32fast`：更新包解压与校验
- `embed-resource`：构建期嵌入 Windows 应用图标
