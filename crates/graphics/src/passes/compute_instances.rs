use std::{collections::HashMap, path::PathBuf};

use inox_math::{Mat4Ops, Vector4};
use inox_messenger::Listener;
use inox_render::{
    AsBinding, BindingData, BindingFlags, BindingInfo, CommandBuffer, ComputePass, ComputePassData,
    DrawIndexedCommand, GPUBuffer, GPUInstance, GPUMesh, GPUMeshlet, GPUTransform, GPUVector, Mesh,
    MeshId, Pass, RenderContext, RenderContextRc, ShaderStage, TextureView, INSTANCE_DATA_ID,
};

use inox_core::ContextRc;
use inox_resources::{DataTypeResource, Resource, ResourceEvent, SharedDataRc};
use inox_scene::{Object, ObjectId};
use inox_uid::{generate_random_uid, generate_static_uid_from_string, Uid};

pub const COMPUTE_INSTANCES_PIPELINE: &str = "pipelines/ComputeInstances.compute_pipeline";
pub const COMPUTE_INSTANCES_NAME: &str = "ComputeInstancesPass";

pub const ACTIVE_INSTANCE_DATA_ID: Uid = generate_static_uid_from_string("ACTIVE_INSTANCE_DATA_ID");
pub const COMMANDS_DATA_ID: Uid = generate_static_uid_from_string("COMMANDS_DATA_ID");
pub const MESHLETS_COUNT_ID: Uid = generate_static_uid_from_string("MESHLETS_COUNT_ID");

struct TransformMapData {
    transform: GPUTransform,
    id: ObjectId,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CommandsData(pub i32);
impl AsBinding for CommandsData {
    fn count(&self) -> usize {
        1
    }

    fn size(&self) -> u64 {
        std::mem::size_of::<i32>() as u64
    }

