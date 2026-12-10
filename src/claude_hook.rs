use crate::codex_reply::{Answer, Question};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

pub struct Request {
    pub question: Question,
    pub reply: mpsc::Sender<Option<Answer>>,
}
fn endpoint() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("WindowIsland")
            .join("ClaudeBridge")
            .join("endpoint.json"),
    )
}
fn safe_text(text: &str) -> bool {
    !text.is_empty()
        && !text
            .chars()
            .any(|c| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}'))
}
fn safe_inline_text(text: &str) -> bool {
    safe_text(text)
        && text.trim() == text
        && !text.contains("  ")
        && !text
            .chars()
            .any(|c| c.is_control() || (c.is_whitespace() && c != ' '))
}
pub fn accepts_text(text: &str) -> bool {
    !text.trim().is_empty() && safe_text(text)
}
fn parse_request(input: &Value) -> Option<(Question, Vec<String>, bool)> {
    let event = input["hook_event_name"].as_str()?;
    let tool = input["tool_name"].as_str()?;
    if event == "PreToolUse" && tool == "AskUserQuestion" {
        let questions = input["tool_input"]["questions"].as_array()?;
        if questions.len() != 1 {
            return None;
        }
        let q = &questions[0];
        if q.get("multiSelect")
            .map(|v| v.as_bool())
            .unwrap_or(Some(false))?
        {
            return None;
        }
        if input["tool_input"]
            .get("answers")
            .is_some_and(|v| !v.is_null())
        {
            return None;
        }
        let raw_text = q["question"].as_str()?;
        if !safe_inline_text(raw_text) {
            return None;
        }
        let text = match q.get("header") {
            None | Some(Value::Null) => raw_text.to_owned(),
            Some(Value::String(header)) if header.is_empty() => raw_text.to_owned(),
            Some(Value::String(header)) if safe_inline_text(header) => {
                format!("{} · {}", header, raw_text)
            }
            _ => return None,
        };
        let opts = q["options"].as_array()?;
        if opts.len() > 4 {
            return None;
        }
        let mut names = Vec::new();
        let mut options = Vec::new();
        for option in opts {
            let label = option["label"].as_str()?.to_owned();
            let desc = match option.get("description") {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => s.as_str(),
                _ => return None,
            };
            if !safe_inline_text(&label) || (!desc.is_empty() && !safe_inline_text(desc)) {
                return None;
            }
            options.push(if desc.is_empty() {
                label.clone()
            } else {
                format!("{} — {}", label, desc)
            });
            names.push(label);
        }
        Some((
            Question {
                question: text,
                options,
                text: true,
            },
            names,
            false,
        ))
    } else if event == "PermissionRequest" && tool != "AskUserQuestion" && tool != "ExitPlanMode" {
        let cwd = input["cwd"].as_str()?;
        let payload = input.get("tool_input")?;
        if !payload.is_object() || !safe_inline_text(tool) || !safe_text(cwd) {
            return None;
        }
        let details = format!(
            "{} · {}\n{}",
            tool,
            serde_json::to_string(cwd).ok()?.replace(' ', "\\u0020"),
            serde_json::to_string(payload).ok()?.replace(' ', "\\u0020")
        );
        if !safe_text(&details) {
            return None;
        }
        Some((
            Question {
                question: details,
                options: vec!["Разрешить".into(), "Отклонить".into()],
                text: false,
            },
            vec![],
            true,
        ))
    } else {
        None
    }
}
fn output(input: &Value, names: &[String], permission: bool, answer: Answer) -> Option<Value> {
    if permission {
        let behavior = match answer {
            Answer::Choice(0) => "allow",
            Answer::Choice(1) => "deny",
            _ => return None,
        };
        return Some(
            json!({"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":behavior}}}),
        );
    }
    let value = match answer {
        Answer::Choice(i) => names.get(i)?.clone(),
        Answer::Text(s) if accepts_text(&s) => s,
        _ => return None,
    };
    let mut updated = input["tool_input"].clone();
    let question = updated["questions"][0]["question"].as_str()?.to_owned();
    let mut answers = serde_json::Map::new();
    answers.insert(question, Value::String(value));
    updated
        .as_object_mut()?
        .insert("answers".into(), Value::Object(answers));
    Some(
        json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow","updatedInput":updated}}),
    )
}
pub fn start(
    proxy: winit::event_loop::EventLoopProxy<()>,
    sender: mpsc::Sender<crate::notifications::Event>,
) {
    std::thread::spawn(move || {
        let Some(path) = endpoint() else { return };
        if !path.parent().is_some_and(|p| p.is_dir()) {
            return;
        }
        let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        let mut secret = [0u8; 32];
        if getrandom::fill(&mut secret).is_err() {
            return;
        }
        let token = URL_SAFE_NO_PAD.encode(secret);
        if std::fs::write(path, json!({"port":addr.port(),"token":token}).to_string()).is_err() {
            return;
        }
        let active = Arc::new(AtomicUsize::new(0));
        for stream in listener.incoming().flatten() {
            if active.fetch_add(1, Ordering::AcqRel) >= 8 {
                active.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let active = active.clone();
            let sender = sender.clone();
            let proxy = proxy.clone();
            let token = token.clone();
            std::thread::spawn(move || {
                handle(stream, &token, sender, proxy);
                active.fetch_sub(1, Ordering::AcqRel);
            });
        }
    });
}
fn handle(
    mut stream: TcpStream,
    token: &str,
    sender: mpsc::Sender<crate::notifications::Event>,
    proxy: winit::event_loop::EventLoopProxy<()>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let Ok(copy) = stream.try_clone() else { return };
    let mut challenge = String::new();
    if BufReader::new(copy)
        .take(129)
        .read_line(&mut challenge)
        .is_err()
        || challenge.len() > 128
    {
        return;
    }
    let challenge = challenge.trim();
    if challenge.len() != 32
        || !challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return;
    }
    let mut digest = Sha256::new();
    digest.update(token.as_bytes());
    digest.update(challenge.as_bytes());
    if writeln!(stream, "{}", URL_SAFE_NO_PAD.encode(digest.finalize())).is_err() {
        return;
    }
    let Ok(copy) = stream.try_clone() else { return };
    let mut line = String::new();
    if BufReader::new(copy)
        .take(65537)
        .read_line(&mut line)
        .is_err()
        || line.len() > 65536
    {
        return;
    }
    let Ok(request) = serde_json::from_str::<Value>(&line) else {
        return;
    };
    if request["token"].as_str() != Some(token) {
        return;
    }
    let input = &request["input"];
    let Some((question, names, permission)) = parse_request(input) else {
        let _ = stream.write_all(b"{}\n");
        return;
    };
    let (tx, rx) = mpsc::channel();
    if sender
        .send(crate::notifications::Event::ClaudeHook(Request {
            question,
            reply: tx,
        }))
        .is_err()
    {
        return;
    }
    let _ = proxy.send_event(());
    let result = rx
        .recv_timeout(Duration::from_secs(55))
        .ok()
        .flatten()
        .and_then(|a| output(input, &names, permission, a))
        .unwrap_or_else(|| json!({}));
    let _ = writeln!(stream, "{}", result);
}
pub fn client() {
    let mut input = String::new();
    if std::io::stdin()
        .take(65537)
        .read_to_string(&mut input)
        .is_err()
        || input.len() > 65536
    {
        return;
    }
    let Ok(input) = serde_json::from_str::<Value>(&input) else {
        return;
    };
    let Some(path) = endpoint() else { return };
    let Ok(config) = std::fs::read(path) else {
        return;
    };
    let Ok(config) = serde_json::from_slice::<Value>(&config) else {
        return;
    };
    let Some(port) = config["port"].as_u64().and_then(|n| u16::try_from(n).ok()) else {
        return;
    };
    let Some(token) = config["token"].as_str() else {
        return;
    };
    let Ok(mut stream) =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500))
    else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut random = [0u8; 24];
    if getrandom::fill(&mut random).is_err() {
        return;
    }
    let challenge = URL_SAFE_NO_PAD.encode(random);
    if writeln!(stream, "{}", challenge).is_err() {
        return;
    }
    let Ok(copy) = stream.try_clone() else { return };
    let mut proof = String::new();
    if BufReader::new(copy)
        .take(129)
        .read_line(&mut proof)
        .is_err()
        || proof.len() > 128
    {
        return;
    }
    let mut digest = Sha256::new();
    digest.update(token.as_bytes());
    digest.update(challenge.as_bytes());
    if proof.trim() != URL_SAFE_NO_PAD.encode(digest.finalize()) {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(58)));
    if writeln!(stream, "{}", json!({"token":token,"input":input})).is_err() {
        return;
    }
    let mut line = String::new();
    if BufReader::new(stream)
        .take(65537)
        .read_line(&mut line)
        .is_ok()
        && line.len() <= 65536
        && serde_json::from_str::<Value>(&line).is_ok()
    {
        let _ = std::io::stdout().write_all(line.as_bytes());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_ambiguous_or_multi_questions() {
        let x = json!({"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Q?","options":[{"label":"A"}],"multiSelect":true}]}});
        assert!(parse_request(&x).is_none());
    }
    #[test]
    fn refuses_hidden_controls_and_existing_answers() {
        let mut input = json!({"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Q?","options":[{"label":"A"}]}]}});
        input["tool_input"]["questions"][0]["question"] = "Q\u{202e}?".into();
        assert!(parse_request(&input).is_none());
        input["tool_input"]["questions"][0]["question"] = "Q?".into();
        input["tool_input"]["answers"] = json!({"Q?":"A"});
        assert!(parse_request(&input).is_none());
    }

    #[test]
    fn question_output_preserves_input_and_maps_exact_choice() {
        let x = json!({"hook_event_name":"PreToolUse","tool_name":"AskUserQuestion","tool_input":{"questions":[{"question":"Вопрос?","options":[{"label":"Да","description":"Подробно"}]}]}});
        let (q, names, perm) = parse_request(&x).unwrap();
        assert_eq!(q.options[0], "Да — Подробно");
        let result = output(&x, &names, perm, Answer::Choice(0)).unwrap();
        assert_eq!(
            result["hookSpecificOutput"]["updatedInput"]["answers"]["Вопрос?"],
            "Да"
        );
        assert_eq!(
            result["hookSpecificOutput"]["updatedInput"]["questions"],
            x["tool_input"]["questions"]
        );
        let text = output(&x, &names, perm, Answer::Text("два  пробела".into())).unwrap();
        assert_eq!(
            text["hookSpecificOutput"]["updatedInput"]["answers"]["Вопрос?"],
            "два  пробела"
        );
    }

    #[test]
    fn supports_all_four_choices_in_a_single_question() {
        let input = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [{
                "question": "Choose?",
                "options": [{"label": "A"}, {"label": "B"}, {"label": "C"}, {"label": "D"}]
            }]}
        });
        let (question, names, permission) = parse_request(&input).unwrap();
        assert_eq!(question.options, ["A", "B", "C", "D"]);
        let answer = output(&input, &names, permission, Answer::Choice(3)).unwrap();
        assert_eq!(answer["hookSpecificOutput"]["updatedInput"]["answers"]["Choose?"], "D");
    }

    #[test]
    fn returns_only_explicit_permission() {
        let x = json!({"hook_event_name":"PermissionRequest","tool_name":"Bash","cwd":"C:/test","tool_input":{"command":"echo test"}});
        let (_, names, perm) = parse_request(&x).unwrap();
        assert_eq!(
            output(&x, &names, perm, Answer::Choice(0)).unwrap()["hookSpecificOutput"]["decision"]
                ["behavior"],
            "allow"
        );
        assert!(output(&x, &names, perm, Answer::Text("yes".into())).is_none());
    }
}
