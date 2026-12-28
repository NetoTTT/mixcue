use cpal::traits::{DeviceTrait, HostTrait};

#[allow(dead_code)]
pub fn output_names() -> Vec<String> {
    names(cpal::default_host().output_devices().ok())
}

pub fn input_names() -> Vec<String> {
    names(cpal::default_host().input_devices().ok())
}

fn names<I: Iterator<Item = cpal::Device>>(devs: Option<I>) -> Vec<String> {
    devs.into_iter()
        .flatten()
        .filter_map(|d| d.description().ok().map(|x| x.name().to_string()))
        .collect()
}
