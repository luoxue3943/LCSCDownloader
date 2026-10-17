//! 执行可取消批次，按选择发布 Doc 与官方 STEP，保留已有的其他文件。 / Run cancellable batches that publish selected Docs and official STEP while preserving other existing files.
mod client;
mod files;
mod step;

use crate::{
    config::DownloadFormats,
    input::safe_name,
    validation::{validate_pcb, validate_schematic, validate_selected, validate_step},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, mpsc::Sender},
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinSet};
use tokio_util::sync::CancellationToken;

pub const OUTPUT_DIRECTORY: &str = "lcsc_downloads";

/// 在用户选择的保存位置下统一收纳器件，供下载与打开目录操作复用。 / Group component outputs beneath the selected save location for both downloading and opening the folder.
pub fn output_directory(base: &Path) -> PathBuf {
    base.join(OUTPUT_DIRECTORY)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StepStatus {
    #[default]
    Pending,
    NotSelected,
    Ready,
    Missing,
    Failed,
}

impl StepStatus {
    /// 区分未选、待处理、完成、无模型与失败，避免把未请求或缺少模型误报为下载成功。 / Distinguish unselected, pending, ready, absent, and failed states without misreporting an unrequested or missing model as downloaded.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "—",
            Self::NotSelected => "未选择",
            Self::Ready => "完成",
            Self::Missing => "无模型",
            Self::Failed => "失败",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DownloadRequest {
    pub ids: Vec<String>,
    pub directory: PathBuf,
    pub parallel: usize,
    pub formats: DownloadFormats,
}
#[derive(Clone, Debug)]
pub struct DownloadEvent {
    pub id: String,
    pub model: Option<String>,
    pub status: String,
    /// 完成标记的顺序固定为 PcbDoc、SchDoc，与界面列对应。 / Completion flags follow the fixed PcbDoc, SchDoc order used by the UI columns.
    pub files: [bool; 2],
    pub step: StepStatus,
    pub formats: DownloadFormats,
    /// 每个唯一器件仅报告一次终态，避免界面重复累计完成数。 / Report one terminal event per unique component to prevent duplicate completion counts in the UI.
    pub finished: bool,
    pub success: bool,
    /// 复用完整输出仍计入处理进度，但应与新下载成功分开统计。 / Reused complete output counts toward processing progress but is tallied separately from new downloads.
    pub skipped: bool,
    pub folder: Option<PathBuf>,
    pub detail: Option<String>,
}
impl DownloadEvent {
    /// 为指定器件创建尚未完成的等待事件。 / Create a pending, unfinished event for the given component.
    fn new(id: String, formats: DownloadFormats) -> Self {
        Self {
            id,
            model: None,
            status: "等待下载".into(),
            files: [false; 2],
            step: if formats.step {
                StepStatus::Pending
            } else {
                StepStatus::NotSelected
            },
            formats,
            finished: false,
            success: false,
            skipped: false,
            folder: None,
            detail: None,
        }
    }

    /// 更新状态并发送事件快照，接收端关闭时忽略发送失败。 / Update the status and send an event snapshot, ignoring send failure if the receiver has closed.
    fn report(&mut self, status: &str, tx: &Sender<Self>) {
        self.status = status.into();
        let _ = tx.send(self.clone());
    }
}

/// 去重并限流执行可取消的批次，为各器件汇报终态。 / Deduplicate and limit a cancellable batch, reporting a terminal state for each component.
pub async fn run(
    request: DownloadRequest,
    tx: Sender<DownloadEvent>,
    cancel: CancellationToken,
) -> Result<()> {
    validate_ids(&request.ids)?;
    ensure!(request.formats.any(), "请至少选择一种下载类型");
    let formats = request.formats;
    let directory = output_directory(&request.directory);
    std::fs::create_dir_all(&directory).context("创建下载目录失败")?;
    let root = std::fs::canonicalize(directory)?;
    let gate = Arc::new(Semaphore::new(request.parallel.clamp(1, 4)));
    let client = client::Client::new()?;
    let mut seen = HashSet::new();
    let mut jobs = JoinSet::new();
    for id in request.ids.into_iter().filter(|id| seen.insert(id.clone())) {
        let (gate, client, root, tx, cancel) = (
            gate.clone(),
            client.clone(),
            root.clone(),
            tx.clone(),
            cancel.clone(),
        );
        jobs.spawn(async move {
            let mut event = DownloadEvent::new(id, formats);
            let permit = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                permit = gate.acquire_owned() => Some(permit)
            };
            if permit.is_none() {
                event.finished = true;
                event.report("已取消", &tx);
                return;
            }
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(anyhow::anyhow!("已取消")),
                result = tokio::time::timeout(
                    Duration::from_secs(300),
                    one(&client, &root, &mut event, &tx, &cancel)
                ) => result.context("下载超时，请稍后重试").and_then(|r| r),
            };
            event.finished = true;
            match result {
                Ok(()) => {
                    event.success = true;
                    let status = if event.skipped {
                        event.status.as_str()
                    } else if event.step == StepStatus::Missing {
                        "下载完成（无 STEP 模型）"
                    } else {
                        "下载完成"
                    }
                    .to_owned();
                    event.report(&status, &tx);
                }
                Err(error) => {
                    event.detail = Some(format!("{error:#}"));
                    event.report(
                        if cancel.is_cancelled() {
                            "已取消"
                        } else {
                            "失败 / 不完整"
                        },
                        &tx,
                    );
                }
            }
        });
    }
    while let Some(result) = jobs.join_next().await {
        result.context("下载线程异常退出")?;
    }
    Ok(())
}