    fn fill_buffer(&self, render_context: &RenderContext, buffer: &mut inox_render::BufferRef) {
        buffer.add_to_gpu_buffer(render_context, &[self.0]);
    }
}

pub struct ComputeInstancesPass {
    listener: Listener,
    compute_pass: Resource<ComputePass>,
    shared_data: SharedDataRc,
    binding_data: BindingData,
    meshes: GPUBuffer<GPUMesh>,
    meshlets: GPUBuffer<GPUMeshlet>,
    transforms: GPUVector<GPUTransform>,
    commands: GPUVector<DrawIndexedCommand>,
    commands_data: GPUVector<CommandsData>,
    instances: GPUVector<GPUInstance>,
    active_instances: GPUVector<GPUInstance>,
    meshlets_count: GPUVector<u32>,
    transform_map: HashMap<MeshId, Vec<TransformMapData>>,
    instance_layout_changed: bool,
    is_dirty: bool,
}
unsafe impl Send for ComputeInstancesPass {}
unsafe impl Sync for ComputeInstancesPass {}

impl Pass for ComputeInstancesPass {
    fn name(&self) -> &str {
        COMPUTE_INSTANCES_NAME
    }
    fn static_name() -> &'static str {
        COMPUTE_INSTANCES_NAME
    }
    fn is_active(&self, _render_context: &RenderContext) -> bool {
        true
    }
    fn create(context: &ContextRc, render_context: &RenderContextRc) -> Self
    where
        Self: Sized,
    {
        let listener = Listener::new(context.message_hub());
        listener
            .register::<ResourceEvent<Object>>()
            .register::<ResourceEvent<Mesh>>();

        let compute_data = ComputePassData {
            name: COMPUTE_INSTANCES_NAME.to_string(),
            pipelines: vec![PathBuf::from(COMPUTE_INSTANCES_PIPELINE)],
        };

        Self {
            listener,
            compute_pass: ComputePass::new_resource(
                context.shared_data(),
                context.message_hub(),
                generate_random_uid(),
                &compute_data,
                None,
            ),
            shared_data: context.shared_data().clone(),
            transforms: render_context.global_buffers().vector::<GPUTransform>(),
            transform_map: HashMap::new(),
            instance_layout_changed: false,
            is_dirty: true,
            meshes: render_context.global_buffers().buffer::<GPUMesh>(),
            meshlets: render_context.global_buffers().buffer::<GPUMeshlet>(),
            commands: render_context
                .global_buffers()
                .vector::<DrawIndexedCommand>(),
            instances: render_context
                .global_buffers()
                .vector_with_id::<GPUInstance>(INSTANCE_DATA_ID),
            active_instances: render_context
                .global_buffers()
                .vector_with_id::<GPUInstance>(ACTIVE_INSTANCE_DATA_ID),
            commands_data: render_context
                .global_buffers()
                .vector_with_id::<CommandsData>(COMMANDS_DATA_ID),
            meshlets_count: render_context
                .global_buffers()
                .vector_with_id::<u32>(MESHLETS_COUNT_ID),
            binding_data: BindingData::new(render_context, COMPUTE_INSTANCES_NAME),
        }
    }
    fn init(&mut self, render_context: &RenderContext) {
        inox_profiler::scoped_profile!("compute_instances_pass::init");

        self.process_messages();
        self.update_instances(render_context);

        let commands_count = self.commands_data.read().unwrap().len();
        if commands_count == 0 || self.transforms.read().unwrap().is_empty() {
            return;
        }

        {
            let meshlets_count = {
                let count = self.meshlets.read().unwrap().item_count();
                count
            };

            let mut meshlet_counts = self.meshlets_count.write().unwrap();
            if meshlet_counts.len() != meshlets_count {
                meshlet_counts.resize(meshlets_count, 0);
                meshlet_counts.mark_as_dirty(render_context);
            }
        }
        self.binding_data
            .add_buffer(
                &mut *self.instances.write().unwrap(),
                Some("Instances"),
                BindingInfo {
                    group_index: 0,
                    binding_index: 0,
                    stage: ShaderStage::Compute,
                    flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                    ..Default::default()
                },
            )
            .add_buffer(
                &mut *self.active_instances.write().unwrap(),
                Some("ActiveInstances"),
                BindingInfo {
                    group_index: 0,
                    binding_index: 1,
                    stage: ShaderStage::Compute,
                    flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                    ..Default::default()
                },
            )
            .add_buffer(
                &mut *self.commands_data.write().unwrap(),
                Some("CommandsData"),
                BindingInfo {
                    group_index: 0,
                    binding_index: 2,
                    stage: ShaderStage::Compute,
                    flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                    ..Default::default()
                },
            )
            .add_buffer(
                &mut *self.commands.write().unwrap(),
                Some("Commands"),
                BindingInfo {
                    group_index: 0,
                    binding_index: 3,
                    stage: ShaderStage::Compute,
                    flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                    count: Some(commands_count),
                },
            )
            .add_buffer(
                &mut *self.meshlets_count.write().unwrap(),
                Some("MeshletsCount"),
                BindingInfo {
                    group_index: 0,
                    binding_index: 4,
                    stage: ShaderStage::Compute,
                    flags: BindingFlags::Storage | BindingFlags::ReadWrite,
                    ..Default::default()
                },
            )
            .add_buffer(
                &mut *self.transforms.write().unwrap(),
                Some("Transforms"),
                BindingInfo {
                    group_index: 0,
                    binding_index: 5,
                    stage: ShaderStage::Compute,
                    flags: BindingFlags::Storage | BindingFlags::Read,
                    ..Default::default()
                },
            );

        let mut pass = self.compute_pass.get_mut();
        pass.init(render_context, &mut self.binding_data, None);
    }

