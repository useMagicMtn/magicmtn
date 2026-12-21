use crate::execution;
use crate::Api;
use anyhow::{ensure, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use magicmtn_sdk::ExecResult;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use uuid::Uuid;

const CHUNK_BYTES: usize = 16 * 1024;

#[derive(Deserialize)]
struct Upload {
    temporary: String,
    destination: String,
}

async fn remote(api: &Api, id: Uuid, operation: Value) -> Result<Value> {
    let body = execution::request(
        include_str!("sandbox_cp.py"),
        &[serde_json::to_string(&operation)?],
        30_000,
    )?;
    let result: ExecResult = serde_json::from_value(
        api.request(Method::POST, &format!("v1/sandboxes/{id}/exec"), Some(body))
            .await?,
    )?;
    ensure!(
        !result.timed_out && !result.truncated && result.exit_code == Some(0),
        "sandbox file transfer failed: {}",
        if result.stderr.is_empty() {
            "execution timed out or returned an incomplete result"
        } else {
            &result.stderr
        }
    );
    serde_json::from_str(&result.stdout).context("invalid sandbox file transfer response")
}

pub(crate) async fn run(api: &Api, source: &str, destination: Option<&Path>) -> Result<()> {
    if let Some((id, path)) = source.split_once(':') {
        return download(api, id, path, destination).await;
    }
    let path =
        destination.context("expected a local file to upload: magic computer cp <ID> <FILE>")?;
    upload(api, source, path).await
}

async fn download(api: &Api, id: &str, path: &str, destination: Option<&Path>) -> Result<()> {
    crate::validate_id(id)?;
    // Remote paths use POSIX separators regardless of the CLI's platform.
    let name = path
        .rsplit('/')
        .next()
        .filter(|name| !matches!(*name, "" | "." | ".."))
        .context("remote source must name a regular file")?;
    ensure!(
        !name.contains('\\'),
        "remote filename cannot contain backslashes"
    );
    let destination = destination.unwrap_or_else(|| Path::new(name));
    let destination = if destination.is_dir() {
        destination.join(name)
    } else {
        destination.to_path_buf()
    };
    let sandbox = api
        .request(Method::GET, &format!("v1/sandboxes/{id}"), None)
        .await?;
    let id: Uuid =
        serde_json::from_value(sandbox["id"].clone()).context("invalid sandbox identity")?;
    #[derive(Deserialize)]
    struct Download {
        size: u64,
        sha256: String,
        mode: u32,
    }
    let source: Download =
        serde_json::from_value(remote(api, id, json!({"action":"stat", "path":path})).await?)?;
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary =
        tempfile::NamedTempFile::new_in(parent).context("creating local download file")?;
    let mut checksum = Sha256::new();
    let mut offset = 0_u64;
    while offset < source.size {
        // Base64 and JSON must fit within the execution API's 16 KiB output limit.
        let count = (source.size - offset).min(8 * 1024);
        let response = remote(
            api,
            id,
            json!({
                "action":"read", "path":path, "offset":offset, "count":count, "size":source.size,
            }),
        )
        .await?;
        let data = STANDARD.decode(response["data"].as_str().context("invalid download data")?)?;
        ensure!(
            data.len() as u64 == count,
            "remote file changed during copy"
        );
        temporary
            .write_all(&data)
            .context("writing local download file")?;
        checksum.update(&data);
        offset += count;
    }
    ensure!(
        format!("{:x}", checksum.finalize()) == source.sha256,
        "downloaded file checksum differs"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(source.mode & 0o777))?;
    }
    #[cfg(not(unix))]
    let _ = source.mode;
    temporary
        .persist(&destination)
        .context("saving downloaded file")?;
    println!("Copied {path} to {}", destination.display());
    Ok(())
}

async fn upload(api: &Api, id: &str, path: &Path) -> Result<()> {
    crate::validate_id(id)?;
    ensure!(
        fs::metadata(path)?.is_file(),
        "source must be a regular file"
    );
    let mut file = fs::File::open(path).context("opening local file")?;
    let metadata = file.metadata()?;
    ensure!(metadata.is_file(), "source must be a regular file");
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("source filename must be valid UTF-8")?;
    let sandbox = api
        .request(Method::GET, &format!("v1/sandboxes/{id}"), None)
        .await?;
    let id: Uuid =
        serde_json::from_value(sandbox["id"].clone()).context("invalid sandbox identity")?;
    let upload: Upload =
        serde_json::from_value(remote(api, id, json!({"action":"begin","name":name})).await?)?;
    let result = copy(api, id, &mut file, &metadata, &upload).await;
    if result.is_err()
        && remote(
            api,
            id,
            json!({"action":"abort","temporary":upload.temporary}),
        )
        .await
        .is_err()
    {
        eprintln!("Could not remove incomplete upload {}", upload.temporary);
    }
    result.with_context(|| {
        format!(
            "copy to {} failed or could not be confirmed",
            upload.destination
        )
    })?;
    println!("Copied {} to {}", path.display(), upload.destination);
    Ok(())
}

async fn copy(
    api: &Api,
    id: Uuid,
    file: &mut fs::File,
    metadata: &fs::Metadata,
    upload: &Upload,
) -> Result<()> {
    let mut checksum = Sha256::new();
    let mut buffer = [0; CHUNK_BYTES];
    let mut offset = 0_u64;
    loop {
        let count = file.read(&mut buffer).context("reading local file")?;
        if count == 0 {
            break;
        }
        let response = remote(
            api,
            id,
            json!({
                "action":"write", "temporary":upload.temporary, "offset":offset,
                "data":STANDARD.encode(&buffer[..count]),
            }),
        )
        .await?;
        offset += count as u64;
        ensure!(
            response["offset"] == offset,
            "sandbox acknowledged a different upload offset"
        );
        checksum.update(&buffer[..count]);
    }
    ensure!(offset == metadata.len(), "local file changed during copy");
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o777
    };
    #[cfg(not(unix))]
    let mode = 0o644;
    let response = remote(
        api,
        id,
        json!({
            "action":"commit", "temporary":upload.temporary, "destination":upload.destination,
            "size":offset, "sha256":format!("{:x}",checksum.finalize()), "mode":mode,
        }),
    )
    .await?;
    ensure!(
        response["copied"] == true,
        "sandbox did not confirm the file copy"
    );
    Ok(())
}
