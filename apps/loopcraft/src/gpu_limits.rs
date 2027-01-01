//! The wgpu device asks for no more than its adapter offers, so GPUs below eframe's fixed
//! defaults (such as a Raspberry Pi 5's V3D) still open a device (#697).

use std::sync::Arc;

use eframe::egui_wgpu::WgpuSetupCreateNew;
use eframe::wgpu::{DeviceDescriptor, Limits};

/// `descriptor`, with each limit the adapter can't meet lowered to what it offers.
fn within(mut descriptor: DeviceDescriptor<'static>, adapter: &Limits) -> DeviceDescriptor<'static> {
    descriptor.required_limits = descriptor.required_limits.or_worse_values_from(adapter);
    descriptor
}

/// Wraps `setup.device_descriptor` so every limit requested of the device stays within the
/// selected adapter's limits. Limits the adapter already meets stay as requested.
pub fn keep_within_adapter(setup: &mut WgpuSetupCreateNew) {
    let describe = Arc::clone(&setup.device_descriptor);
    setup.device_descriptor = Arc::new(move |adapter| within(describe(adapter), &adapter.limits()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raspberry_pi_5_vulkan_and_gl_limits_are_lowered_within_adapter() {
        // Vulkan: eframe requests default limits (16 inter-stage variables, 8192 px 2D textures);
        // Raspberry Pi 5 V3D reports 15 and 7680.
        let asked = DeviceDescriptor {
            label: Some("egui wgpu device"),
            required_limits: Limits { max_texture_dimension_2d: 8192, ..Limits::default() },
            ..Default::default()
        };
        let pi_vulkan = Limits { max_inter_stage_shader_variables: 15, max_texture_dimension_2d: 7680, max_bind_groups: 32, ..Limits::default() };
        assert!(!asked.required_limits.check_limits(&pi_vulkan), "default request exceeds Pi 5 Vulkan limits");
        let got = within(asked.clone(), &pi_vulkan);
        assert!(got.required_limits.check_limits(&pi_vulkan), "clamped request fits Pi 5 Vulkan limits");
        assert_eq!((got.required_limits.max_inter_stage_shader_variables, got.required_limits.max_texture_dimension_2d), (15, 7680));
        assert_eq!(got.required_limits.max_bind_groups, Limits::default().max_bind_groups, "met limits are not raised");
        assert_eq!(got.label, Some("egui wgpu device"));
        assert_eq!(got.required_features, Default::default());

        // OpenGL: eframe starts from downlevel_webgl2_defaults() with 8192 px 2D textures;
        // Raspberry Pi 5 GL reports 4096.
        let gl_asked = DeviceDescriptor {
            label: Some("egui wgpu device"),
            required_limits: Limits { max_texture_dimension_2d: 8192, ..Limits::downlevel_webgl2_defaults() },
            ..Default::default()
        };
        let pi_gl = Limits { max_texture_dimension_2d: 4096, ..Limits::downlevel_webgl2_defaults() };
        assert!(!gl_asked.required_limits.check_limits(&pi_gl), "default GL request exceeds Pi 5 GL limits");
        let gl_got = within(gl_asked, &pi_gl);
        assert!(gl_got.required_limits.check_limits(&pi_gl), "clamped GL request fits Pi 5 GL limits");
        assert_eq!(gl_got.required_limits.max_texture_dimension_2d, 4096);
    }

    #[test]
    fn met_limits_stay_unchanged_and_coarser_alignments_are_respected() {
        let wanted = Limits::default();
        let stronger =
            Limits { max_inter_stage_shader_variables: 31, max_texture_dimension_2d: 16384, min_uniform_buffer_offset_alignment: 64, ..Limits::default() };
        let got_stronger = within(DeviceDescriptor { required_limits: wanted.clone(), ..Default::default() }, &stronger);
        assert_eq!(got_stronger.required_limits, wanted);

        let coarser = Limits { min_uniform_buffer_offset_alignment: 512, ..Limits::default() };
        assert!(!wanted.check_limits(&coarser), "default alignment exceeds coarser adapter limit");
        let got_coarser = within(DeviceDescriptor { required_limits: wanted, ..Default::default() }, &coarser);
        assert!(got_coarser.required_limits.check_limits(&coarser));
        assert_eq!(got_coarser.required_limits.min_uniform_buffer_offset_alignment, 512);
    }
}
