use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock},
};

use crate::{AsBinding, BufferId, BufferRef, RenderContext};

#[derive(Default)]
pub struct BindingDataBuffer {
    pub buffers: RwLock<HashMap<BufferId, BufferRef>>,
    dirty_buffers: RwLock<HashSet<BufferId>>,
    changed_this_frame: RwLock<HashMap<BufferId, bool>>,
}

pub type BindingDataBufferRc = Arc<BindingDataBuffer>;

impl BindingDataBuffer {
    pub fn has_buffer(&self, uid: &BufferId) -> bool {
        self.buffers.read().unwrap().contains_key(uid)
    }
    pub fn is_buffer_changed(&self, id: BufferId) -> bool {
        if let Some(v) = self.changed_this_frame.read().unwrap().get(&id) {
            return *v;
        }
        !self.buffers.read().unwrap().contains_key(&id)
    }
    fn is_buffer_or_usage_changed(&self, id: BufferId, usage: wgpu::BufferUsages) -> bool {
        self.buffers
            .read()
            .unwrap()
            .get(&id)
            .is_none_or(|buffer| !buffer.usage().contains(usage))
    }
    /// Schedule one CPU-to-GPU upload; later bindings of the same buffer in
    /// this frame reuse that upload unless its GPU allocation changes.
    pub fn mark_buffer_as_changed(&self, id: BufferId) {
        self.dirty_buffers.write().unwrap().insert(id);
    }
    pub fn clear_buffers_changed(&self) {
        self.changed_this_frame.write().unwrap().clear();
    }
    pub fn bind_buffer_with_id<T>(
        &self,
        id: BufferId,
        label: Option<&str>,
        data: &mut T,
        count: Option<usize>,
        usage: wgpu::BufferUsages,
        render_context: &RenderContext,
    ) -> bool
    where
        T: AsBinding,
    {
        let allocation_changed = self.is_buffer_or_usage_changed(id, usage);
        let data_changed = self.dirty_buffers.write().unwrap().remove(&id);
        if !allocation_changed && !data_changed {
            return false;
        }

        let buffer_changed = {
            let mut bind_data_buffer = self.buffers.write().unwrap();
            let buffer = bind_data_buffer.entry(id).or_default();
            buffer.bind(label, data, count, usage, render_context)
        };
        if buffer_changed {
            self.changed_this_frame.write().unwrap().insert(id, true);
        }
        true
    }
    pub fn bind_buffer<T>(
        &self,
        label: Option<&str>,
        data: &mut T,
        count: Option<usize>,
        usage: wgpu::BufferUsages,
        render_context: &RenderContext,
    ) -> bool
    where
        T: AsBinding,
    {
        let id = data.buffer_id();
        self.bind_buffer_with_id(id, label, data, count, usage, render_context)
    }

    /// Rewrite an already-bound storage buffer immediately after its CPU mirror changes.
    ///
    /// `mark_buffer_as_changed` only schedules a later binding pass. Queue headers are
    /// reset during pass updates, after binding initialization, so they need this direct
    /// upload path before the command buffer is encoded.
    pub fn update_buffer<T>(&self, data: &mut T, render_context: &RenderContext) -> bool
    where
        T: AsBinding,
    {
        let id = data.buffer_id();
        let usage = wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_DST
            | wgpu::BufferUsages::COPY_SRC;
        let buffer_changed = {
            let mut buffers = self.buffers.write().unwrap();
            let buffer = buffers.entry(id).or_default();
            buffer.bind(None, data, None, usage, render_context)
        };
        self.dirty_buffers.write().unwrap().remove(&id);
        if buffer_changed {
            self.changed_this_frame.write().unwrap().insert(id, true);
        }
        buffer_changed
    }
}
