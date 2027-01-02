# saside

基于 **Rust + GPUI** 的 Windows 桌面 SAS IDE：直接通过 COM 驱动本机 SAS 9.4 工作区，提供编辑器、项目资源管理器、日志/结果面板、数据集对比与 RTF 报表排版等一体化功能。

![Rust](https://img.shields.io/badge/Rust-2024-000?logo=rust) ![Platform](https://img.shields.io/badge/Platform-Windows%20x64-0078D6?logo=windows)

## 功能特性

- **SAS 9.4 集成**：在独立 STA 线程托管 SAS 工作区（COM `IDispatch` 后期绑定），支持本地与远程 IOM 连接，自动读取 SAS Enterprise Guide 已保存的服务器配置用于预填连接信息。
- **编辑器**：SAS 语法高亮、代码折叠、查找/替换（当前文件与整个工作区 `Ctrl+Shift+F` / `Ctrl+Shift+H`）、跳转行、多标签页与面包屑。
- **注解系统**：支持 `** @Annotation(...);` 与 `/* @Annotation(...) */` 两种写法，源码保持原生 SAS 兼容；提交前仅在内存中展开为校验宏，不修改源文件，并提供注解补全。
- **运行与日志**：F3 运行选中内容（无选区时运行当前文件全文）；日志按 Statement / Note / Warning / Error 着色并统计数量，支持问题筛选与「↑ 上一处 / ↓ 下一处」循环跳转，支持导出为带 UTF-8 BOM 的 Windows 文本。
- **调试模式**：调试运行时代码副本改写（`LOG=LOG`），保留 `PRINT=`、`NEW` 与原有行号，便于定位输出。
- **批量质量总览与 QC 汇总**：按批次查看运行状态、原始 ERROR/WARNING 计数、去重诊断组数、风险 NOTE 与依赖阻断情况，关联并汇总 `PROC COMPARE` 的快速/全量结果，支持导出不含敏感明细与绝对路径的 UTF-8 CSV 摘要。
- **内存治理**：`saved_outputs` 按 64 MiB LRU 预算优先淘汰已关闭标签页的历史输出；单次运行日志（32 MiB，截断后保留 ERROR/WARNING/风险 NOTE）与 Listing（16 MiB）均有上限保护。
- **数据集血缘与变更影响分析**：纯只读静态解析 `DATA`/`SET`/`MERGE`/`PROC`/`PROC SQL`/`%include` 并支持同文件唯一 `%let` 推断（运行时锁定仍保持保守不展开），叠加运行时观察到的输出并显式标记未解析动态宏表名，区分直接与间接下游，支持从编辑器光标与资源管理器右键直达并定位源码，不提交任何 SAS 代码。
- **数据集浏览与对比**：支持百万行分页浏览、变量结构查看、单列快速统计（缺失率、唯一值、数值均值/分位/极值与高频值）、多选复制动画及内置数据对比引擎（数值/文本单元格比较、SAS Format 解析与差异视图）。
- **快速出表（TFL 四模块）**：在面板中点选逻辑库、数据集与变量（默认分母为 `ADAM.ADSL` 的 `TRT01AN` / `TRT01A`），内置 **SOC/PT 汇总表**、**Shift 偏移表**（二层跨列表头、基线后最差/末次/按访视、多种分类预设与分母口径）、**Change from Baseline 较基线变化汇总表**（并排双列/纵向分行、自动推导 `CHG`/`PCHG`、SAS 默认 `PCTLDEF=5` 分位数与基线访视抑制）以及 **Baseline Summary 人口学与基线特征汇总表**（默认单次读取 `ADAM.ADSL`、智能推荐变量、连续/分类自由切换与排序）；直接调用自研 RTF 排版引擎精确测量折行与行高，高密度生成零超页的横向 ODS TAGSETS.RTF 三线表，支持内嵌实时预览、本地参数即时重排、另存为 `.rtf`、导出 PDF 或进入独立调列宽视图。
- **RTF 报表排版**：自研 RTF 解析、断行、字体与排版引擎，计算真实页码与分节计划页码，支持导出 PDF / EMF。
- **项目管理**：收藏项目、`projects.json` / `settings.json` 持久化、文件夹类型自动检测与资源管理器展开状态记忆。
- **自动更新**：基于 GitHub Releases，通过 Windows 原生 WinHTTP 检查与下载更新（自动兼容系统代理与企业根证书），内置 ZIP 解压、CRC-32 与 PE 头校验及原位替换重启。
- **桌面体验**：临床统计工作台风格界面（圆角悬浮卡片布局、带文字标签的侧边导航栏、Slate-Teal / Paper-Teal 主题与悬浮药丸标签页），统一采用 Lucide 24×24 线性图标，侧边栏内置「自动出表」快捷面板（一键启动 SOC/PT、Shift 偏移表、Change from Baseline 与 Baseline Summary 四个模块并自动发现 `ADAM` 数据集），release 构建不弹出控制台窗口。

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
| `F3` | 运行选中代码（无选区时运行全文） |
| `Ctrl+S` / `Ctrl+N` / `Ctrl+O` | 保存 / 新建 / 打开文件 |
| `Ctrl+F` / `Ctrl+H` | 文件内查找 / 替换 |
| `Ctrl+Shift+F` / `Ctrl+Shift+H` | 工作区查找 / 替换 |
| `Ctrl+G` | 跳转到行 |
| `Ctrl+Space` | 触发代码补全 |
| `Ctrl+/` / `Ctrl+Shift+/` | 注释 / 取消注释选中行 |
| `Ctrl+Shift+L` / `Ctrl+Shift+U` | 选中文本转小写 / 转大写 |
| `F12` / `Alt+Left` | 转到宏定义 / 返回上一位置 |
| `Ctrl+K Ctrl+T` | 切换颜色主题 |
| `Ctrl+Z` / `Ctrl+Y` | 撤销 / 重做 |
| `Ctrl+X` / `Ctrl+C` / `Ctrl+V` / `Ctrl+A` | 剪切 / 复制 / 粘贴 / 全选 |
| `F2` / `Delete` | 资源管理器重命名 / 删除 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | 资源管理器复制 / 剪切 / 粘贴 |
| `Shift+Alt+R` / `Shift+Alt+C` / `Ctrl+K Ctrl+Shift+C` | 在系统资源管理器中显示 / 复制绝对路径 / 复制相对路径 |
| `Ctrl+C` / `Ctrl+Shift+C` / `Shift+Left` / `Shift+Right` | 数据集表格复制 / 带表头复制 / 扩展选区 |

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
├─ ui/               主界面模块化目录（theme / workbench / bottom_panel / batch / lineage_view / modals / dataset_view / find / output / explorer_tree / mod / tests）
├─ projects.rs       项目管理与配置持久化
├─ explorer_state.rs 资源管理器展开状态
├─ explorer_ops.rs   资源管理器文件操作（复制、移动、重命名、回收站删除）
├─ iom_config.rs     IOM 连接配置（DPAPI 加密密码）
├─ syntax.rs         SAS 语法高亮与括号配对
├─ sas_lexer.rs      共享 SAS 词法原语（注释/引号/datalines/标识符）
├─ annotations.rs    SAS 注解系统（解析、展开、补全）
├─ completion.rs     SAS 代码补全引擎
├─ macro_nav.rs      宏定义索引与 `%include` 解析跳转
├─ snippets.rs       代码片段管理与展开
├─ dataset_grid.rs   数据集虚拟分页缓存与单元格多选
├─ batch_overview.rs 批次质量总览、诊断摘要与变量结构逻辑
├─ qc_summary.rs     QC 对比结果汇总与安全 CSV 导出
├─ lineage.rs        数据集血缘与变更影响分析（纯静态解析与缓存索引）
├─ components.rs     分段器、Combobox 等通用控件
├─ updater.rs        GitHub Releases 自动更新
├─ sas/              SAS 引擎与 COM 封装（com / eg_config / fast_io / log / engine/{mod,access,output,metadata,dataset_io,tests}）
├─ diff/             数据集对比引擎与视图（engine / sas_format / view）
├─ tfl/              快速出表工作台：SOC/PT 与 Shift 偏移表（mod / socpt / shift / view）
└─ rtf/              RTF 解析、字体、断行、排版、高密度三线表生成与 PDF/EMF 导出
assets/              应用图标与界面 SVG 图标
```

## 技术栈

- [gpui-kit](https://crates.io/crates/gpui-kit) / GPUI：桌面界面与控件
- `windows` crate：COM、DPAPI、WinHTTP、Shell 等 Windows API
- `serde` / `serde_json`：配置持久化
- `regex`、`globset`、`walkdir`：查找替换与项目扫描
- `flate2`、`crc32fast`：更新包解压与校验
- `embed-resource`：构建期嵌入 Windows 应用图标
