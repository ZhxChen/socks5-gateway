use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn run_for_seconds_exits_cleanly() {
    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "socks5-client-run-{}-{suffix}.toml",
        std::process::id()
    ));
    fs::write(
        &path,
        r#"default_action = "block"

[agent]
local_socks5_listen = "127.0.0.1:0"
local_http_connect_enabled = false
"#,
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_socks5-client"))
        .args([
            "run",
            "--config",
            path.to_str().unwrap(),
            "--run-for-seconds",
            "1",
        ])
        .output()
        .unwrap();

    let _ = fs::remove_file(&path);
    assert!(
        output.status.success(),
        "status: {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("已停止"), "stdout: {stdout}");
    assert!(stdout.contains("活跃 0"), "stdout: {stdout}");
}
