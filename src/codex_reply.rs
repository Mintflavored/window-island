#[path = "codex_watch.rs"]
mod native_watch;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use std::{
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub options: Vec<String>,
    pub text: bool,
}
#[derive(Clone, Debug)]
pub enum Answer {
    Choice(usize),
    Text(String),
}

fn call(input: serde_json::Value) -> Result<serde_json::Value, &'static str> {
    let script = include_str!("../assets/codex_reply.ps1").trim_start_matches('\u{feff}');
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = STANDARD.encode(bytes);
    let system_root = std::env::var_os("SystemRoot").ok_or("Недоступен Windows PowerShell")?;
    let exe = std::path::PathBuf::from(system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut child = Command::new(exe)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded,
        ])
        .creation_flags(0x0800_0000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Не удалось открыть Codex")?;
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        return Err("Нет связи с Codex");
    };
    if stdin.write_all(input.to_string().as_bytes()).is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Нет связи с Codex");
    }
    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Codex не отвечает");
            }
        }
    }
    let output = child.wait_with_output().map_err(|_| "Нет связи с Codex")?;
    if !output.status.success() || output.stdout.len() > 16_384 {
        return Err("Нет связи с Codex");
    }
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| "Неверный ответ Codex")?;
    if value["ok"].as_bool() != Some(true) {
        return Err(match value["error"].as_str().unwrap_or("") {
            "window_unavailable" => "Открой окно Codex",
            "question_unavailable" => "Открой нужный вопрос в Codex",
            "unsupported_question" => "Этот вопрос не поддерживается",
            "question_changed" => "Вопрос изменился",
            "send_unavailable" => "Ответ не отправлен",
            "uncertain" => "Проверь ответ в Codex",
            _ => "Не удалось связаться с Codex",
        });
    }
    Ok(value)
}
pub fn read() -> Result<Question, &'static str> {
    let value = call(serde_json::json!({"action":"read"}))?;
    let question: Question = serde_json::from_value(value).map_err(|_| "Вопрос недоступен")?;
    if question.question.trim().is_empty()
        || question.question.len() > 4000
        || question.options.len() > 3
        || question
            .options
            .iter()
            .any(|v| v.trim().is_empty() || v.len() > 1000)
        || (question.options.is_empty() && !question.text)
    {
        return Err("Вопрос не поддерживается");
    }
    Ok(question)
}
pub fn answer(question: &Question, answer: &Answer) -> Result<(), &'static str> {
    let mut input = serde_json::json!({"action":"answer","question":question.question,"options":question.options});
    match answer {
        Answer::Choice(index) if *index < question.options.len() => {
            input["kind"] = "choice".into();
            input["index"] = (*index).into();
        }
        Answer::Text(value)
            if question.text && !value.trim().is_empty() && value.chars().count() <= 1000 =>
        {
            input["kind"] = "text".into();
            input["value"] = value.clone().into();
        }
        _ => return Err("Ответ пуст или недоступен"),
    }
    let result = call(input)?;
    if result["submitted"].as_bool() == Some(true) {
        Ok(())
    } else {
        Err("Ответ не отправлен")
    }
}
fn parse_observation(line: &str) -> Option<(Option<Question>, bool, bool)> {
    let value = serde_json::from_str::<serde_json::Value>(line).ok()?;
    if value.is_null() {
        Some((None, false, false))
    } else if value.get("approval").and_then(|v| v.as_bool()) == Some(true) {
        Some((None, true, false))
    } else if value.get("working").and_then(|v| v.as_bool()) == Some(true) {
        Some((None, false, true))
    } else {
        serde_json::from_value::<Question>(value)
            .ok()
            .map(|question| (Some(question), false, false))
    }
}
// The watcher stays in one process and only emits changes to the visible Codex card.
// It terminates on parent exit; no question text is written to disk.
pub fn watch(
    proxy: winit::event_loop::EventLoopProxy<()>,
    sender: std::sync::mpsc::Sender<crate::notifications::Event>,
) {
    std::thread::spawn(move || {
        if native_watch::run(&proxy, &sender).is_ok() {
            return;
        }
        loop {
            let Some(root) = std::env::var_os("SystemRoot") else {
                return;
            };
            let script = include_str!("../assets/codex_watch.ps1").trim_start_matches('\u{feff}');
            let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let encoded = STANDARD.encode(bytes);
            let mut child = match Command::new(
                std::path::PathBuf::from(root)
                    .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
            )
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand",
                &encoded,
            ])
            .env("WINDOW_ISLAND_PARENT_PID", std::process::id().to_string())
            .creation_flags(0x0800_0000)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            {
                Ok(child) => child,
                Err(_) => {
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                }
            };
            if let Some(stdout) = child.stdout.take() {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if line.len() > 16_384 {
                        continue;
                    }
                    let Some((question, approval, working)) = parse_observation(&line) else {
                        continue;
                    };
                    if sender
                        .send(crate::notifications::Event::CodexObserved(question))
                        .is_err()
                        || sender
                            .send(crate::notifications::Event::CodexApprovalObserved(approval))
                            .is_err()
                        || sender
                            .send(crate::notifications::Event::CodexWorkingObserved(working))
                            .is_err()
                    {
                        let _ = child.kill();
                        let _ = child.wait();
                        return;
                    }
                    let _ = proxy.send_event(());
                }
            }
            let _ = child.wait();
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_question_approval_and_disappearance() {
        assert_eq!(parse_observation("null"), Some((None, false, false)));
        assert_eq!(
            parse_observation(r#"{"approval":true}"#),
            Some((None, true, false))
        );
        assert_eq!(parse_observation(r#"{"working":true}"#), Some((None, false, true)));
        let (question, approval, working) =
            parse_observation(r#"{"question":"Q?","options":["A"],"text":false}"#).unwrap();
        assert_eq!(question.unwrap().question, "Q?");
        assert!(!approval && !working);
        assert!(parse_observation(r#"{"approval":false}"#).is_none());
    }
    #[test]
    fn invalid_answers_fail_before_automation() {
        let q = Question {
            question: "Test".into(),
            options: vec!["Yes".into()],
            text: true,
        };
        assert!(answer(&q, &Answer::Choice(1)).is_err());
        assert!(answer(&q, &Answer::Text("  ".into())).is_err());
    }
}