    fn update(
        &mut self,
        render_context: &RenderContext,
        _surface_view: &TextureView,
        command_buffer: &mut CommandBuffer,
    ) {
        inox_profiler::scoped_profile!("compute_instances_pass::update");

        let num = self.active_instances.read().unwrap().len();
        if num == 0 {
            return;
        }

        let workgroup_max_size = 256;
        let workgroup_size = num.div_ceil(workgroup_max_size);

        let pass = self.compute_pass.get();
        pass.dispatch(
            render_context,
            &mut self.binding_data,
            command_buffer,
            workgroup_size as u32,
            1,
            1,
        );
    }
}

impl ComputeInstancesPass {
    fn update_instances(&mut self, render_context: &RenderContext) {
        if !self.is_dirty {
            return;
        }
        self.is_dirty = false;
        let invalidate_history = self.instance_layout_changed;
        self.instance_layout_changed = false;
        {
            let mut transforms = self.transforms.write().unwrap();
            let mut commands = self.commands.write().unwrap();
            let mut commands_data = self.commands_data.write().unwrap();
            let mut instances = self.instances.write().unwrap();
            let mut active_instances = self.active_instances.write().unwrap();

            commands_data.clear();
            transforms.clear();
            instances.clear();
            active_instances.clear();
            commands.clear();

            let meshes = self.meshes.read().unwrap();
            self.transform_map.iter().for_each(|(mesh_id, data)| {
                if let Some((mesh, _mesh_index)) = meshes.get_first_with_index(mesh_id) {
                    let base_instance = transforms.len() as u32;
                    let meshlets = self.meshlets.read().unwrap();
                    if let Some(meshlets) = meshlets.get(mesh_id) {
                        let current_len = instances.len();
                        instances.reserve(current_len + meshlets.len() * data.len());
                        let current_len = commands_data.len();
                        commands_data.resize(current_len + meshlets.len(), CommandsData(-1));
                        commands
                            .resize(current_len + meshlets.len(), DrawIndexedCommand::default());
                        data.iter().enumerate().for_each(|(j, mesh_instance)| {
                            transforms.push(mesh_instance.transform);
                            meshlets.iter().enumerate().for_each(|(i, meshlet)| {
                                instances.push(GPUInstance {
                                    transform_id: base_instance + j as u32,
                                    mesh_id: meshlet.mesh_index,
                                    meshlet_id: mesh.meshlets_offset + i as u32,
                                    command_id: -1,
                                });
                            });
                        });
                    }
                }
            });

            active_instances.clone_from(&instances);
            transforms.mark_as_dirty(render_context);
            commands_data.mark_as_dirty(render_context);
            instances.mark_as_dirty(render_context);
            active_instances.mark_as_dirty(render_context);
            commands.mark_as_dirty(render_context);
        }

        if invalidate_history {
            render_context
                .global_buffers()
                .constant_data
                .write()
                .unwrap()
                .invalidate_history(render_context);
        }
        render_context
            .global_buffers()
            .recreate_tlas(render_context);
    }

