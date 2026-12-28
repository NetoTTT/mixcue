use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STOP,
    SERVICE_STOPPED,
};

const TIMEOUT: Duration = Duration::from_secs(15);

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn state(service: &Handle) -> Result<SERVICE_STATUS_CURRENT_STATE, String> {
    let mut status = SERVICE_STATUS::default();
    unsafe { QueryServiceStatus(service.0, &mut status) }.map_err(|e| e.to_string())?;
    Ok(status.dwCurrentState)
}

fn wait_for(service: &Handle, target: SERVICE_STATUS_CURRENT_STATE) -> Result<(), String> {
    let start = Instant::now();
    while state(service)? != target {
        if start.elapsed() > TIMEOUT {
            return Err("timed out".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}

fn restart_inner() -> Result<(), String> {
    let manager = Handle(
        unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT) }.map_err(|e| e.to_string())?,
    );
    let service = Handle(
        unsafe {
            OpenServiceW(
                manager.0,
                w!("Audiosrv"),
                SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS,
            )
        }
        .map_err(|e| e.to_string())?,
    );
    if state(&service)? != SERVICE_STOPPED {
        let mut status = SERVICE_STATUS::default();
        unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) }
            .map_err(|e| format!("stop: {e}"))?;
        wait_for(&service, SERVICE_STOPPED).map_err(|e| format!("stop: {e}"))?;
    }
    unsafe { StartServiceW(service.0, None) }.map_err(|e| format!("start: {e}"))?;
    wait_for(&service, SERVICE_RUNNING).map_err(|e| format!("start: {e}"))
}

/// Restarts the Windows Audio service so renamed endpoints show up; failures are only logged.
pub fn restart() {
    if let Err(e) = restart_inner() {
        eprintln!("mixcue: could not restart Audiosrv: {e}");
    }
}
