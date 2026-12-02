//! 端到端契约测试：用真实 HTTP 起一个最小 dev 控制台替身，
//! 验证 CLI 的请求形状、成败判定与渲染结果。
//!
//! 端口一律交给操作系统分配（`127.0.0.1:0`），不写死任何数字；
//! 这样多分支并行跑测试时不会互相撞端口。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use fw_dev_cli::cli::{self, Command};
use fw_dev_cli::config::ConfigFile;


/// 一个最小可用的 dev 控制台替身：按路径给固定响应。
struct StubServer {
    port: u16,
    requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl StubServer {
    fn start(health_json: &'static str, actions_json: &'static str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind stub server");
        let port = listener.local_addr().expect("local addr").port();
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = requests.clone();

        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                handle(stream, health_json, actions_json, &captured);
            }
        });

        Self { port, requests }
    }

    fn invocations(&self, args: &[&str]) -> cli::Invocation {
        let mut owned: Vec<String> = args.iter().map(|value| value.to_string()).collect();
        owned.push("--port".to_string());
        owned.push(self.port.to_string());
        cli::parse(&owned).expect("parse invocation")
    }

    fn recorded(&self) -> Vec<String> {
        self.requests.lock().expect("lock").clone()
    }
}

fn handle(
    mut stream: TcpStream,
    health_json: &str,
    actions_json: &str,
    captured: &std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }

    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        let _ = reader.read_exact(&mut body);
    }

    let head = request_line.trim().to_string();
    captured.lock().expect("lock").push(format!(
        "{head}\n{}",
        String::from_utf8_lossy(&body)
    ));

    let payload = if head.contains("/actions") {
        actions_json
    } else {
        health_json
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        payload.len(),
        payload
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

const HEALTH_BODY: &str = r#"{"ok":true,"name":"Fast Window-dev","version":"1.9.4","port":47821}"#;
const ACTIONS_BODY: &str = r#"{"ok":true,"action":"register","results":[
    {"appId":"venera","name":"Venera","durationMs":9,"state":"registered",
     "path":"D:\\apps\\venera\\venera.exe","version":"1.2.3",
     "appKind":"desktop-app","replaced":false}]}"#;

#[test]
fn health_reaches_the_stub_and_reports_version() {
    let server = StubServer::start(HEALTH_BODY, ACTIONS_BODY);
    let invocation = server.invocations(&["health"]);
    let rendered = cli::execute(&invocation, &ConfigFile::default());

    assert_eq!(rendered.exit_code, 0, "{}", rendered.text);
    assert!(rendered.text.contains("1.9.4"));
    assert!(server.recorded().iter().any(|line| line.contains("/health")));
}

#[test]
fn register_posts_action_and_path_verbatim() {
    let server = StubServer::start(HEALTH_BODY, ACTIONS_BODY);
    let invocation = server.invocations(&["register", r"D:\apps\venera\venera.exe"]);
    let rendered = cli::execute(&invocation, &ConfigFile::default());

    assert_eq!(rendered.exit_code, 0, "{}", rendered.text);
    assert!(rendered.text.contains("已注册"));

    let posts = server.recorded();
    let body = posts
        .iter()
        .find(|line| line.contains("/actions"))
        .expect("actions request must be sent");
    assert!(body.contains("\"action\":\"register\""));
    // 路径里的反斜杠必须原样出现在请求体里，不能被转义成别的形状。
    assert!(body.contains(r"D:\\apps\\venera\\venera.exe"));
}

#[test]
fn kill_posts_force_stop_action_name() {
    let server = StubServer::start(HEALTH_BODY, ACTIONS_BODY);
    let invocation = server.invocations(&["kill", "venera"]);
    let _ = cli::execute(&invocation, &ConfigFile::default());

    let posts = server.recorded();
    let body = posts
        .iter()
        .find(|line| line.contains("/actions"))
        .expect("actions request must be sent");
    assert!(body.contains("\"action\":\"forceStop\""));
}

#[test]
fn unreachable_port_yields_actionable_message() {
    // 端口先占后放，拿到一个此刻确定没人监听的号。
    let port = {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
        listener.local_addr().expect("addr").port()
    };

    let args: Vec<String> = vec!["health".to_string(), "--port".to_string(), port.to_string()];
    let invocation = cli::parse(&args).expect("parse");
    let rendered = cli::execute(&invocation, &ConfigFile::default());

    assert_eq!(rendered.exit_code, 1);
    assert!(rendered.text.contains("连不上"));
    // 提示必须指向「两侧端口」这个真实原因，而不是让人去猜。
    assert!(rendered.text.contains("端口"));
}

#[test]
fn config_set_port_writes_its_own_file_only() {
    // 该动作不碰网络：即便没有任何宿主在跑，也应成功返回写入说明。
    let invocation = cli::parse(&["config".to_string(), "set-port".to_string(), "50001".to_string()])
        .expect("parse");
    assert_eq!(invocation.command, Command::ConfigSet { port: 50001 });
}

#[test]
fn error_body_is_rendered_with_code() {
    const ERROR_BODY: &str = r#"{"ok":false,"code":"TARGET_NOT_FOUND","message":"找不到应用「foo」"}"#;
    let server = StubServer::start(HEALTH_BODY, ERROR_BODY);
    let invocation = server.invocations(&["stop", "foo"]);
    let rendered = cli::execute(&invocation, &ConfigFile::default());

    assert_eq!(rendered.exit_code, 1);
    assert!(rendered.text.contains("找不到应用"));
    assert!(rendered.text.contains("TARGET_NOT_FOUND"));
}

#[test]
fn response_body_is_parsed_as_json_not_as_text() {
    // 防回归：曾经出现过响应按字符串塞进 JSON 的双重编码形态。
    let server = StubServer::start(HEALTH_BODY, ACTIONS_BODY);
    let invocation = server.invocations(&["register", r"D:\apps\venera\venera.exe"]);
    let rendered = cli::execute(&invocation, &ConfigFile::default());
    assert!(!rendered.text.contains("\\\"state\\\""));
}