    fn process_object(&mut self, id: &ObjectId) {
        if let Some(object) = self.shared_data.get_resource::<Object>(id) {
            let meshes = object.get().components_of_type::<Mesh>();
            let mut current_mesh_counts = HashMap::<MeshId, usize>::new();
            for mesh in &meshes {
                *current_mesh_counts.entry(*mesh.id()).or_default() += 1;
            }
            let mut mapped_mesh_counts = HashMap::<MeshId, usize>::new();
            for (mesh_id, instances) in &self.transform_map {
                let instance_count = instances
                    .iter()
                    .filter(|instance| instance.id == *id)
                    .count();
                if instance_count > 0 {
                    mapped_mesh_counts.insert(*mesh_id, instance_count);
                }
            }
            if current_mesh_counts != mapped_mesh_counts {
                self.instance_layout_changed = true;
                self.is_dirty = true;
                self.transform_map.retain(|mesh_id, instances| {
                    if !current_mesh_counts.contains_key(mesh_id) {
                        instances.retain(|instance| instance.id != *id);
                    }
                    !instances.is_empty()
                });
            }

            meshes.iter().for_each(|mesh| {
                let instances = self.transform_map.entry(*mesh.id()).or_default();
                let matrix = object.get().transform();
                let position = matrix.translation();
                let scale = matrix.scale();
                let bb_min = *mesh.get().min();
                let bb_max = *mesh.get().max();

                let result = instances.iter_mut().find(|e| e.id == *object.id());
                if let Some(data) = result {
                    data.transform.orientation = matrix.orientation().into();
                    data.transform.position_scale_x =
                        Vector4::new(position.x, position.y, position.z, scale.x).into();
                    data.transform.bb_min_scale_y =
                        Vector4::new(bb_min.x, bb_min.y, bb_min.z, scale.y).into();
                    data.transform.bb_max_scale_z =
                        Vector4::new(bb_max.x, bb_max.y, bb_max.z, scale.z).into();
                } else {
                    let transform = GPUTransform {
                        orientation: matrix.orientation().into(),
                        position_scale_x: Vector4::new(position.x, position.y, position.z, scale.x)
                            .into(),
                        bb_min_scale_y: Vector4::new(bb_min.x, bb_min.y, bb_min.z, scale.y).into(),
                        bb_max_scale_z: Vector4::new(bb_max.x, bb_max.y, bb_max.z, scale.z).into(),
                    };
                    instances.push(TransformMapData {
                        transform,
                        id: *object.id(),
                    });
                }
                self.is_dirty = true;
            });
        }
    }

    fn process_messages(&mut self) {
        let mut object_events = Vec::new();
        self.listener
            .process_messages(|e: &ResourceEvent<Object>| match e {
                ResourceEvent::Created(object) => object_events.push((*object.id(), false)),
                ResourceEvent::Changed(id) => object_events.push((*id, false)),
                ResourceEvent::Destroyed(id) => object_events.push((*id, true)),
            })
            .process_messages(|e: &ResourceEvent<Mesh>| match e {
                ResourceEvent::Created(mesh) => {
                    if let Some(instances) = self.transform_map.get_mut(mesh.id()) {
                        instances.iter_mut().for_each(|e| {
                            let bb_min = *mesh.get().min();
                            let bb_max = *mesh.get().max();
                            e.transform.bb_min_scale_y = Vector4::new(
                                bb_min.x,
                                bb_min.y,
                                bb_min.z,
                                e.transform.bb_min_scale_y[3],
                            )
                            .into();
                            e.transform.bb_max_scale_z = Vector4::new(
                                bb_max.x,
                                bb_max.y,
                                bb_max.z,
                                e.transform.bb_max_scale_z[3],
                            )
                            .into();
                        });
                        self.instance_layout_changed = true;
                        self.is_dirty = true;
                    }
                }
                ResourceEvent::Changed(id) => {
                    if let Some(mesh) = self.shared_data.get_resource::<Mesh>(id) {
                        if let Some(instances) = self.transform_map.get_mut(id) {
                            instances.iter_mut().for_each(|e| {
                                let bb_min = *mesh.get().min();
                                let bb_max = *mesh.get().max();
                                e.transform.bb_min_scale_y = Vector4::new(
                                    bb_min.x,
                                    bb_min.y,
                                    bb_min.z,
                                    e.transform.bb_min_scale_y[3],
                                )
                                .into();
                                e.transform.bb_max_scale_z = Vector4::new(
                                    bb_max.x,
                                    bb_max.y,
                                    bb_max.z,
                                    e.transform.bb_max_scale_z[3],
                                )
                                .into();
                            });
                            self.instance_layout_changed = true;
                            self.is_dirty = true;
                        }
                    }
                }
                _ => {}
            });
        for (id, destroyed) in object_events {
            if destroyed {
                self.transform_map.iter_mut().for_each(|(_, instances)| {
                    instances.retain(|instance| {
                        if instance.id == id {
                            self.instance_layout_changed = true;
                            self.is_dirty = true;
                            false
                        } else {
                            true
                        }
                    });
                });
            } else {
                self.process_object(&id);
            }
        }
    }
}
