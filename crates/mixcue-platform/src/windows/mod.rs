use crate::VirtualMic;

pub fn ensure_virtual_mic() -> VirtualMic {
    VirtualMic::Missing { hint: "VB-Audio Virtual Cable not detected".into() }
}

pub fn release_virtual_mic() {}
