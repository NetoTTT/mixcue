use crate::VirtualMic;

pub fn ensure_virtual_mic() -> VirtualMic {
    VirtualMic::Missing { hint: "VB-Audio Virtual Cable not detected".into() }
}

pub fn release_virtual_mic() {}

pub fn system_language() -> String {
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..n.saturating_sub(1).max(0) as usize])
}

#[link(name = "kernel32")]
extern "system" {
    fn GetUserDefaultLocaleName(name: *mut u16, len: i32) -> i32;
}
