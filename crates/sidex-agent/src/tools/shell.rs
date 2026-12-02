use super::{get_int, get_str, get_str_or, resolve_path, Args};
use crate::ToolContext;
use anyhow::{bail, Result};
use std::time::Duration;
use tokio::process::Command;

pub fn run(args: &Args, ctx: &ToolContext) -> Result<String> {
    let command = get_str(args, "command");
    if command.is_empty() {
        bail!("command is required");
    }
    let timeout_sec = get_int(args, "timeout", 30).clamp(1, 300) as u64;
    let work_dir = resolve_path(ctx, get_str_or(args, "working_directory", &ctx.cwd));

    if !std::path::Path::new(&work_dir).is_dir() {
        bail!("working_directory {work_dir:?} does not exist");
    }

    #[cfg(windows)]
    let mut shell = {
        let mut shell = Command::new("cmd.exe");
        shell
            .args(["/D", "/S", "/C"])
            .raw_arg(format!("\"{command}\""))
            .creation_flags(0x0800_0000);
        shell
    };
    #[cfg(not(windows))]
    let mut shell = {
        let mut shell = Command::new("sh");
        shell.args(["-c", command]);
        shell
    };
    shell.current_dir(&work_dir).kill_on_drop(true);

    let timeout = Duration::from_secs(timeout_sec);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let output = runtime
        .block_on(async { tokio::time::timeout(timeout, shell.output()).await })
        .map_err(|_| anyhow::anyhow!("command timed out after {timeout_sec}s"))?
        .map_err(|e| anyhow::anyhow!("failed to run shell: {e}"))?;

    let mut result = String::from_utf8_lossy(&output.stdout).into_owned();
    result.push_str(&String::from_utf8_lossy(&output.stderr));
    if let Some(code) = output.status.code().filter(|&code| code != 0) {
        result.push_str(&format!("\nexit code: {code}"));
    }
    if result.is_empty() {
        result = "(command produced no output)".into();
    }
    if result.len() > 100_000 {
        result.truncate(result.floor_char_boundary(100_000));
        result.push_str("\n...(truncated)");
    }
    Ok(result)
}
