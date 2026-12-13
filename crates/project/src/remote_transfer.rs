use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use anyhow::{Context as _, Result, anyhow};
use futures::channel::mpsc::UnboundedSender;
use parking_lot::Mutex;

pub const DEFAULT_FAST_TRANSFER_THRESHOLD_MB: u64 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferChannel {
    FastRpc,
    Rsync,
    TarStream,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferItemMeta {
    pub is_dir: bool,
    pub size_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct TransferProgress {
    pub channel: TransferChannel,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub percentage: Option<u8>,
    pub speed_bytes_per_sec: f64,
    pub current_item: Option<String>,
}

#[derive(Clone, Default)]
pub struct TransferCancelHandle {
    cancelled: Arc<AtomicBool>,
    active_pids: Arc<Mutex<Vec<u32>>>,
}

impl TransferCancelHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn register_pid(&self, pid: u32) {
        if self.is_cancelled() {
            kill_pid(pid);
            return;
        }
        self.active_pids.lock().push(pid);
    }

    pub fn unregister_pid(&self, pid: u32) {
        self.active_pids.lock().retain(|&p| p != pid);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let pids: Vec<u32> = self.active_pids.lock().drain(..).collect();
        for pid in pids {
            kill_pid(pid);
        }
    }
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        let _ = util::command::new_std_command("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
    #[cfg(windows)]
    {
        let _ = util::command::new_std_command("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .status();
    }
}

pub fn threshold_bytes_from_mb(mb: u64) -> u64 {
    mb.saturating_mul(1024 * 1024)
}

pub fn should_use_fast_channel(items: &[TransferItemMeta], threshold_bytes: u64) -> bool {
    items.len() == 1 && !items[0].is_dir && items[0].size_bytes < threshold_bytes
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_speed(bytes_per_sec: f64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes_per_sec >= GB {
        format!("{:.2} GB/s", bytes_per_sec / GB)
    } else if bytes_per_sec >= MB {
        format!("{:.1} MB/s", bytes_per_sec / MB)
    } else if bytes_per_sec >= KB {
        format!("{:.1} KB/s", bytes_per_sec / KB)
    } else {
        format!("{:.0} B/s", bytes_per_sec)
    }
}

pub fn shell_quote_posix(s: &str) -> String {
    let mut quoted = String::with_capacity(s.len() + 2);
    quoted.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// Parses a single `rsync --info=progress2` line, e.g.:
/// `  42,500,000  35%   18.40MB/s    0:00:04`
pub fn parse_rsync_progress2_line(line: &str) -> Option<(u64, u8, f64)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() < 3 {
        return None;
    }

    let pct_idx = tokens.iter().position(|t| t.ends_with('%'))?;
    if pct_idx == 0 || pct_idx + 1 >= tokens.len() {
        return None;
    }

    let bytes_str = tokens[pct_idx - 1].replace(',', "");
    let transferred_bytes = bytes_str.parse::<u64>().ok()?;

    let pct_str = tokens[pct_idx].trim_end_matches('%');
    let percentage = pct_str.parse::<u8>().ok()?.min(100);

    let speed_token = tokens[pct_idx + 1];
    let speed_bytes_per_sec = parse_rsync_speed(speed_token).unwrap_or(0.0);

    Some((transferred_bytes, percentage, speed_bytes_per_sec))
}

fn parse_rsync_speed(token: &str) -> Option<f64> {
    let token = token.trim_end_matches("/s");
    let (num_str, multiplier) = if let Some(s) = token.strip_suffix("GB") {
        (s, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(s) = token.strip_suffix("MB") {
        (s, 1024.0 * 1024.0)
    } else if let Some(s) = token.strip_suffix("kB").or_else(|| token.strip_suffix("KB")) {
        (s, 1024.0)
    } else if let Some(s) = token.strip_suffix('B') {
        (s, 1.0)
    } else {
        return None;
    };
    let val = num_str.replace(',', "").parse::<f64>().ok()?;
    Some(val * multiplier)
}

fn local_rsync_available() -> bool {
    util::command::new_std_command("rsync")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn remote_rsync_available(ssh_options: &[String], ssh_dest: &[String]) -> bool {
    let mut cmd = util::command::new_std_command("ssh");
    cmd.args(ssh_options);
    cmd.args(ssh_dest);
    cmd.arg("command -v rsync >/dev/null 2>&1");
    cmd.stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn build_rsync_ssh_arg(ssh_options: &[String]) -> String {
    let mut parts = vec!["ssh".to_string()];
    for opt in ssh_options {
        parts.push(shell_quote_posix(opt));
    }
    parts.join(" ")
}

#[derive(Clone, Debug)]
pub struct HighSpeedTransferSpec {
    pub ssh_options: Vec<String>,
    pub ssh_dest: Vec<String>,
    pub total_bytes: u64,
}

pub fn upload_via_high_speed_channel(
    spec: &HighSpeedTransferSpec,
    local_paths: &[PathBuf],
    remote_target_dir: &str,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<TransferChannel> {
    if cancel.is_cancelled() {
        return Err(anyhow!("Transfer cancelled"));
    }

    if local_rsync_available() && remote_rsync_available(&spec.ssh_options, &spec.ssh_dest) {
        run_rsync_upload(spec, local_paths, remote_target_dir, cancel, progress_tx)?;
        return Ok(TransferChannel::Rsync);
    }

    run_tar_upload(spec, local_paths, remote_target_dir, cancel, progress_tx)?;
    Ok(TransferChannel::TarStream)
}

pub fn download_via_high_speed_channel(
    spec: &HighSpeedTransferSpec,
    remote_paths: &[String],
    local_target_dir: &Path,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<TransferChannel> {
    if cancel.is_cancelled() {
        return Err(anyhow!("Transfer cancelled"));
    }

    if local_rsync_available() && remote_rsync_available(&spec.ssh_options, &spec.ssh_dest) {
        run_rsync_download(spec, remote_paths, local_target_dir, cancel, progress_tx)?;
        return Ok(TransferChannel::Rsync);
    }

    run_tar_download(spec, remote_paths, local_target_dir, cancel, progress_tx)?;
    Ok(TransferChannel::TarStream)
}

fn run_rsync_upload(
    spec: &HighSpeedTransferSpec,
    local_paths: &[PathBuf],
    remote_target_dir: &str,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<()> {
    let dest_host = spec
        .ssh_dest
        .last()
        .ok_or_else(|| anyhow!("missing SSH destination"))?;
    let mut cmd = util::command::new_std_command("rsync");
    cmd.args(["-az", "--info=progress2", "-e", &build_rsync_ssh_arg(&spec.ssh_options)]);
    for path in local_paths {
        cmd.arg(path);
    }
    let remote_dest = format!(
        "{}:{}",
        dest_host,
        shell_quote_posix(&format!("{}/", remote_target_dir.trim_end_matches('/')))
    );
    cmd.arg(remote_dest);
    run_rsync_process(cmd, spec.total_bytes, cancel, progress_tx)
}

fn run_rsync_download(
    spec: &HighSpeedTransferSpec,
    remote_paths: &[String],
    local_target_dir: &Path,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<()> {
    let dest_host = spec
        .ssh_dest
        .last()
        .ok_or_else(|| anyhow!("missing SSH destination"))?;
    let mut cmd = util::command::new_std_command("rsync");
    cmd.args(["-az", "--info=progress2", "-e", &build_rsync_ssh_arg(&spec.ssh_options)]);
    for remote_path in remote_paths {
        cmd.arg(format!("{}:{}", dest_host, shell_quote_posix(remote_path)));
    }
    cmd.arg(local_target_dir);
    run_rsync_process(cmd, spec.total_bytes, cancel, progress_tx)
}

fn run_rsync_process(
    mut cmd: Command,
    total_bytes: u64,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<()> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().context("failed to spawn rsync")?;
    let pid = child.id();
    cancel.register_pid(pid);

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    if let Some(ref mut out) = stdout {
        let mut buf = [0u8; 4096];
        let mut line_buf = String::new();
        loop {
            if cancel.is_cancelled() {
                break;
            }
            match out.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    for ch in chunk.chars() {
                        if ch == '\r' || ch == '\n' {
                            if let Some((transferred, pct, speed)) =
                                parse_rsync_progress2_line(&line_buf)
                            {
                                let _ = progress_tx.unbounded_send(TransferProgress {
                                    channel: TransferChannel::Rsync,
                                    transferred_bytes: transferred,
                                    total_bytes: total_bytes.max(transferred),
                                    percentage: Some(pct),
                                    speed_bytes_per_sec: speed,
                                    current_item: None,
                                });
                            }
                            line_buf.clear();
                        } else {
                            line_buf.push(ch);
                        }
                    }
                }
                Err(err) => {
                    log::debug!("rsync stdout read error: {err}");
                    break;
                }
            }
        }
    }

    let status = child.wait();
    cancel.unregister_pid(pid);

    if cancel.is_cancelled() {
        return Err(anyhow!("Transfer cancelled"));
    }

    let status = status.context("failed to wait for rsync")?;
    if !status.success() {
        let mut err_msg = String::new();
        if let Some(ref mut err_reader) = stderr {
            let _ = err_reader.read_to_string(&mut err_msg);
        }
        return Err(anyhow!("rsync failed ({status}): {}", err_msg.trim()));
    }
    Ok(())
}

fn run_tar_upload(
    spec: &HighSpeedTransferSpec,
    local_paths: &[PathBuf],
    remote_target_dir: &str,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<()> {
    let mut by_parent: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for path in local_paths {
        let parent = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| anyhow!("invalid local path: {}", path.display()))?
            .to_string();
        if let Some((_, names)) = by_parent.iter_mut().find(|(p, _)| p == &parent) {
            names.push(name);
        } else {
            by_parent.push((parent, vec![name]));
        }
    }

    let mut total_transferred: u64 = 0;
    let start = Instant::now();

    for (parent, names) in by_parent {
        if cancel.is_cancelled() {
            return Err(anyhow!("Transfer cancelled"));
        }

        let mut tar_cmd = util::command::new_std_command("tar");
        #[cfg(target_os = "macos")]
        tar_cmd.env("COPYFILE_DISABLE", "1");
        tar_cmd.arg("-czf").arg("-").arg("-C").arg(&parent);
        for name in &names {
            tar_cmd.arg(name);
        }
        tar_cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut ssh_cmd = util::command::new_std_command("ssh");
        ssh_cmd.args(&spec.ssh_options);
        ssh_cmd.args(&spec.ssh_dest);
        ssh_cmd.arg(format!(
            "mkdir -p {} && tar -xzf - -C {}",
            shell_quote_posix(remote_target_dir),
            shell_quote_posix(remote_target_dir)
        ));
        ssh_cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut tar_child = tar_cmd.spawn().context("failed to spawn local tar")?;
        let mut ssh_child = ssh_cmd.spawn().context("failed to spawn ssh")?;
        let tar_pid = tar_child.id();
        let ssh_pid = ssh_child.id();
        cancel.register_pid(tar_pid);
        cancel.register_pid(ssh_pid);

        pipe_with_progress(
            &mut tar_child,
            &mut ssh_child,
            TransferChannel::TarStream,
            spec.total_bytes,
            &mut total_transferred,
            start,
            cancel,
            progress_tx,
        )?;

        cancel.unregister_pid(tar_pid);
        cancel.unregister_pid(ssh_pid);
    }

    Ok(())
}

fn run_tar_download(
    spec: &HighSpeedTransferSpec,
    remote_paths: &[String],
    local_target_dir: &Path,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<()> {
    std::fs::create_dir_all(local_target_dir)?;

    let mut by_parent: Vec<(String, Vec<String>)> = Vec::new();
    for rp in remote_paths {
        let trimmed = rp.trim_end_matches('/');
        let (parent, name) = match trimmed.rsplit_once('/') {
            Some(("", n)) => ("/".to_string(), n.to_string()),
            Some((p, n)) => (p.to_string(), n.to_string()),
            None => (".".to_string(), trimmed.to_string()),
        };
        if let Some((_, names)) = by_parent.iter_mut().find(|(p, _)| p == &parent) {
            names.push(name);
        } else {
            by_parent.push((parent, vec![name]));
        }
    }

    let mut total_transferred: u64 = 0;
    let start = Instant::now();

    for (parent, names) in by_parent {
        if cancel.is_cancelled() {
            return Err(anyhow!("Transfer cancelled"));
        }

        let quoted_names: Vec<String> = names.iter().map(|n| shell_quote_posix(n)).collect();
        let remote_cmd = format!(
            "tar -czf - -C {} {}",
            shell_quote_posix(&parent),
            quoted_names.join(" ")
        );

        let mut ssh_cmd = util::command::new_std_command("ssh");
        ssh_cmd.args(&spec.ssh_options);
        ssh_cmd.args(&spec.ssh_dest);
        ssh_cmd.arg(remote_cmd);
        ssh_cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut tar_cmd = util::command::new_std_command("tar");
        tar_cmd
            .arg("-xzf")
            .arg("-")
            .arg("-C")
            .arg(local_target_dir);
        tar_cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut ssh_child = ssh_cmd.spawn().context("failed to spawn ssh")?;
        let mut tar_child = tar_cmd.spawn().context("failed to spawn local tar")?;
        let ssh_pid = ssh_child.id();
        let tar_pid = tar_child.id();
        cancel.register_pid(ssh_pid);
        cancel.register_pid(tar_pid);

        pipe_with_progress(
            &mut ssh_child,
            &mut tar_child,
            TransferChannel::TarStream,
            spec.total_bytes,
            &mut total_transferred,
            start,
            cancel,
            progress_tx,
        )?;

        cancel.unregister_pid(ssh_pid);
        cancel.unregister_pid(tar_pid);
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn pipe_with_progress(
    producer: &mut Child,
    consumer: &mut Child,
    channel: TransferChannel,
    total_bytes: u64,
    transferred: &mut u64,
    start: Instant,
    cancel: &TransferCancelHandle,
    progress_tx: &UnboundedSender<TransferProgress>,
) -> Result<()> {
    let mut out = producer
        .stdout
        .take()
        .ok_or_else(|| anyhow!("missing producer stdout"))?;
    let mut input = consumer
        .stdin
        .take()
        .ok_or_else(|| anyhow!("missing consumer stdin"))?;

    let mut buf = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            break;
        }
        let n = out.read(&mut buf)?;
        if n == 0 {
            break;
        }
        input.write_all(&buf[..n])?;
        *transferred += n as u64;
        let elapsed = start.elapsed().as_secs_f64().max(0.001);
        let speed = *transferred as f64 / elapsed;
        let pct = if total_bytes > 0 {
            Some(((*transferred as f64 / total_bytes as f64) * 100.0).min(100.0) as u8)
        } else {
            None
        };
        let _ = progress_tx.unbounded_send(TransferProgress {
            channel,
            transferred_bytes: *transferred,
            total_bytes,
            percentage: pct,
            speed_bytes_per_sec: speed,
            current_item: None,
        });
    }
    drop(input);

    let prod_status = producer.wait()?;
    let cons_status = consumer.wait()?;

    if cancel.is_cancelled() {
        return Err(anyhow!("Transfer cancelled"));
    }
    if !prod_status.success() || !cons_status.success() {
        return Err(anyhow!(
            "tar stream transfer failed (producer: {prod_status}, consumer: {cons_status})"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rsync_progress2_lines() {
        let line = "  42,500,000  35%   18.40MB/s    0:00:04";
        let (bytes, pct, speed) = parse_rsync_progress2_line(line).unwrap();
        assert_eq!(bytes, 42_500_000);
        assert_eq!(pct, 35);
        assert!((speed - 18.40 * 1024.0 * 1024.0).abs() < 1.0);

        let line_kb = "     12,345 100%  512.00kB/s    0:00:00 (xfr#1, to-chk=0/1)";
        let (bytes2, pct2, speed2) = parse_rsync_progress2_line(line_kb).unwrap();
        assert_eq!(bytes2, 12_345);
        assert_eq!(pct2, 100);
        assert!((speed2 - 512.0 * 1024.0).abs() < 1.0);
    }

    #[test]
    fn routes_fast_vs_high_speed_channel() {
        let threshold = threshold_bytes_from_mb(5);
        assert!(should_use_fast_channel(
            &[TransferItemMeta {
                is_dir: false,
                size_bytes: 1024,
            }],
            threshold
        ));
        assert!(!should_use_fast_channel(
            &[TransferItemMeta {
                is_dir: false,
                size_bytes: threshold,
            }],
            threshold
        ));
        assert!(!should_use_fast_channel(
            &[TransferItemMeta {
                is_dir: true,
                size_bytes: 100,
            }],
            threshold
        ));
        assert!(!should_use_fast_channel(
            &[
                TransferItemMeta {
                    is_dir: false,
                    size_bytes: 100,
                },
                TransferItemMeta {
                    is_dir: false,
                    size_bytes: 200,
                },
            ],
            threshold
        ));
    }

    #[test]
    fn formats_bytes_and_speed() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_speed(18.4 * 1024.0 * 1024.0), "18.4 MB/s");
    }
}
