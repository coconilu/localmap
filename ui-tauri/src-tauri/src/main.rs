// LocalMap 桌面壳：动态发现或拉起同目录引擎并加载管理界面。
// - 支持引擎在 20190 被 WSL2/Hyper-V 端口预留或其它程序占用时自动回退到空闲端口
//   （通过 api.addr + /api/ping 校验身份）。
// - 引擎启动失败时不再白屏/报 ERR_CONNECTION_REFUSED，改为加载内置诊断页展示真实报错。
// - 自动更新走 tauri-plugin-updater（GitHub Releases latest.json），
//   前端经 withGlobalTauri 暴露的 window.__TAURI__.updater 调用插件官方 JS API。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use tauri::{Url, WebviewUrl, WebviewWindowBuilder};

const DEFAULT_ENGINE_API: &str = "127.0.0.1:20190";
const CREATE_NO_WINDOW: u32 = 0x08000000;

fn user_state_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("com.localmap.desktop"))
}

fn program_data_addr_file() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("LocalMap").join("api.addr")
}

fn user_addr_file() -> Option<PathBuf> {
    user_state_dir().map(|d| d.join("api.addr"))
}

fn user_log_file() -> Option<PathBuf> {
    user_state_dir().map(|d| d.join("engine.log"))
}

fn read_addr_file(path: &PathBuf) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<SocketAddr>().ok()?;
    Some(trimmed.to_string())
}

fn http_probe(addr: &str, path: &str, max_bytes: usize) -> Option<String> {
    let sock: SocketAddr = addr.parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&sock, Duration::from_millis(250)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        path
    );
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = vec![0u8; max_bytes];
    let n = stream.read(&mut buf).ok()?;
    buf.truncate(n);
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// 探测指定地址是否为存活的 LocalMap 引擎（兼容无 /api/ping 的旧版 0.4.0 引擎）
fn is_localmap_engine(addr: &str) -> bool {
    let Some(resp) = http_probe(addr, "/api/ping", 1024) else {
        return false;
    };
    if resp.contains("200 OK")
        && (resp.contains("X-LocalMap-Engine: 1") || resp.contains("localmap-engine"))
    {
        return true;
    }
    if addr == DEFAULT_ENGINE_API && resp.contains("404") {
        if let Some(root) = http_probe(addr, "/", 2048) {
            return root.contains("200 OK") && root.contains("<title>LocalMap");
        }
    }
    false
}

/// 按优先级探测已运行的引擎：默认 20190 → 用户态 api.addr → ProgramData api.addr
fn find_running_engine() -> Option<String> {
    let mut candidates = vec![DEFAULT_ENGINE_API.to_string()];
    if let Some(p) = user_addr_file() {
        if let Some(addr) = read_addr_file(&p) {
            if !candidates.contains(&addr) {
                candidates.push(addr);
            }
        }
    }
    if let Some(addr) = read_addr_file(&program_data_addr_file()) {
        if !candidates.contains(&addr) {
            candidates.push(addr);
        }
    }
    candidates.into_iter().find(|addr| is_localmap_engine(addr))
}

fn read_tail_log(path: Option<&PathBuf>) -> String {
    let Some(p) = path else {
        return String::new();
    };
    fs::read_to_string(p).unwrap_or_default().trim().to_string()
}

/// 引擎未运行时，拉起与 app 同目录的 localmap-engine.exe（无窗口）并等待就绪。
/// 不传 -data：引擎默认使用 %ProgramData%\LocalMap，与开机计划任务共享同一份数据。
fn ensure_engine() -> Result<String, String> {
    if let Some(addr) = find_running_engine() {
        return Ok(addr);
    }

    let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
    let engine = exe.with_file_name("localmap-engine.exe");
    if !engine.exists() {
        return Err(format!(
            "找不到引擎程序：{}\n请重新安装 LocalMap。",
            engine.display()
        ));
    }

    let addr_file = user_addr_file();
    let log_file = user_log_file();
    if let Some(dir) = user_state_dir() {
        let _ = fs::create_dir_all(&dir);
    }
    if let Some(ref p) = addr_file {
        let _ = fs::remove_file(p);
    }

    let mut cmd = Command::new(&engine);
    if let Some(ref p) = addr_file {
        cmd.arg("-api-addr-file").arg(p);
    }
    if let Some(ref p) = log_file {
        if let Ok(f) = File::create(p) {
            if let Ok(f2) = f.try_clone() {
                cmd.stdout(Stdio::from(f));
                cmd.stderr(Stdio::from(f2));
            }
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("拉起引擎 {} 失败：{e}", engine.display()))?;

    // 等引擎就绪（最多 ~5s；若引擎提前异常退出则立即捕获日志）
    for _ in 0..25 {
        if let Some(addr) = find_running_engine() {
            return Ok(addr);
        }
        if let Ok(Some(status)) = child.try_wait() {
            let log_text = read_tail_log(log_file.as_ref());
            let mut msg = format!("引擎启动后异常退出（退出码：{status}）。");
            if !log_text.is_empty() {
                msg.push_str("\n\n引擎日志：\n");
                msg.push_str(&log_text);
            }
            return Err(msg);
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    let log_text = read_tail_log(log_file.as_ref());
    let mut msg = "等待引擎就绪超时（5 秒内未检测到可用的管理端口）。".to_string();
    if !log_text.is_empty() {
        msg.push_str("\n\n引擎日志：\n");
        msg.push_str(&log_text);
    }
    Err(msg)
}

fn main() {
    let engine_res = ensure_engine();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let builder = match &engine_res {
                Ok(addr) => {
                    let url = Url::parse(&format!("http://{addr}/"))
                        .expect("valid loopback engine url");
                    WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                }
                Err(err_msg) => {
                    let payload = serde_json::to_string(err_msg).unwrap_or_else(|_| "\"引擎启动失败\"".into());
                    WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                        .initialization_script(&format!("window.__LOCALMAP_ERROR__ = {payload};"))
                }
            };
            builder
                .title("LocalMap")
                .inner_size(960.0, 700.0)
                .min_inner_size(720.0, 520.0)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
