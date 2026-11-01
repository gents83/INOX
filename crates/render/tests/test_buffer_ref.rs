use std::sync::Arc;

use inox_messenger::MessageHub;
use inox_render::{common::BufferRef, AsBinding, RenderContext};
use inox_resources::SharedData;

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gpu_buffer_preserves_its_label_on_initial_allocation() {
    let Some(render_context) = futures::executor::block_on(RenderContext::create_headless(
        Arc::new(SharedData::default()),
        Arc::new(MessageHub::default()),
    )) else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };
    let mut buffer = BufferRef::default();
    let mut values = vec![1u32, 2, 3];

    buffer.bind(
        Some("Wavefront Queue Header"),
        &mut values,
        None,
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        &render_context,
    );

    assert_eq!(buffer.name(), "Wavefront Queue Header Buffer");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn unchanged_buffer_is_not_rebound_without_dirty_mark() {
    let Some(render_context) = futures::executor::block_on(RenderContext::create_headless(
        Arc::new(SharedData::default()),
        Arc::new(MessageHub::default()),
    )) else {
        eprintln!("SKIPPED: no native WebGPU adapter available");
        return;
    };
    let binding_data = render_context.binding_data_buffer();
    let mut values = vec![1u32, 2, 3];
    let buffer_id = values.buffer_id();
    let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;

    assert!(binding_data.bind_buffer(
        Some("Stable Buffer"),
        &mut values,
        None,
        usage,
        &render_context
    ));
    binding_data.clear_buffers_changed();
    assert!(!binding_data.bind_buffer(
        Some("Stable Buffer"),
        &mut values,
        None,
        usage,
        &render_context
    ));

    values[0] = 4;
    render_context.mark_as_dirty(buffer_id);
    assert!(binding_data.bind_buffer(
        Some("Stable Buffer"),
        &mut values,
        None,
        usage,
        &render_context
    ));
    assert!(!binding_data.bind_buffer(
        Some("Stable Buffer"),
        &mut values,
        None,
        usage,
        &render_context
    ));
}
