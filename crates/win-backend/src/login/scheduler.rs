//! One visible, interactive, per-user Task Scheduler 2.0 task. No passwords.
use std::{io, path::Path};
use windows::{
    core::BSTR,
    Win32::System::{
        Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        },
        TaskScheduler::*,
        Variant::VARIANT,
    },
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: only constructed for successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() }
    }
}

fn xml(sid: &str, exe: &Path) -> io::Result<String> {
    let escape = |p: &Path| -> io::Result<String> {
        let path = p
            .to_str()
            .filter(|s| !s.contains('%') && !s.chars().any(char::is_control))
            .ok_or_else(super::invalid)?;
        Ok(path
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"))
    };
    let working = escape(exe.parent().ok_or_else(super::invalid)?)?;
    let command = escape(exe)?;
    if !sid.starts_with("S-1-") || !sid[1..].bytes().all(|c| c == b'-' || c.is_ascii_digit()) {
        return Err(super::invalid());
    }
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.3" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
 <RegistrationInfo><Description>Fuck Right-Click Menu | Menu guard</Description></RegistrationInfo>
 <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{sid}</UserId></LogonTrigger></Triggers>
 <Principals><Principal id="User"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
 <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><Enabled>true</Enabled><Hidden>false</Hidden><ExecutionTimeLimit>PT0S</ExecutionTimeLimit></Settings>
 <Actions Context="User"><Exec><Command>{command}</Command><Arguments>--guard-login</Arguments><WorkingDirectory>{working}</WorkingDirectory></Exec></Actions>
</Task>"#
    ))
}

pub(super) struct Scheduler {
    folder: ITaskFolder,
    name: BSTR,
    _com: Apartment,
}
fn com(e: windows::core::Error) -> io::Error {
    io::Error::other(format!("Task Scheduler: {e}"))
}
impl Scheduler {
    pub fn open(sid: &str) -> io::Result<Self> {
        // SAFETY: all interfaces and BSTRs are apartment-local and dropped before uninitializing.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(com)?;
            let apartment = Apartment;
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(com)?;
            let empty = VARIANT::default();
            service
                .Connect(&empty, &empty, &empty, &empty)
                .map_err(com)?;
            let folder = service.GetFolder(&BSTR::from("\\")).map_err(com)?;
            Ok(Self {
                folder,
                name: BSTR::from(format!("FuckRightClickMenu.Guard-{sid}").as_str()),
                _com: apartment,
            })
        }
    }
    pub fn read(&self) -> io::Result<Option<String>> {
        // SAFETY: no user-supplied task names. Only absence is treated as a missing task.
        unsafe {
            match self.folder.GetTask(&self.name) {
                Ok(task) => Ok(Some(task.Xml().map_err(com)?.to_string())),
                Err(e) if e.code().0 == 0x80070002u32 as i32 => Ok(None),
                Err(e) => Err(com(e)),
            }
        }
    }
    pub fn create(&self, sid: &str, exe: &Path) -> io::Result<String> {
        let def = xml(sid, exe)?;
        // SAFETY: create-only registration. No user-editable command or relative working directory.
        // Task Scheduler's default principal ACE is deliberately omitted.
        unsafe {
            let task = self
                .folder
                .RegisterTask(
                    &self.name,
                    &BSTR::from(def.as_str()),
                    TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0,
                    &VARIANT::from(sid),
                    &VARIANT::default(),
                    TASK_LOGON_INTERACTIVE_TOKEN,
                    &VARIANT::from("O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)"),
                )
                .map_err(com)?;
            match task.Xml() {
                Ok(xml) => Ok(xml.to_string()),
                Err(e) => {
                    self.folder.DeleteTask(&self.name, 0).map_err(com)?;
                    Err(com(e))
                }
            }
        }
    }
    pub fn remove(&self, expected: &str) -> io::Result<()> {
        if let Some(actual) = self.read()? {
            if actual != expected {
                return Err(super::invalid());
            }
            // SAFETY: this task's registered XML must match our protected receipt.
            unsafe { self.folder.DeleteTask(&self.name, 0).map_err(com)? }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_interactive_action() {
        let task = xml("S-1-5-21-123", Path::new(r"C:\A&B\Guard.exe")).unwrap();
        for s in [
            "A&amp;B",
            "<LogonTrigger>",
            "<LogonType>InteractiveToken",
            "<RunLevel>HighestAvailable",
            "<Arguments>--guard-login</Arguments>",
            "<Hidden>false</Hidden>",
            "<ExecutionTimeLimit>PT0S",
        ] {
            assert!(task.contains(s))
        }
        assert_eq!(task.matches("<Exec>").count(), 1);
        assert!(!task.to_ascii_lowercase().contains("powershell"));
        assert!(xml("user</UserId>", Path::new(r"C:\Guard.exe")).is_err());
        assert!(xml("S-1-5-21-123", Path::new(r"C:\%TEMP%\Guard.exe")).is_err());
    }
}
