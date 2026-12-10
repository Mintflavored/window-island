use super::Question;
use crate::notifications::Event;
use std::{sync::mpsc::Sender, time::Duration};
use windows::{
    core::{Result, BOOL, BSTR, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HWND, LPARAM},
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_MULTITHREADED,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{
                EnumWindows, GetWindow, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
            },
        },
    },
};
use winit::event_loop::EventLoopProxy;

fn is_codex_executable(path: &str) -> bool {
    let path = path.to_ascii_lowercase().replace('/', "\\");
    let mut parts = path.rsplit('\\');
    parts.next() == Some("chatgpt.exe")
        && parts.next() == Some("app")
        && parts
            .next()
            .is_some_and(|package| package.starts_with("openai.codex_"))
        && parts.next() == Some("windowsapps")
}

fn codex_window() -> Option<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, state: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() || GetWindow(hwnd, GW_OWNER).is_ok() {
            return true.into();
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true.into();
        };
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let image = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        if image.is_ok() && is_codex_executable(&String::from_utf16_lossy(&path[..len as usize])) {
            (*(state.0 as *mut Vec<HWND>)).push(hwnd);
        }
        true.into()
    }
    let mut windows = Vec::new();
    unsafe {
        EnumWindows(
            Some(collect),
            LPARAM((&mut windows as *mut Vec<HWND>) as isize),
        )
        .ok()?;
    }
    match windows.as_slice() {
        [window] => Some(*window),
        _ => None,
    }
}

struct Watcher {
    automation: IUIAutomation,
    properties: IUIAutomationCacheRequest,
    groups: IUIAutomationCondition,
    radios: IUIAutomationCondition,
    edits: IUIAutomationCondition,
    stop_buttons: IUIAutomationCondition,
    walker: IUIAutomationTreeWalker,
}

impl Watcher {
    unsafe fn new() -> Result<Self> {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let properties = automation.CreateCacheRequest()?;
        for property in [
            UIA_ClassNamePropertyId,
            UIA_NamePropertyId,
            UIA_IsEnabledPropertyId,
            UIA_IsOffscreenPropertyId,
        ] {
            properties.AddProperty(property)?;
        }
        let groups = automation
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_GroupControlTypeId.0.into())?;
        let radios = automation.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &UIA_RadioButtonControlTypeId.0.into(),
        )?;
        let edits = automation
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_EditControlTypeId.0.into())?;
        let stop_buttons = ["Остановить", "Stop", "Stop generating"].map(|label| {
            automation.CreatePropertyCondition(UIA_NamePropertyId, &BSTR::from(label).into())
        }).into_iter().map(|condition| condition.map(Some)).collect::<Result<Vec<_>>>()?;
        let stop_names = automation.CreateOrConditionFromNativeArray(&stop_buttons)?;
        let buttons = automation.CreatePropertyCondition(
            UIA_ControlTypePropertyId, &UIA_ButtonControlTypeId.0.into(),
        )?;
        let stop_buttons = automation.CreateAndCondition(&buttons, &stop_names)?;
        let walker = automation.ControlViewWalker()?;
        Ok(Self {
            automation,
            properties,
            groups,
            radios,
            edits,
            stop_buttons,
            walker,
        })
    }

    unsafe fn visible_elements(
        &self,
        root: &IUIAutomationElement,
        condition: &IUIAutomationCondition,
    ) -> Result<Vec<IUIAutomationElement>> {
        let elements =
            root.FindAllBuildCache(TreeScope_Descendants, condition, &self.properties)?;
        let mut visible = Vec::new();
        for i in 0..elements.Length()? {
            let element = elements.GetElement(i)?;
            if element.CachedIsEnabled().is_ok_and(|v| v.as_bool())
                && element.CachedIsOffscreen().is_ok_and(|v| !v.as_bool())
            {
                visible.push(element);
            }
        }
        Ok(visible)
    }

    unsafe fn read_question(&self, card: &IUIAutomationElement) -> Result<Option<Question>> {
        let mut text = Vec::new();
        let mut child = self.walker.GetFirstChildElement(card).ok();
        while let Some(element) = child {
            if element.CurrentControlType()? == UIA_TextControlTypeId {
                let value = element.CurrentName()?.to_string();
                if !value.trim().is_empty() {
                    text.push(value);
                }
            }
            child = self.walker.GetNextSiblingElement(&element).ok();
        }
        let [heading, question] = text.as_slice() else {
            return Ok(None);
        };
        if !matches!(heading.as_str(), "Question" | "Вопрос")
            || question.encode_utf16().count() > 4000
        {
            return Ok(None);
        }
        let mut options = Vec::new();
        for radio in self.visible_elements(card, &self.radios)? {
            options.push(radio.CachedName()?.to_string());
        }
        let has_edit = self.visible_elements(card, &self.edits)?.len() == 1;
        if options.len() > 3
            || options
                .iter()
                .any(|o| o.trim().is_empty() || o.encode_utf16().count() > 1000)
            || (options.is_empty() && !has_edit)
        {
            return Ok(None);
        }
        Ok(Some(Question {
            question: question.clone(),
            options,
            text: has_edit,
        }))
    }

    unsafe fn observe(&self, window: HWND) -> Result<(Option<Question>, bool, bool)> {
        let root = self.automation.ElementFromHandle(window)?;
        let mut cards = Vec::new();
        let mut approvals = 0;
        for group in self.visible_elements(&root, &self.groups)? {
            let Ok(class) = group.CachedClassName() else {
                continue;
            };
            let class = class.to_string();
            if class.contains("@container/approval-card") {
                approvals += 1;
            }
            if class.contains("@container/request-card") {
                cards.push(group);
            }
        }
        if let [card] = cards.as_slice() {
            if let Some(question) = self.read_question(card)? {
                return Ok((Some(question), false, false));
            }
        }
        if approvals == 1 {
            return Ok((None, true, false));
        }
        let working = self.visible_elements(&root, &self.stop_buttons)?.into_iter().any(|button| {
            button.CachedClassName().is_ok_and(|class| class.to_string().contains("size-token-button-composer"))
        });
        Ok((None, false, working))
    }
}

