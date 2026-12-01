use std::{fs, path::PathBuf, time::{Duration, SystemTime}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    Waiting,
    Done,
}
impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "В работе",
            Self::Waiting => "Ждёт ответа",
            Self::Done => "Завершено",
        }
    }
}
pub struct Task {
    pub claude: bool,
    pub state: State,
    pub workspace: String,
    age: Duration,
}
#[cfg(test)]
pub(crate) fn benchmark_task(claude: bool, state: State) -> Task {
    Task { claude, state, workspace: "Window Island".into(), age: Duration::ZERO }
}

fn status_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("WindowIsland").join("AssistantStatus"))
}

pub fn read() -> Vec<Task> {
    let mut tasks = Vec::new();
    let Some(entries) = status_dir().and_then(|dir| fs::read_dir(dir).ok()) else { return tasks };
    for entry in entries.flatten().filter(|entry| entry.path().extension().is_some_and(|ext| ext == "status")) {
        let Ok(metadata) = entry.metadata() else { continue };
        if !metadata.is_file() || metadata.len() > 512 {
            continue;
        }
        let Some(age) = metadata.modified().ok().and_then(|time| SystemTime::now().duration_since(time).ok()) else { continue };
        let Ok(record) = fs::read_to_string(entry.path()) else { continue };
        let mut lines = record.lines();
        let claude = match lines.next() {
            Some("claude") => true,
            Some("codex") => false,
            _ => continue,
        };
        let state = match lines.next() {
            Some("working") if age < Duration::from_secs(12 * 3600) => State::Working,
            Some("done") if age < Duration::from_secs(30 * 60) => State::Done,
            _ => continue,
        };
        tasks.push(Task { claude, state, age, workspace: lines.next().unwrap_or("").to_owned() });
    }
    tasks.sort_unstable_by_key(|task| (task.state == State::Done, task.age));
    tasks
}
