//! 解析官方三维模型资源标识并下载原始 STEP，不改写模型几何。 / Resolve official 3D resource identifiers and download original STEP data without rewriting its geometry.
use super::client::Client;
use crate::validation::validate_step;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

/// 仅接受可安全拼接到官方接口路径的资源标识。 / Accept only resource identifiers safe to append to official API paths.
fn resource_id(value: &str) -> Result<&str> {
    ensure!(
        !value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-'),
        "三维模型资源标识无效"
    );
    Ok(value)
}

/// 兼容资源详情中的直接文件标识与 dataStr 内的模型文件名。 / Support direct file identifiers and model filenames encoded inside resource dataStr.
fn model_file(detail: &Value) -> Option<String> {
    let detail = detail.get("result").unwrap_or(detail);
    if let Some(id) = detail["3d_model_uuid"].as_str().filter(|s| !s.is_empty()) {
        return Some(id.into());
    }
    let data = detail.get("dataStr")?;
    let data: Value = if let Some(text) = data.as_str() {
        serde_json::from_str(text).ok()?
    } else {
        data.clone()
    };
    data["model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// 先解析资源详情，再兼容表单查询；绑定标识可直接指向 STEP，元数据失败不代表模型缺失。 / Resolve resource details with a form-query fallback; metadata failure does not imply an absent model because the bound ID may directly identify STEP.
async fn resolve_file(client: &Client, seed: &str) -> Result<String> {
    if let Ok(detail) = client
        .json(&format!(
            "https://pro.lceda.cn/api/components/{seed}?uuid={seed}"
        ))
        .await
        && let Some(model) = model_file(&detail)
    {
        return Ok(model);
    }
    let detail = client
        .post_json(
            "https://pro.lceda.cn/api/components/searchByIds?forceOnline=1",
            &[("uuids[]", seed), ("dataStr", "yes")],
        )
        .await?;
    let detail = detail["result"]
        .as_array()
        .and_then(|items| items.first())
        .context("模型详情没有资源记录")?;
    model_file(detail).context("模型详情没有 STEP 文件标识")
}

/// 查询模型资源再下载原始 STEP，仅上游未绑定模型时返回空值。 / Resolve the model resource and download original STEP, returning none only when upstream has no model binding.
pub(super) async fn download(client: &Client, product: &Value) -> Result<Option<Vec<u8>>> {
    let mut seed = product["attributes"]["3D Model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from);
    if seed.is_none()
        && let Some(device) = product["device_uuid"].as_str().filter(|s| !s.is_empty())
    {
        resource_id(device)?;
        let device = client
            .post_json(
                "https://pro.lceda.cn/api/devices/searchByIds",
                &[("uuids[]", device)],
            )
            .await?;
        let attributes = device["result"]
            .as_array()
            .and_then(|items| items.first())
            .context("器件详情未返回，无法确认三维模型")?;
        seed = attributes["attributes"]["3D Model"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from);
    }
    let Some(seed) = seed else {
        return Ok(None);
    };
    resource_id(&seed)?;
    let resolved = resolve_file(client, &seed).await;
    let mut candidates = Vec::new();
    let mut errors = Vec::new();
    match &resolved {
        Ok(model) => match resource_id(model) {
            Ok(model) if model != seed => candidates.push(model),
            Ok(_) => {}
            Err(error) => errors.push(format!("模型详情：{error:#}")),
        },
        Err(error) => errors.push(format!("模型详情：{error:#}")),
    }
    // 始终保留器件精确绑定的 UUID 作为回退，不以详情接口的 404 判定模型缺失。 / Always retain the component's exact bound UUID as a fallback rather than treating a metadata 404 as model absence.
    candidates.push(seed.as_str());
    for model in candidates {
        match client
            .bytes(&format!(
                "https://modules.lceda.cn/qAxj6KHrDKw4blvCG8QJPs7Y/{model}"
            ))
            .await
        {
            Ok(bytes) => match validate_step(&bytes) {
                Ok(()) => return Ok(Some(bytes)),
                Err(error) => errors.push(format!("STEP {model}：{error:#}")),
            },
            Err(error) => errors.push(format!("STEP {model}：{error:#}")),
        }
    }
    bail!("STEP 下载失败：{}", errors.join("；"))
}