/// 仅补齐选中的文件，独立处理 STEP，并在发布时保留既有的其他输出。 / Complete only selected files, handle STEP independently, and preserve other existing output when publishing.
async fn one(
    client: &client::Client,
    root: &Path,
    event: &mut DownloadEvent,
    tx: &Sender<DownloadEvent>,
    cancel: &CancellationToken,
) -> Result<()> {
    event.report("查询型号", tx);
    let product = client.product(&event.id).await?;
    let model = product["model"].as_str().context("没有型号")?;
    let name = safe_name(model)?;
    event.model = Some(model.to_owned());
    let formats = event.formats;
    let destination = root.join(format!("{}_{}", event.id, name));
    let staging = tempfile::Builder::new()
        .prefix(".lcsc-tmp-")
        .tempdir_in(root)?;
    let ready = staging.path().join("ready");
    std::fs::create_dir(&ready)?;
    files::stage_existing(&destination, &ready)?;
    let mut schematic = formats
        .schematic
        .then(|| std::fs::read(ready.join(format!("{name}.SchDoc"))).ok())
        .flatten()
        .filter(|bytes| validate_schematic(bytes, &name, &event.id).is_ok());
    let mut pcb = formats
        .pcb
        .then(|| std::fs::read(ready.join(format!("{name}.PcbDoc"))).ok())
        .flatten()
        .filter(|bytes| validate_pcb(bytes, &event.id).is_ok());
    if validate_selected(schematic.as_deref(), pcb.as_deref(), &name, &event.id).is_err() {
        schematic = None;
        pcb = None;
    }
    event.files = [pcb.is_some(), schematic.is_some()];
    if event.files.iter().any(|complete| *complete) {
        event.folder = Some(destination.clone());
    }
    let need_schematic = formats.schematic && schematic.is_none();
    let need_pcb = formats.pcb && pcb.is_none();
    let mut changed = need_schematic || need_pcb;
    if changed {
        event.report("获取符号与封装", tx);
        let mut component = client.component(&product).await?;
        // 两类 Doc 共享源编号校验，但只调用选中文件的写入器；STEP 不依赖二维转换。 / Docs share source identifier checks but invoke only selected writers; STEP does not depend on 2D conversion.
        component.model = name.clone();
        if need_schematic {
            event.report("生成 SchDoc", tx);
            schematic = Some(crate::altium::render_schematic(&component)?);
        }
        if need_pcb {
            event.report("生成 PcbDoc", tx);
            pcb = Some(crate::altium::render_pcb(&component)?);
        }
    }
    validate_selected(schematic.as_deref(), pcb.as_deref(), &name, &event.id)?;
    let cached_step = if formats.step {
        std::fs::read(ready.join(format!("{name}.step")))
            .ok()
            .filter(|bytes| validate_step(bytes).is_ok())
    } else {
        None
    };
    let step = if !formats.step {
        Ok(None)
    } else if let Some(bytes) = cached_step {
        event.step = StepStatus::Ready;
        event.folder = Some(destination.clone());
        Ok(Some(bytes))
    } else {
        event.report("获取 STEP 三维模型", tx);
        let result = step::download(client, &product).await;
        event.step = match &result {
            Ok(Some(_)) => {
                changed = true;
                StepStatus::Pending
            }
            Ok(None) => StepStatus::Missing,
            Err(_) => StepStatus::Failed,
        };
        result
    };
    // 没有任何输出的 STEP 单选任务不创建空器件目录，也不记作下载成功。 / A STEP-only request with no output neither creates an empty component directory nor counts as successful.
    if formats.step && !formats.schematic && !formats.pcb && matches!(step, Ok(None)) {
        bail!("该器件上游未提供 STEP 模型");
    }
    ensure!(!cancel.is_cancelled(), "已取消");
    if changed {
        if let Some(bytes) = &schematic {
            std::fs::write(ready.join(format!("{name}.SchDoc")), bytes)?;
        }
        if let Some(bytes) = &pcb {
            std::fs::write(ready.join(format!("{name}.PcbDoc")), bytes)?;
        }
        if let Ok(Some(bytes)) = &step {
            std::fs::write(ready.join(format!("{name}.step")), bytes)?;
        }
        event.report("校验下载文件", tx);
        let saved_schematic = formats
            .schematic
            .then(|| std::fs::read(ready.join(format!("{name}.SchDoc"))))
            .transpose()?;
        let saved_pcb = formats
            .pcb
            .then(|| std::fs::read(ready.join(format!("{name}.PcbDoc"))))
            .transpose()?;
        validate_selected(
            saved_schematic.as_deref(),
            saved_pcb.as_deref(),
            &name,
            &event.id,
        )?;
        if matches!(step, Ok(Some(_))) {
            validate_step(&std::fs::read(ready.join(format!("{name}.step")))?)?;
        }
        ensure!(!cancel.is_cancelled(), "已取消");
        event.report("保存文件", tx);
        files::publish(&ready, &destination, root)?;
        event.files = [formats.pcb, formats.schematic];
        if matches!(step, Ok(Some(_))) {
            event.step = StepStatus::Ready;
        }
        event.folder = Some(destination);
    }
    if let Err(error) = step {
        return Err(error.context("STEP 下载失败，已完成的文件予以保留"));
    }
    if !changed {
        event.skipped = true;
        event.status = if event.step == StepStatus::Missing {
            "所选 Doc 已完整，跳过（无 STEP 模型）"
        } else {
            "所选文件已完整，跳过"
        }
        .into();
    }
    Ok(())
}

/// 要求任务列表非空，且各编号已符合规范化的 C 编号格式。 / Require a nonempty task list whose IDs already follow the normalized C ID format.
pub fn validate_ids(ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        bail!("请先输入立创 C 编号");
    }
    ensure!(
        ids.iter()
            .all(|id| crate::input::parse_ids(id) == [id.clone()]),
        "无效的立创编号"
    );
    Ok(())
}
