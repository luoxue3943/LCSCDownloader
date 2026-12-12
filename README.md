# LCSC Downloader

> A Rust desktop tool that takes LCSC C-numbers, generates native Altium schematic and PCB documents, and downloads official STEP models.

![Rust](https://img.shields.io/badge/Rust-2024-CE422B?style=flat-square&logo=rust&logoColor=white)
![egui](https://img.shields.io/badge/egui%20%2F%20eframe-0.37-4966A0?style=flat-square)
![Tokio](https://img.shields.io/badge/Tokio-334155?style=flat-square)
![reqwest](https://img.shields.io/badge/reqwest-334155?style=flat-square)
![OLE compound files](https://img.shields.io/badge/Format-OLE%20CFB-4A5568?style=flat-square)

**English** | [简体中文](./README_zh.md)

---

## ✨ Features

- Enter one or more LCSC C-numbers or import a TXT, CSV, or TSV file. C-numbers are normalized and deduplicated.
- Select any combination of SchDoc, PcbDoc, and STEP. The app remembers your output location and format choices.
- Track each component separately and cancel or retry a batch. Valid existing outputs can be reused when you add a format or retry a download.

## 🚀 Build and run

On Windows, use the MSVC toolchain with Cargo and Rust 1.95 or later. The project uses the Rust 2024 edition. Its locked GUI dependencies require Rust 1.95.

```powershell
cargo run --release --locked
```

To build without launching, run `cargo build --release --locked`. The Windows executable is `target/release/lcsc-downloader.exe`. The Windows icon and window image are embedded at build time.

In the app, enter or import C-numbers, choose one or more output types, pick a save location, and start the download. The default location is the system Downloads folder. On Windows, the preferences are stored at `%LOCALAPPDATA%/LcscDownloader/settings.json`.

## 📦 Outputs

| Format | Contents |
| --- | --- |
| `.SchDoc` | Editable native schematic document containing the complete component symbol, including all subunits. |
| `.PcbDoc` | Editable native PCB 6 document containing the corresponding footprint and its supported 2D geometry. |
| `.step` | Original STEP file supplied by the upstream library, saved separately when available. |

With all formats selected, the output follows this layout.

```text
<save location>/lcsc_downloads/C8734_STM32F103C8T6/
├── STM32F103C8T6.SchDoc
├── STM32F103C8T6.PcbDoc
└── STM32F103C8T6.step
```

The output consists of standalone documents and an optional 3D file. If your Altium project needs to resolve the footprint from a library, add that library separately. The application does not generate a circuit, routing, or Altium library files.

If the upstream library has no STEP model, the app reports that status and keeps any requested documents. A STEP-only request without a model fails without creating an empty component folder. If the STEP request fails, any completed documents are retained so a retry can fill in the missing model.

## 🔧 How it works

| Area | Responsibility |
| --- | --- |
| [Desktop UI](./src/ui.rs), [input](./src/input.rs), [settings](./src/config.rs) | Run the egui interface, normalize C-numbers, and remember selections. |
| [Downloader](./src/download/mod.rs) | Match the exact C-number, fetch official resources with reqwest, and coordinate concurrent, cancellable tasks with Tokio. STEP-only tasks skip 2D conversion. |
| [Source parser](./src/source.rs), [component model](./src/model.rs) | Parse supported EasyEDA Pro SYMBOL and FOOTPRINT 1.x array-line records, preserving pin and pad identifiers and resource metadata. |
| [Altium writer](./src/altium/mod.rs), [validator](./src/validation.rs) | Write OLE compound documents, read the generated binary data back, and check required records, geometry, and pin/pad correspondence. |
| [File publishing](./src/download/files.rs) | Stage replacements, preserve other files, and keep replaced directories in `lcsc_downloads/.lcsc-backups`. |

The schematic writer centers the symbol on a gridded canvas at least 5000 × 4000 mil in size. The PCB writer pads the geometry bounds by 250 mil on each side to create the board outline. The STEP path resolves the component's model identifier and checks that the response contains a STEP document before saving it.

Unsupported objects such as custom pads, per-layer pad stacks, offset holes beyond tolerance, and fills with holes fail explicitly. EasyEDA Standard records and Pro V3 logs are outside the supported input formats. Schematic pins are exported as Passive for compatibility, with the original electrical type stored as `SourceElectricalType`. Restore the required electrical types in Altium if you rely on ERC. Review the resulting pin mapping, footprint dimensions, and electrical behavior in your project.

## 📚 Sources and development

Component data comes from the official [JLCEDA](https://lceda.cn/) / [EasyEDA](https://easyeda.com/) library. The project preserves the upstream source and copyright fields. Format references, dependency attributions, and upstream notices are listed in [THIRD-PARTY-NOTICES.md](./THIRD-PARTY-NOTICES.md). See [AGENTS.md](./AGENTS.md) for project development conventions and the formatting, Clippy, and build commands.

[Luoxue](https://github.com/luoxue3943)
