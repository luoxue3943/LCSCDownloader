//! 执行可取消批次，每个器件发布两份 Doc 及上游提供的 STEP 模型。 / Run cancellable batches and publish two Doc files plus the STEP model supplied upstream for each component.
mod client;
mod files;
mod step;

use crate::{
    input::safe_name,
    validation::{validate_complete, validate_documents},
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
    Ready,
    Missing,
    Failed,
}

impl StepStatus {
    /// 区分尚未处理、下载完成、上游未提供和请求失败，避免把缺少模型误报为成功下载。 / Distinguish pending, downloaded, absent upstream, and failed states without misreporting a missing model as downloaded.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "—",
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
}
#[derive(Clone, Debug)]
pub struct DownloadEvent {
    pub id: String,
    pub model: Option<String>,
    pub status: String,
    /// 完成标记的顺序固定为 PcbDoc、SchDoc，与界面列对应。 / Completion flags follow the fixed PcbDoc, SchDoc order used by the UI columns.
    pub files: [bool; 2],
    pub step: StepStatus,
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
    fn new(id: String) -> Self {
        Self {
            id,
            model: None,
            status: "等待下载".into(),
            files: [false; 2],
            step: StepStatus::Pending,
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
            let mut event = DownloadEvent::new(id);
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

/// 复用已校验文档并补齐 STEP；模型请求失败时保留两份 Doc 供单独重试。 / Reuse validated documents and add STEP, retaining both Doc files for retry if the model request fails.
async fn one(
    client: &client::Client,
    root: &std::path::Path,
    event: &mut DownloadEvent,
    tx: &Sender<DownloadEvent>,
    cancel: &CancellationToken,
) -> Result<()> {
    event.report("查询型号", tx);
    let product = client.product(&event.id).await?;
    let model = product["model"].as_str().context("没有型号")?;
    let name = safe_name(model)?;
    event.model = Some(model.to_owned());
    let destination = root.join(format!("{}_{}", event.id, name));
    let existing =
        destination.exists() && validate_complete(&destination, &name, &event.id).is_ok();
    if existing && destination.join(format!("{name}.step")).is_file() {
        event.files = [true; 2];
        event.step = StepStatus::Ready;
        event.folder = Some(destination);
        event.skipped = true;
        event.status = "已完整，跳过".into();
        return Ok(());
    }
    let documents = if existing {
        event.files = [true; 2];
        event.folder = Some(destination.clone());
        crate::altium::Documents {
            schematic: std::fs::read(destination.join(format!("{name}.SchDoc")))?,
            pcb: std::fs::read(destination.join(format!("{name}.PcbDoc")))?,
        }
    } else {
        event.report("获取符号与封装", tx);
        let mut component = client.component(&product).await?;
        // 文档内型号与安全文件名保持一致，以满足后续身份校验。 / Keep internal model names consistent with safe filenames for subsequent identity validation.
        component.model = name.clone();
        event.report("生成 SchDoc / PcbDoc", tx);
        crate::altium::render(&component)?
    };
    validate_documents(&documents.schematic, &documents.pcb, &name, &event.id)?;
    event.report("获取 STEP 三维模型", tx);
    let step = step::download(client, &product).await;
    event.step = match &step {
        Ok(Some(_)) => StepStatus::Pending,
        Ok(None) => StepStatus::Missing,
        Err(_) => StepStatus::Failed,
    };
    if existing && !matches!(step, Ok(Some(_))) {
        return match step {
            Ok(None) => {
                event.skipped = true;
                event.status = "已完整，跳过（无 STEP 模型）".into();
                Ok(())
            }
            Err(error) => Err(error.context("Doc 已保存，STEP 下载失败")),
            Ok(Some(_)) => unreachable!(),
        };
    }
    ensure!(!cancel.is_cancelled(), "已取消");
    // 文档与有效模型先在同一文件系统暂存，检查完成后再替换输出目录。 / Stage documents and any valid model on the same filesystem before checking and replacing the output directory.
    let staging = tempfile::Builder::new()
        .prefix(".lcsc-tmp-")
        .tempdir_in(root)?;
    let ready = staging.path().join("ready");
    std::fs::create_dir(&ready)?;
    std::fs::write(ready.join(format!("{name}.SchDoc")), documents.schematic)?;
    std::fs::write(ready.join(format!("{name}.PcbDoc")), documents.pcb)?;
    if let Ok(Some(bytes)) = &step {
        std::fs::write(ready.join(format!("{name}.step")), bytes)?;
    }
    event.report("校验下载文件", tx);
    validate_complete(&ready, &name, &event.id)?;
    ensure!(!cancel.is_cancelled(), "已取消");
    event.report("保存文件", tx);
    files::publish(&ready, &destination, root)?;
    event.files = [true; 2];
    if matches!(step, Ok(Some(_))) {
        event.step = StepStatus::Ready;
    }
    event.folder = Some(destination);
    if let Err(error) = step {
        return Err(error.context("Doc 已保存，STEP 下载失败"));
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
