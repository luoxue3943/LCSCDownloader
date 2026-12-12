# LCSC Downloader

> 一个用 Rust 编写的桌面工具，按立创 C 编号生成 Altium 原生原理图和 PCB 文档，并下载官方 STEP 三维模型。

![Rust](https://img.shields.io/badge/Rust-2024-CE422B?style=flat-square&logo=rust&logoColor=white)
![egui](https://img.shields.io/badge/egui%20%2F%20eframe-0.37-4966A0?style=flat-square)
![Tokio](https://img.shields.io/badge/Tokio-334155?style=flat-square)
![reqwest](https://img.shields.io/badge/reqwest-334155?style=flat-square)
![OLE compound files](https://img.shields.io/badge/Format-OLE%20CFB-4A5568?style=flat-square)

[English](./README.md) | **简体中文**

---

## ✨ 功能

- 输入单个或多个立创 C 编号，也可导入 TXT、CSV 或 TSV 文件。编号会统一大小写并去重。
- 可任意组合选择 SchDoc、PcbDoc 与 STEP。应用会记住输出目录和格式选择。
- 分器件查看处理进度，支持取消和重试。补选格式或重试时，可复用已校验的有效输出。

## 🚀 构建与运行

在 Windows 上使用 MSVC 工具链、Cargo 和 Rust 1.95 或更新版本。项目采用 Rust 2024 版，锁定的图形界面依赖要求 Rust 1.95。

```powershell
cargo run --release --locked
```

只构建时执行 `cargo build --release --locked`。Windows 可执行文件位于 `target/release/lcsc-downloader.exe`，程序图标和窗口图标均在构建时嵌入。

在界面中输入或导入 C 编号，勾选至少一种输出格式，选择保存位置后开始下载。默认使用系统下载目录。Windows 配置文件位于 `%LOCALAPPDATA%/LcscDownloader/settings.json`。

## 📦 输出文件

| 格式 | 内容 |
| --- | --- |
| `.SchDoc` | 可编辑的原生原理图文档，包含完整符号及器件的全部子单元。 |
| `.PcbDoc` | 可编辑的原生 PCB 6 文档，包含对应封装及受支持的二维图元。 |
| `.step` | 上游库提供的原始 STEP，在模型可用时独立保存。 |

三种格式全选时，输出结构如下。

```text
<保存位置>/lcsc_downloads/C8734_STM32F103C8T6/
├── STM32F103C8T6.SchDoc
├── STM32F103C8T6.PcbDoc
└── STM32F103C8T6.step
```

工具输出独立的原理图、PCB 文档和可选的三维文件。如果 Altium 工程需要从库中查找封装，请另外添加对应的封装库。工具不生成电路设计、布线、SchLib 或 PcbLib。

上游没有 STEP 时，界面会报告「无模型」并保留选中的 Doc。只选 STEP 且无模型时，任务报失败且不会创建空器件目录。STEP 请求失败时，已完成的 Doc 会保留，重试可补齐模型。

## 🔧 实现原理

| 模块 | 职责 |
| --- | --- |
| [桌面界面](./src/ui.rs)、[输入解析](./src/input.rs)、[设置](./src/config.rs) | 提供 egui 界面，规范化 C 编号，保存用户选择。 |
| [下载模块](./src/download/mod.rs) | 精确匹配 C 编号，用 reqwest 拉取官方资源，通过 Tokio 管理可取消的并发任务。只选 STEP 时跳过二维转换。 |
| [源数据解析](./src/source.rs)、[器件模型](./src/model.rs) | 解析支持的嘉立创 EDA 专业版 SYMBOL 和 FOOTPRINT 1.x 数组行，保留引脚、焊盘编号及资源元数据。 |
| [Altium 写入器](./src/altium/mod.rs)、[校验](./src/validation.rs) | 写入 OLE 复合文档，再回读实际二进制记录，验证必要数据、图元和引脚与焊盘的对应关系。 |
| [文件发布](./src/download/files.rs) | 暂存替换结果，保留其他文件，并在 `lcsc_downloads/.lcsc-backups` 中备份被替换的目录。 |

原理图写入器将符号居中放在至少 5000 × 4000 mil 的网格画布中。PCB 写入器在封装图元边界外各留 250 mil，形成矩形板框。下载 STEP 时，程序先解析器件绑定的模型标识，确认返回内容符合 STEP 文件结构后再保存。

遇到自定义焊盘、逐层焊盘堆叠、超出容差的偏心孔、带内孔填充等不支持的图元时，导出会明确报错。支持范围也不包含嘉立创 EDA 标准版字符串图元和专业版 V3 日志。导出引脚的电气类型统一为 Passive，原始类型保留于 `SourceElectricalType`。如果 ERC 依赖原始语义，请在 Altium 中恢复相应类型，并核对器件引脚、封装和电气行为。

## 📚 数据来源与开发

器件数据来自[嘉立创 EDA](https://lceda.cn/) / [EasyEDA](https://easyeda.com/) 官方库。输出保留上游来源及版权字段。格式参考、依赖和上游署名见 [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md)，开发约定及格式检查、Clippy 和构建命令见 [AGENTS.md](./AGENTS.md)。

[珞雪](https://github.com/luoxue3943)
