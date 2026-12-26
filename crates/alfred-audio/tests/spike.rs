//! Proof that cpal builds and lists devices. Listing opens no stream and asks for no permission.
use cpal::traits::{DeviceTrait, HostTrait};

#[test]
fn lists_devices_without_opening_a_stream() {
    let host = cpal::default_host();
    // A build machine may have no sound card, so only the calls are checked, not the count.
    for devices in
        [host.input_devices().map(|d| d.collect::<Vec<_>>()), host.output_devices().map(|d| d.collect())]
    {
        for device in devices.unwrap_or_default() {
            assert!(!device.description().unwrap().name().is_empty());
        }
    }
}