pub(super) fn run(proxy: &EventLoopProxy<()>, sender: &Sender<Event>) -> Result<()> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
    }
    let _apartment = Apartment;
    let mut watcher = None;
    let empty = (None, false, false);
    let mut last = empty.clone();
    let mut missing = 0;
    loop {
        let enabled = crate::quick_access::codex_observation_enabled();
        let current = if enabled {
            if watcher.is_none() {
                watcher = Some(unsafe { Watcher::new()? });
            }
            codex_window()
                .and_then(|window| unsafe { watcher.as_ref()?.observe(window).ok() })
                .unwrap_or_else(|| empty.clone())
        } else {
            empty.clone()
        };
        if enabled && current == empty && last != empty {
            missing += 1;
            if missing < 3 {
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        }
        missing = 0;
        if current != last {
            if (current.0 != last.0 && sender.send(Event::CodexObserved(current.0.clone())).is_err())
                || (current.1 != last.1 && sender.send(Event::CodexApprovalObserved(current.1)).is_err())
                || (current.2 != last.2 && sender.send(Event::CodexWorkingObserved(current.2)).is_err())
                || proxy.send_event(()).is_err()
            {
                break;
            }
            last = current;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the packaged Codex app open in the same desktop session"]
    fn reads_live_codex_window() {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let result = (|| {
                let watcher = Watcher::new()?;
                let window = codex_window().expect("expected an open Codex window");
                watcher.observe(window)
            })();
            CoUninitialize();
            let (question, approval, working) =
                result.expect("Codex accessibility tree should be readable");
            println!("Codex observer: question={}, approval={approval}, working={working}", question.is_some());
            if std::env::var_os("WINDOW_ISLAND_EXPECT_CODEX_WORKING").is_some() {
                assert!(working, "expected the visible Stop button in the Codex composer");
            }
        }
    }

    #[test]
    fn only_matches_the_packaged_codex_executable() {
        assert!(is_codex_executable(
            r"C:\Program Files\WindowsApps\OpenAI.Codex_1_x64__abc\app\ChatGPT.exe"
        ));
        assert!(!is_codex_executable(
            r"C:\Program Files\WindowsApps\Other.ChatGPT_1\app\ChatGPT.exe"
        ));
        assert!(!is_codex_executable(
            r"C:\WindowsApps\OpenAI.Codex_1\app\other.exe"
        ));
    }
}
