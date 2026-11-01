use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, RwLock,
    },
};

use inox_bvh::{create_linearized_bvh, BVHTree, GPUBVHNode, AABB};
use inox_math::{quantize_half, InnerSpace, Mat4Ops, Matrix4, VecBase, Vector2, Vector3};
use inox_resources::{to_slice, Buffer, ResourceId, ResourceTrait};
use inox_uid::{generate_static_uid_from_string, generate_uid_from_type, Uid};

use crate::{
    pack_meshlet_range, AsBinding, ConstantDataRw, GPUInstance, GPULight, GPUMaterial, GPUMesh,
    GPUMeshlet, GPUPrimitiveIndices, GPUTexture, GPUTransform, GPUVertexAttributes,
    GPUVertexIndices, GPUVertexPosition, Light, LightId, LightType, Material, MaterialData,
    MaterialFlags, MaterialId, Mesh, MeshData, MeshFlags, MeshId, PackedLightAliasData,
    PackedSceneBuilder, PackedSceneData, RenderContext, SceneTableKind, TextureId, TextureType,
    INVALID_INDEX, MAX_LOD_LEVELS, PACKED_LIGHT_ALIAS_CAPACITY,
};

pub const INSTANCE_DATA_ID: Uid = generate_static_uid_from_string("INSTANCE_DATA_ID");

pub const TLAS_UID: ResourceId = generate_static_uid_from_string("TLAS");
pub const LUT_PBR_CHARLIE_UID: ResourceId = generate_static_uid_from_string("LUT_PBR_CHARLIE_UID");
pub const LUT_PBR_GGX_UID: ResourceId = generate_static_uid_from_string("LUT_PBR_GGX_UID");
pub const ENV_MAP_UID: ResourceId = generate_static_uid_from_string("ENV_MAP_UID");

/// Computes a conservative world-space bound for an instance, including all
/// corners so rotations and negative scales cannot escape the TLAS box.
pub fn transform_bvh_bounds(node: &GPUBVHNode, matrix: Matrix4, index: i32) -> AABB {
    let node_min: Vector3 = node.min.into();
    let node_max: Vector3 = node.max.into();
    let corners = [
        [node_min.x, node_min.y, node_min.z],
        [node_min.x, node_min.y, node_max.z],
        [node_min.x, node_max.y, node_min.z],
        [node_min.x, node_max.y, node_max.z],
        [node_max.x, node_min.y, node_min.z],
        [node_max.x, node_min.y, node_max.z],
        [node_max.x, node_max.y, node_min.z],
        [node_max.x, node_max.y, node_max.z],
    ];
    let transformed = corners.map(|corner| matrix.rotate_point(corner.into()));
    let min = transformed.iter().copied().reduce(|a, b| a.min(b)).unwrap();
    let max = transformed.iter().copied().reduce(|a, b| a.max(b)).unwrap();
    AABB::create(min, max, index)
}

pub const ATOMIC_SIZE: u32 = 32;
pub const NUM_FRAMES_OF_HISTORY: usize = 2;

pub type AtomicCounter = Arc<RwLock<AtomicU32>>;

pub trait GPUDataBuffer {}

impl<T> GPUDataBuffer for Buffer<T> where T: Clone + Default + 'static {}
pub trait GPUDataVector {}

impl<T> GPUDataVector for Vec<T> where T: Clone {}

pub type GPUBuffer<T> = Arc<RwLock<Buffer<T>>>;
pub type GPUVector<T> = Arc<RwLock<Vec<T>>>;
pub type DynGPUBuffer = Arc<RwLock<dyn GPUDataBuffer>>;
pub type DynGPUVector = Arc<RwLock<dyn GPUDataVector>>;
pub type DynGPUBufferMap = HashMap<Uid, DynGPUBuffer>;
pub type DynGPUVectorMap = HashMap<Uid, DynGPUVector>;

const EMISSIVE_REPRESENTATIVE_COUNT: usize = 4;

#[derive(Clone, Copy)]
struct EmissiveTriangle {
    vertices: [Vector3; 3],
    area: f32,
}

struct EmissiveCandidate {
    identity: EmissiveSampleCacheIdentity,
    transform_id: u32,
    transform_signature: [u32; 16],
    matrix: Matrix4,
    color: [f32; 3],
    has_area_samples: bool,
    centroid: Vector3,
    intensity: f32,
    representative_count: usize,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct EmissiveSampleCacheIdentity {
    pub(crate) source_instance: u32,
    pub(crate) mesh_id: u32,
    pub(crate) meshlet_id: u32,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct EmissiveSampleCacheKey {
    identity: EmissiveSampleCacheIdentity,
    geometry_generation: u64,
    transform_signature: [u32; 16],
    representative_count: usize,
}

#[derive(Default)]
pub(crate) struct EmissiveSampleCache {
    geometry_generation: u64,
    samples: HashMap<EmissiveSampleCacheKey, Vec<Vector3>>,
    keys_by_identity: HashMap<EmissiveSampleCacheIdentity, EmissiveSampleCacheKey>,
    #[cfg(test)]
    sample_build_count: usize,
}

impl EmissiveSampleCache {
    pub(crate) fn get_or_build<F>(
        &mut self,
        identity: EmissiveSampleCacheIdentity,
        transform_signature: [u32; 16],
        representative_count: usize,
        build: F,
    ) -> Vec<Vector3>
    where
        F: FnOnce() -> Vec<Vector3>,
    {
        let key = EmissiveSampleCacheKey {
            identity,
            geometry_generation: self.geometry_generation,
            transform_signature,
            representative_count,
        };
        if let Some(existing_key) = self.keys_by_identity.get(&identity) {
            if *existing_key == key {
                if let Some(samples) = self.samples.get(&key) {
                    return samples.clone();
                }
            }
            self.samples.remove(existing_key);
        }

        #[cfg(test)]
        {
            self.sample_build_count += 1;
        }

        let samples = build()
            .into_iter()
            .take(representative_count.min(EMISSIVE_REPRESENTATIVE_COUNT))
            .collect::<Vec<_>>();
        self.samples.insert(key, samples.clone());
        self.keys_by_identity.insert(identity, key);
        samples
    }

    fn cached_has_area_samples(
        &self,
        identity: EmissiveSampleCacheIdentity,
        transform_signature: [u32; 16],
    ) -> Option<bool> {
        let key = self.keys_by_identity.get(&identity)?;
        if key.geometry_generation != self.geometry_generation
            || key.transform_signature != transform_signature
        {
            return None;
        }
        self.samples.get(key).map(|samples| !samples.is_empty())
    }

    fn retain_active_identities(&mut self, active: &HashSet<EmissiveSampleCacheIdentity>) {
        let samples = &mut self.samples;
        self.keys_by_identity.retain(|identity, key| {
            if active.contains(identity) {
                true
            } else {
                samples.remove(key);
                false
            }
        });
    }

    pub(crate) fn invalidate_geometry(&mut self) {
        self.geometry_generation = self.geometry_generation.wrapping_add(1);
        self.samples.clear();
        self.keys_by_identity.clear();
    }
}

fn emissive_transform_signature(transform: &GPUTransform) -> [u32; 16] {
    let mut signature = [0; 16];
    signature[..4].copy_from_slice(&transform.orientation.map(f32::to_bits));
    signature[4..8].copy_from_slice(&transform.position_scale_x.map(f32::to_bits));
    signature[8..12].copy_from_slice(&transform.bb_min_scale_y.map(f32::to_bits));
    signature[12..].copy_from_slice(&transform.bb_max_scale_z.map(f32::to_bits));
    signature
}

fn stable_emissive_sample_hash(
    mesh_id: u32,
    meshlet_id: u32,
    transform_id: u32,
    instance_id: u32,
    sample_index: u32,
    salt: u32,
) -> u32 {
    let mut hash = 0x9e37_79b9u32;
    for value in [
        mesh_id,
        meshlet_id,
        transform_id,
        instance_id,
        sample_index,
        salt,
    ] {
        hash ^= value
            .wrapping_add(0x9e37_79b9)
            .wrapping_add(hash << 6)
            .wrapping_add(hash >> 2);
        hash ^= hash >> 16;
        hash = hash.wrapping_mul(0x7feb_352d);
        hash ^= hash >> 15;
        hash = hash.wrapping_mul(0x846c_a68b);
        hash ^= hash >> 16;
    }
    hash
}

fn emissive_hash_unit(hash: u32) -> f32 {
    (hash >> 8) as f32 * (1.0 / 16_777_216.0)
}

fn emissive_meshlet_triangles(
    indices: &[GPUVertexIndices],
    vertex_positions: &[GPUVertexPosition],
    mesh: &GPUMesh,
    meshlet: &GPUMeshlet,
    transform: &GPUTransform,
    matrix: Matrix4,
) -> Vec<EmissiveTriangle> {
    let Some(index_start) = usize::try_from(meshlet.indices_offset).ok() else {
        return Vec::new();
    };
    let Some(index_count) = usize::try_from(meshlet.indices_count).ok() else {
        return Vec::new();
    };
    let Some(index_end) = index_start.checked_add(index_count) else {
        return Vec::new();
    };
    if index_count == 0 || index_count % 3 != 0 || index_end > indices.len() {
        return Vec::new();
    }

    let bounds_min = Vector3::new(
        transform.bb_min_scale_y[0],
        transform.bb_min_scale_y[1],
        transform.bb_min_scale_y[2],
    );
    let bounds_max = Vector3::new(
        transform.bb_max_scale_z[0],
        transform.bb_max_scale_z[1],
        transform.bb_max_scale_z[2],
    );
    if ![
        bounds_min.x,
        bounds_min.y,
        bounds_min.z,
        bounds_max.x,
        bounds_max.y,
        bounds_max.z,
    ]
    .into_iter()
    .all(f32::is_finite)
    {
        return Vec::new();
    }

    let mut triangles = Vec::with_capacity(index_count / 3);
    for index_triangle in indices[index_start..index_end].as_chunks::<3>().0 {
        let mut vertices = [Vector3::new(0.0, 0.0, 0.0); 3];
        let mut valid = true;
        for (corner, index) in index_triangle.iter().enumerate() {
            let Some(vertex_index) = mesh.vertices_position_offset.checked_add(index.0) else {
                valid = false;
                break;
            };
            let Some(packed_position) = vertex_positions.get(vertex_index as usize) else {
                valid = false;
                break;
            };
            let word = packed_position.0;
            let normalized = Vector3::new(
                ((word >> 20) & 0x3ff) as f32 / 1023.0,
                ((word >> 10) & 0x3ff) as f32 / 1023.0,
                (word & 0x3ff) as f32 / 1023.0,
            );
            let local = Vector3::new(
                bounds_min.x + (bounds_max.x - bounds_min.x) * normalized.x,
                bounds_min.y + (bounds_max.y - bounds_min.y) * normalized.y,
                bounds_min.z + (bounds_max.z - bounds_min.z) * normalized.z,
            );
            let world = matrix.rotate_point(local);
            if ![world.x, world.y, world.z].into_iter().all(f32::is_finite) {
                valid = false;
                break;
            }
            vertices[corner] = world;
        }
        if !valid {
            continue;
        }

        let area = (vertices[1] - vertices[0])
            .cross(vertices[2] - vertices[0])
            .magnitude()
            * 0.5;
        if area.is_finite() && area > 0.0 {
            triangles.push(EmissiveTriangle { vertices, area });
        }
    }
    triangles
}

fn sample_emissive_triangles(
    triangles: &[EmissiveTriangle],
    mesh_id: u32,
    meshlet_id: u32,
    transform_id: u32,
    instance_id: u32,
    sample_count: usize,
) -> Vec<Vector3> {
    if triangles.is_empty() || sample_count == 0 {
        return Vec::new();
    }

    let mut distribution = Vec::with_capacity(triangles.len());
    let mut total_area = 0.0f64;
    for triangle in triangles {
        total_area += triangle.area as f64;
        distribution.push((triangle, total_area));
    }
    if !total_area.is_finite() || total_area <= 0.0 {
        return Vec::new();
    }

    let mut samples = Vec::with_capacity(sample_count);
    for sample_index in 0..sample_count {
        let sample_index = sample_index as u32;
        let jitter = emissive_hash_unit(stable_emissive_sample_hash(
            mesh_id,
            meshlet_id,
            transform_id,
            instance_id,
            sample_index,
            0x68bc_21eb,
        ));
        let target = (sample_index as f64 + jitter as f64) / sample_count as f64 * total_area;
        let (triangle, _) = distribution
            .iter()
            .find(|(_, cumulative_area)| target < *cumulative_area)
            .unwrap_or_else(|| distribution.last().unwrap());

        let u = emissive_hash_unit(stable_emissive_sample_hash(
            mesh_id,
            meshlet_id,
            transform_id,
            instance_id,
            sample_index,
            0x02e5_be93,
        ));
        let v = emissive_hash_unit(stable_emissive_sample_hash(
            mesh_id,
            meshlet_id,
            transform_id,
            instance_id,
            sample_index,
            0x967a_889b,
        ));
        let root = u.sqrt();
        let barycentric = [1.0 - root, root * (1.0 - v), root * v];
        let point = triangle.vertices[0] * barycentric[0]
            + triangle.vertices[1] * barycentric[1]
            + triangle.vertices[2] * barycentric[2];
        if [point.x, point.y, point.z].into_iter().all(f32::is_finite) {
            samples.push(point);
        }
    }
    samples
}

//Alignment should be 4, 8, 16 or 32 bytes
#[derive(Default)]
pub struct GlobalBuffers {
    pub constant_data: ConstantDataRw,
    pub tlas_start_index: AtomicCounter,
    pub buffers: Arc<RwLock<DynGPUBufferMap>>,
    pub vectors: Arc<RwLock<DynGPUVectorMap>>,
    /// Keeps the CPU-side mesh/material association available while resources
    /// arrive in either order.  Packed mesh records need the material index
    /// before emissive-light derivation can run.
    mesh_material_ids: Arc<RwLock<HashMap<MeshId, MaterialId>>>,
    emissive_sample_cache: Arc<RwLock<EmissiveSampleCache>>,
}
unsafe impl Send for GlobalBuffers {}
unsafe impl Sync for GlobalBuffers {}

impl GlobalBuffers {
    pub fn buffer_with_id<T>(&self, id: Uid) -> Arc<RwLock<Buffer<T>>>
    where
        T: Clone + Default + 'static,
    {
        if let Some(buffer) = self.buffers.read().unwrap().get(&id) {
            let any = Arc::into_raw(buffer.clone());
            return unsafe { Arc::from_raw(any as *const RwLock<Buffer<T>>) };
        }
        let mut buffers = self.buffers.write().unwrap();
        if let Some(buffer) = buffers.get(&id) {
            let any = Arc::into_raw(buffer.clone());
            return unsafe { Arc::from_raw(any as *const RwLock<Buffer<T>>) };
        }
        let buffer = Arc::new(RwLock::new(Buffer::<T>::default()));
        buffers.insert(id, buffer.clone());
        buffer
    }
    pub fn vector_with_id<T>(&self, id: Uid) -> Arc<RwLock<Vec<T>>>
    where
        T: Clone + 'static,
    {
        if let Some(vector) = self.vectors.read().unwrap().get(&id) {
            let any = Arc::into_raw(vector.clone());
            return unsafe { Arc::from_raw(any as *const RwLock<Vec<T>>) };
        }
        let mut vectors = self.vectors.write().unwrap();
        if let Some(vector) = vectors.get(&id) {
            let any = Arc::into_raw(vector.clone());
            return unsafe { Arc::from_raw(any as *const RwLock<Vec<T>>) };
        }
        let vector = Arc::new(RwLock::new(Vec::<T>::default()));
        vectors.insert(id, vector.clone());
        vector
    }
    pub fn buffer<T>(&self) -> Arc<RwLock<Buffer<T>>>
    where
        T: Clone + Default + 'static,
    {
        let id = generate_uid_from_type::<T>();
        self.buffer_with_id(id)
    }
    pub fn vector<T>(&self) -> Arc<RwLock<Vec<T>>>
    where
        T: Clone + 'static,
    {
        let id = generate_uid_from_type::<T>();
        self.vector_with_id(id)
    }

    /// Builds bounded point representatives for emissive mesh instances.
    ///
    /// Derive up to four deterministic area-weighted points from each emissive
    /// meshlet's packed triangles. Geometry-less meshlets retain the legacy
    /// bounding-sphere centroid representative.
    #[cfg(test)]
    pub(crate) fn emissive_sample_build_count(&self) -> usize {
        self.emissive_sample_cache
            .read()
            .unwrap()
            .sample_build_count
    }

    fn synthetic_emissive_lights(&self, current_count: usize) -> Vec<GPULight> {
        if current_count >= PACKED_LIGHT_ALIAS_CAPACITY {
            self.emissive_sample_cache
                .write()
                .unwrap()
                .retain_active_identities(&HashSet::new());
            return Vec::new();
        }
        let instances = self
            .vector_with_id::<GPUInstance>(INSTANCE_DATA_ID)
            .read()
            .unwrap()
            .clone();
        let transforms = self.vector::<GPUTransform>().read().unwrap().clone();
        let meshes = self.buffer::<GPUMesh>().read().unwrap().data().to_vec();
        let meshlets = self.buffer::<GPUMeshlet>().read().unwrap().data().to_vec();
        let materials = self.buffer::<GPUMaterial>().read().unwrap().data().to_vec();
        let mut candidates = Vec::new();

        for (instance_index, instance) in instances.into_iter().enumerate() {
            let Some(mesh) = meshes.get(instance.mesh_id as usize) else {
                continue;
            };
            if mesh.material_index < 0 {
                continue;
            }
            let Some(material) = materials.get(mesh.material_index as usize) else {
                continue;
            };
            let color = material.emissive_color;
            let strength = material.emissive_strength;
            let luminance = color[0] * 0.2126 + color[1] * 0.7152 + color[2] * 0.0722;
            if !color.iter().all(|v| v.is_finite() && *v >= 0.0)
                || !strength.is_finite()
                || strength <= 0.0
                || !luminance.is_finite()
                || luminance <= 0.0
            {
                continue;
            }
            let Some(transform) = transforms.get(instance.transform_id as usize) else {
                continue;
            };
            let Some(meshlet) = meshlets.get(instance.meshlet_id as usize) else {
                continue;
            };
            let orientation = transform.orientation.into();
            let position = Vector3::new(
                transform.position_scale_x[0],
                transform.position_scale_x[1],
                transform.position_scale_x[2],
            );
            let scale = Vector3::new(
                transform.position_scale_x[3],
                transform.bb_min_scale_y[3],
                transform.bb_max_scale_z[3],
            );
            let matrix = Matrix4::from_translation_orientation_scale(position, orientation, scale);
            let local_centroid = Vector3::new(
                meshlet.bounding_sphere[0],
                meshlet.bounding_sphere[1],
                meshlet.bounding_sphere[2],
            );
            let centroid = matrix.rotate_point(local_centroid);
            let radius = meshlet.bounding_sphere[3].abs();
            let area_estimate = (core::f32::consts::PI * radius * radius).max(0.01);
            let intensity = strength * luminance * area_estimate * 4.0 * core::f32::consts::PI;
            if !intensity.is_finite() || intensity <= 0.0 {
                continue;
            }

            candidates.push(EmissiveCandidate {
                identity: EmissiveSampleCacheIdentity {
                    source_instance: instance_index as u32,
                    mesh_id: instance.mesh_id,
                    meshlet_id: instance.meshlet_id,
                },
                transform_id: instance.transform_id,
                transform_signature: emissive_transform_signature(transform),
                matrix,
                color,
                has_area_samples: false,
                centroid,
                intensity,
                representative_count: 0,
            });
        }

        {
            let mut cache = self.emissive_sample_cache.write().unwrap();
            for candidate in &mut candidates {
                if let Some(has_area_samples) =
                    cache.cached_has_area_samples(candidate.identity, candidate.transform_signature)
                {
                    candidate.has_area_samples = has_area_samples;
                    continue;
                }

                let initial_sample = cache.get_or_build(
                    candidate.identity,
                    candidate.transform_signature,
                    1,
                    || {
                        let indices = self.buffer::<GPUVertexIndices>();
                        let indices = indices.read().unwrap();
                        let vertex_positions = self.buffer::<GPUVertexPosition>();
                        let vertex_positions = vertex_positions.read().unwrap();
                        let mesh = &meshes[candidate.identity.mesh_id as usize];
                        let meshlet = &meshlets[candidate.identity.meshlet_id as usize];
                        let transform = &transforms[candidate.transform_id as usize];
                        let triangles = emissive_meshlet_triangles(
                            indices.data(),
                            vertex_positions.data(),
                            mesh,
                            meshlet,
                            transform,
                            candidate.matrix,
                        );
                        sample_emissive_triangles(
                            &triangles,
                            candidate.identity.mesh_id,
                            candidate.identity.meshlet_id,
                            candidate.transform_id,
                            candidate.identity.source_instance,
                            1,
                        )
                    },
                );
                candidate.has_area_samples = !initial_sample.is_empty();
            }
        }
        candidates.retain(|candidate| {
            candidate.has_area_samples
                || [
                    candidate.centroid.x,
                    candidate.centroid.y,
                    candidate.centroid.z,
                ]
                .into_iter()
                .all(f32::is_finite)
        });

        let mut remaining_capacity = PACKED_LIGHT_ALIAS_CAPACITY - current_count;
        let first_pass_count = candidates.len().min(remaining_capacity);
        for candidate in candidates.iter_mut().take(first_pass_count) {
            candidate.representative_count = 1;
        }
        remaining_capacity -= first_pass_count;

        while remaining_capacity > 0 {
            let mut allocated_in_round = false;
            for candidate in &mut candidates {
                if candidate.representative_count == 0
                    || !candidate.has_area_samples
                    || candidate.representative_count >= EMISSIVE_REPRESENTATIVE_COUNT
                {
                    continue;
                }
                candidate.representative_count += 1;
                remaining_capacity -= 1;
                allocated_in_round = true;
                if remaining_capacity == 0 {
                    break;
                }
            }
            if !allocated_in_round {
                break;
            }
        }

        let active_identities = candidates
            .iter()
            .map(|candidate| candidate.identity)
            .collect::<HashSet<_>>();
        self.emissive_sample_cache
            .write()
            .unwrap()
            .retain_active_identities(&active_identities);

        let make_light = |position: Vector3, intensity: f32, color: [f32; 3], source_instance| {
            let mut light = GPULight {
                position: position.into(),
                light_type: LightType::Point.into(),
                direction: [0.0, -1.0, 0.0],
                intensity,
                color,
                range: 0.0,
                inner_cone_angle: 0.0,
                outer_cone_angle: core::f32::consts::PI,
                _padding1: 0.0,
                _padding2: 0.0,
            };
            light.set_synthetic_emissive_source_instance(source_instance);
            light
        };
        let mut result = Vec::new();
        for candidate in candidates {
            if candidate.representative_count == 0 {
                continue;
            }
            let representatives = {
                let mut cache = self.emissive_sample_cache.write().unwrap();
                cache.get_or_build(
                    candidate.identity,
                    candidate.transform_signature,
                    candidate.representative_count,
                    || {
                        let indices = self.buffer::<GPUVertexIndices>();
                        let indices = indices.read().unwrap();
                        let vertex_positions = self.buffer::<GPUVertexPosition>();
                        let vertex_positions = vertex_positions.read().unwrap();
                        let mesh = &meshes[candidate.identity.mesh_id as usize];
                        let meshlet = &meshlets[candidate.identity.meshlet_id as usize];
                        let transform = &transforms[candidate.transform_id as usize];
                        let triangles = emissive_meshlet_triangles(
                            indices.data(),
                            vertex_positions.data(),
                            mesh,
                            meshlet,
                            transform,
                            candidate.matrix,
                        );
                        sample_emissive_triangles(
                            &triangles,
                            candidate.identity.mesh_id,
                            candidate.identity.meshlet_id,
                            candidate.transform_id,
                            candidate.identity.source_instance,
                            candidate.representative_count,
                        )
                    },
                )
            };
            if representatives.is_empty() {
                result.push(make_light(
                    candidate.centroid,
                    candidate.intensity,
                    candidate.color,
                    candidate.identity.source_instance,
                ));
                continue;
            }

            let representative_intensity = candidate.intensity / representatives.len() as f32;
            if !representative_intensity.is_finite() || representative_intensity <= 0.0 {
                continue;
            }
            result.extend(representatives.into_iter().map(|representative| {
                make_light(
                    representative,
                    representative_intensity,
                    candidate.color,
                    candidate.identity.source_instance,
                )
            }));
        }
        result
    }

    /// Packs scene tables into one offset-addressed storage payload. The
    /// resulting layout is shared by native, WebGPU, and mobile shaders.
    pub fn packed_scene_data(&self) -> PackedSceneData {
        let mut builder = PackedSceneBuilder::new();

        let indices = self.buffer::<GPUVertexIndices>();
        builder.append_typed(
            SceneTableKind::Indices,
            indices.read().unwrap().data(),
            std::mem::size_of::<GPUVertexIndices>() / 4,
        );
        let positions = self.buffer::<GPUVertexPosition>();
        builder.append_typed(
            SceneTableKind::VertexPositions,
            positions.read().unwrap().data(),
            std::mem::size_of::<GPUVertexPosition>() / 4,
        );
        let attributes = self.buffer::<GPUVertexAttributes>();
        builder.append_typed(
            SceneTableKind::VertexAttributes,
            attributes.read().unwrap().data(),
            std::mem::size_of::<GPUVertexAttributes>() / 4,
        );
        let instances = self.vector_with_id::<GPUInstance>(INSTANCE_DATA_ID);
        builder.append_typed(
            SceneTableKind::Instances,
            instances.read().unwrap().as_slice(),
            std::mem::size_of::<GPUInstance>() / 4,
        );
        let transforms = self.vector::<GPUTransform>();
        builder.append_typed(
            SceneTableKind::Transforms,
            transforms.read().unwrap().as_slice(),
            std::mem::size_of::<GPUTransform>() / 4,
        );
        let meshes = self.buffer::<GPUMesh>();
        builder.append_typed(
            SceneTableKind::Meshes,
            meshes.read().unwrap().data(),
            std::mem::size_of::<GPUMesh>() / 4,
        );
        let meshlets = self.buffer::<GPUMeshlet>();
        builder.append_typed(
            SceneTableKind::Meshlets,
            meshlets.read().unwrap().data(),
            std::mem::size_of::<GPUMeshlet>() / 4,
        );
        let bvh = self.buffer::<GPUBVHNode>();
        builder.append_typed(
            SceneTableKind::Bvh,
            bvh.read().unwrap().data(),
            std::mem::size_of::<GPUBVHNode>() / 4,
        );
        let materials = self.buffer::<GPUMaterial>();
        builder.append_typed(
            SceneTableKind::Materials,
            materials.read().unwrap().data(),
            std::mem::size_of::<GPUMaterial>() / 4,
        );
        let textures = self.buffer::<GPUTexture>();
        builder.append_typed(
            SceneTableKind::Textures,
            textures.read().unwrap().data(),
            std::mem::size_of::<GPUTexture>() / 4,
        );
        let lights = self.buffer::<GPULight>();
        let light_data = lights.read().unwrap();
        // Buffer storage keeps freed ranges until they are reused. Pack only
        // occupied entries so removed lights cannot remain addressable or enter
        // the alias table with stale power.
        let mut active_lights = Vec::with_capacity(light_data.item_count());
        light_data.for_each_data(|_, _, light| {
            let mut light = *light;
            light.clear_synthetic_emissive_source_instance();
            active_lights.push(light);
        });
        active_lights.extend(self.synthetic_emissive_lights(active_lights.len()));
        builder.append_typed(
            SceneTableKind::Lights,
            &active_lights,
            std::mem::size_of::<GPULight>() / 4,
        );
        let aliases = PackedLightAliasData::from_lights(&active_lights);
        builder.append_light_aliases(&aliases);

        builder.finish()
    }
}

impl GlobalBuffers {
    fn extract_meshlets(
        &self,
        render_context: &RenderContext,
        mesh_data: &MeshData,
        mesh_id: &MeshId,
        mesh_index: u32,
        indices_offset: u32,
    ) -> (usize, usize, Vec<usize>, Vec<usize>) {
        inox_profiler::scoped_profile!("render_buffers::extract_meshlets");

        let mut meshlets = Vec::new();
        let mut lod_meshlets_count = Vec::new();
        mesh_data
            .meshlets
            .iter()
            .enumerate()
            .for_each(|(lod_level, meshlets_data)| {
                lod_meshlets_count.push(meshlets_data.len());
                assert!(
                    lod_level < MAX_LOD_LEVELS,
                    "meshlet LOD level exceeds GPU budget"
                );
                meshlets_data.iter().for_each(|meshlet_data| {
                    let meshlet = GPUMeshlet {
                        mesh_index,
                        lod_level: (MAX_LOD_LEVELS - 1 - lod_level) as u32,
                        indices_offset: indices_offset
                            .checked_add(meshlet_data.indices_offset)
                            .expect("meshlet index offset overflow"),
                        indices_count: meshlet_data.indices_count,
                        aabb_min: meshlet_data.aabb_min.into(),
                        aabb_max: meshlet_data.aabb_max.into(),
                        parent_error: meshlet_data.parent_error,
                        group_error: meshlet_data.error,
                        bounding_sphere: meshlet_data.bounding_sphere.into(),
                        parent_bounding_sphere: meshlet_data.parent_bounding_sphere.into(),
                    };
                    meshlets.push(meshlet);
                });
            });
        let mut lod_meshlets_starting_offset = Vec::with_capacity(lod_meshlets_count.len());
        let mut lod_meshlets_ending_offset = Vec::with_capacity(lod_meshlets_count.len());
        let mut total_offset = 0;
        lod_meshlets_count.iter().for_each(|&count| {
            lod_meshlets_starting_offset.push(total_offset);
            total_offset += count;
            lod_meshlets_ending_offset.push(total_offset);
        });
        if meshlets.is_empty() {
            inox_log::debug_log!("No meshlet data for mesh {:?}", mesh_id);
        }
        let mesh_bvh_range = self
            .buffer::<GPUBVHNode>()
            .write()
            .unwrap()
            .allocate(mesh_id, mesh_data.meshlets_bvh.last().unwrap())
            .1;
        let blas_index = mesh_bvh_range.start as _;
        self.buffer::<GPUBVHNode>().write().unwrap().data_mut()[mesh_bvh_range]
            .iter_mut()
            .for_each(|n| {
                if n.miss >= 0 {
                    n.miss += blas_index as i32;
                }
            });
        self.buffer::<GPUBVHNode>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);

        let meshlet_range = self
            .buffer::<GPUMeshlet>()
            .write()
            .unwrap()
            .allocate(mesh_id, meshlets.as_slice())
            .1;
        let meshlet_start_index = meshlet_range.start as i32;
        self.buffer::<GPUMeshlet>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);

        lod_meshlets_starting_offset.reverse();
        lod_meshlets_ending_offset.reverse();
        (
            blas_index,
            meshlet_start_index as _,
            lod_meshlets_starting_offset,
            lod_meshlets_ending_offset,
        )
    }
    fn add_vertex_data(
        &self,
        render_context: &RenderContext,
        mesh_id: &MeshId,
        mesh_data: &MeshData,
    ) -> (u32, u32, u32) {
        inox_profiler::scoped_profile!("render_buffers::add_vertex_data");

        debug_assert!(
            mesh_data.vertex_count() > 0,
            "No vertices for mesh {mesh_id:?}"
        );
        debug_assert!(
            !mesh_data.indices.is_empty(),
            "No indices for mesh {mesh_id:?}"
        );

        let vertex_offset = self
            .buffer::<GPUVertexPosition>()
            .write()
            .unwrap()
            .allocate(mesh_id, to_slice(mesh_data.vertex_positions.as_slice()))
            .1
            .start;
        self.buffer::<GPUVertexPosition>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);
        let attributes_offset = self
            .buffer::<GPUVertexAttributes>()
            .write()
            .unwrap()
            .allocate(mesh_id, to_slice(mesh_data.vertex_attributes.as_slice()))
            .1
            .start;
        self.buffer::<GPUVertexAttributes>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);
        let indices_offset = self
            .buffer::<GPUVertexIndices>()
            .write()
            .unwrap()
            .allocate(
                mesh_id,
                mesh_data
                    .indices
                    .iter()
                    .map(|v| GPUVertexIndices(*v))
                    .collect::<Vec<_>>()
                    .as_slice(),
            )
            .1
            .start;
        self.buffer::<GPUVertexIndices>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);
        if !render_context.capabilities().primitive_index {
            let mut primitive_indices = Vec::with_capacity(mesh_data.indices.len());
            for (new_index, _i) in mesh_data.indices.iter().enumerate() {
                primitive_indices.push(GPUPrimitiveIndices(new_index as _));
            }
            self.buffer::<GPUPrimitiveIndices>()
                .write()
                .unwrap()
                .allocate(mesh_id, &primitive_indices);
            self.buffer::<GPUPrimitiveIndices>()
                .write()
                .unwrap()
                .mark_as_dirty(render_context);
        }
        (
            vertex_offset as _,
            indices_offset as _,
            attributes_offset as _,
        )
    }
    pub fn add_mesh(
        &self,
        render_context: &RenderContext,
        mesh_id: &MeshId,
        mesh_data: &MeshData,
    ) -> usize {
        inox_profiler::scoped_profile!("render_buffers::add_mesh");
        self.emissive_sample_cache
            .write()
            .unwrap()
            .invalidate_geometry();
        self.remove_mesh(render_context, mesh_id, false);
        if mesh_data.vertex_count() == 0 {
            return INVALID_INDEX as _;
        }
        let mesh_index = self
            .buffer::<GPUMesh>()
            .write()
            .unwrap()
            .push(mesh_id, GPUMesh::default())
            .1
            .start;

        let (vertex_offset, indices_offset, attributes_offset) =
            self.add_vertex_data(render_context, mesh_id, mesh_data);
        let (blas_index, meshlet_offset, lod_meshlets_starting_offset, lod_meshlets_ending_offsets) =
            self.extract_meshlets(
                render_context,
                mesh_data,
                mesh_id,
                mesh_index as _,
                indices_offset,
            );

        {
            let meshes = self.buffer::<GPUMesh>();
            let mut meshes = meshes.write().unwrap();
            let mesh = meshes.get_first_mut(mesh_id).unwrap();
            mesh.vertices_position_offset = vertex_offset;
            mesh.vertices_attribute_offset = attributes_offset;
            mesh.flags_and_vertices_attribute_layout = mesh_data.vertex_layout.into();
            mesh.blas_index = blas_index as _;
            mesh.indices_offset = indices_offset as _;
            mesh.indices_count = mesh_data.indices.len() as _;
            mesh.meshlets_offset = meshlet_offset as _;
            mesh.lods_meshlets_offset
                .iter_mut()
                .enumerate()
                .for_each(|(i, c)| {
                    if i < lod_meshlets_starting_offset.len()
                        && i < lod_meshlets_ending_offsets.len()
                    {
                        *c = pack_meshlet_range(
                            lod_meshlets_starting_offset[i],
                            lod_meshlets_ending_offsets[i],
                        )
                        .expect("meshlet LOD range exceeds packed 16-bit format");
                    }
                });
        }
        self.buffer::<GPUMesh>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);
        self.recreate_tlas(render_context);
        mesh_index
    }
    pub fn recreate_tlas(&self, render_context: &RenderContext) {
        inox_profiler::scoped_profile!("render_buffers::recreate_tlas");
        let mut meshes_aabbs = Vec::new();
        {
            let instances = self.vector_with_id::<GPUInstance>(INSTANCE_DATA_ID);
            let instances = instances.read().unwrap();
            let meshes = self.buffer::<GPUMesh>();
            let meshes = meshes.read().unwrap();
            let transforms = self.vector::<GPUTransform>();
            let transforms = transforms.read().unwrap();
            let bvh = self.buffer::<GPUBVHNode>();
            let bvh = bvh.read().unwrap();
            let bvh_data = bvh.data();
            instances.iter().enumerate().for_each(|(i, instance)| {
                let Some(mesh) = meshes.data().get(instance.mesh_id as usize) else {
                    inox_log::debug_log!("Skipping TLAS instance with invalid mesh index");
                    return;
                };
                let Some(node) = bvh_data.get(mesh.blas_index as usize) else {
                    inox_log::debug_log!("Skipping TLAS instance with invalid BLAS index");
                    return;
                };
                let Some(transform) = transforms.get(instance.transform_id as usize) else {
                    inox_log::debug_log!("Skipping TLAS instance with invalid transform index");
                    return;
                };
                let p = inox_math::Vector4::from(transform.position_scale_x);
                let s_y = inox_math::Vector4::from(transform.bb_min_scale_y);
                let s_z = inox_math::Vector4::from(transform.bb_max_scale_z);
                let matrix = Matrix4::from_translation_orientation_scale(
                    p.xyz(),
                    transform.orientation.into(),
                    Vector3::new(p.w, s_y.w, s_z.w),
                );
                meshes_aabbs.push(transform_bvh_bounds(node, matrix, i as _));
            });
        }
        let tlas_starting_index = if meshes_aabbs.is_empty() {
            self.buffer::<GPUBVHNode>()
                .write()
                .unwrap()
                .remove(&TLAS_UID);
            u32::MAX
        } else {
            //inox_log::debug_log!("recreate_tlas with {} instances", meshes_aabbs.len());
            let bvh = BVHTree::new(&meshes_aabbs);
            let linearized_bvh = create_linearized_bvh(&bvh);
            let bvh = self.buffer::<GPUBVHNode>();
            let mut bvh = bvh.write().unwrap();
            let tlas_range = bvh.allocate(&TLAS_UID, &linearized_bvh).1;
            let tlas_starting_index = tlas_range.start as _;
            bvh.data_mut()[tlas_range].iter_mut().for_each(|n| {
                if n.miss >= 0 {
                    n.miss += tlas_starting_index as i32;
                }
            });
            bvh.mark_as_dirty(render_context);
            tlas_starting_index
        };
        self.tlas_start_index
            .write()
            .unwrap()
            .store(tlas_starting_index, Ordering::SeqCst);
    }
    pub fn change_mesh(&self, render_context: &RenderContext, mesh_id: &MeshId, mesh: &mut Mesh) {
        inox_profiler::scoped_profile!("render_buffers::change_mesh");
        if let Some(material) = mesh.material() {
            self.mesh_material_ids
                .write()
                .unwrap()
                .insert(*mesh_id, *material.id());
        }
        let meshes = self.buffer::<GPUMesh>();
        let mut meshes = meshes.write().unwrap();
        if let Some(m) = meshes.get_first_mut(mesh_id) {
            if let Some(material) = mesh.material() {
                if let Some(data) = self
                    .buffer::<GPUMaterial>()
                    .read()
                    .unwrap()
                    .indices(material.id())
                {
                    m.material_index = data.range().start as _;
                }
                if let Some(material) = self
                    .buffer::<GPUMaterial>()
                    .write()
                    .unwrap()
                    .get_first_mut(material.id())
                {
                    let flags: MaterialFlags = material.flags.into();
                    if flags.contains(MaterialFlags::AlphaModeBlend) || material.base_color[3] < 1.
                    {
                        mesh.remove_flag(MeshFlags::Opaque);
                        mesh.add_flag(MeshFlags::Tranparent);
                    }
                }
            }

            let mesh_flags = mesh.flags();
            let vertex_attribute_layout = m.flags_and_vertices_attribute_layout & 0x0000FFFF;
            let flags: u32 = (*mesh_flags).into();
            m.flags_and_vertices_attribute_layout = vertex_attribute_layout | (flags << 16);
            meshes.mark_as_dirty(render_context);
        }
    }
    pub fn remove_mesh(
        &self,
        render_context: &RenderContext,
        mesh_id: &MeshId,
        recreate_tlas: bool,
    ) {
        inox_profiler::scoped_profile!("render_buffers::remove_mesh");

        let mesh_removed = { self.buffer::<GPUMesh>().write().unwrap().remove(mesh_id) };
        if mesh_removed {
            self.emissive_sample_cache
                .write()
                .unwrap()
                .invalidate_geometry();
            self.mesh_material_ids.write().unwrap().remove(mesh_id);
            self.buffer::<GPUMesh>()
                .write()
                .unwrap()
                .mark_as_dirty(render_context);
            self.buffer::<GPUMeshlet>().write().unwrap().remove(mesh_id);
            self.buffer::<GPUMeshlet>()
                .write()
                .unwrap()
                .mark_as_dirty(render_context);
            self.buffer::<GPUBVHNode>().write().unwrap().remove(mesh_id);
            self.buffer::<GPUBVHNode>()
                .write()
                .unwrap()
                .mark_as_dirty(render_context);
            self.buffer::<GPUVertexIndices>()
                .write()
                .unwrap()
                .remove(mesh_id);
            self.buffer::<GPUVertexIndices>()
                .write()
                .unwrap()
                .mark_as_dirty(render_context);
            self.buffer::<GPUVertexPosition>()
                .write()
                .unwrap()
                .remove(mesh_id);
            self.buffer::<GPUVertexPosition>()
                .write()
                .unwrap()
                .mark_as_dirty(render_context);
            self.buffer::<GPUVertexAttributes>()
                .write()
                .unwrap()
                .remove(mesh_id);
            self.buffer::<GPUVertexAttributes>()
                .write()
                .unwrap()
                .mark_as_dirty(render_context);
        }
        if recreate_tlas {
            self.recreate_tlas(render_context);
        }
    }
    pub fn add_material(
        &self,
        render_context: &RenderContext,
        material_id: &MaterialId,
        material: &mut Material,
    ) {
        inox_profiler::scoped_profile!("render_buffers::add_material");

        let mut textures_index_and_coord_set = [0; TextureType::Count as _];
        material
            .textures()
            .iter()
            .enumerate()
            .for_each(|(i, handle_texture)| {
                if let Some(texture) = handle_texture {
                    textures_index_and_coord_set[i] = (texture.get().texture_index() + 1) as u32;
                }
            });
        let materials = self.buffer::<GPUMaterial>();
        let mut materials = materials.write().unwrap();
        if let Some(m) = materials.get_first_mut(material_id) {
            for (v, item) in textures_index_and_coord_set.iter().enumerate() {
                let i = v & 3; // Equivalent to index % 4 (faster than modulo on power of 2)
                let j = v >> 2; // Equivalent to index / 4 (faster than division by power of 2)
                m.textures_index_and_coord_set[j][i] = f32::from_bits(*item);
            }
        } else {
            let mut m = GPUMaterial::default();
            for (v, item) in textures_index_and_coord_set.iter().enumerate() {
                let i = v & 3; // Equivalent to index % 4 (faster than modulo on power of 2)
                let j = v >> 2; // Equivalent to index / 4 (faster than division by power of 2)
                m.textures_index_and_coord_set[j][i] = f32::from_bits(*item);
            }
            let index = materials.push(material_id, m).1.start;
            material.set_material_index(index as _);
        }
        materials.mark_as_dirty(render_context);
        drop(materials);
        // Mesh data can arrive before its material resource. Repair every
        // already-uploaded mesh when the material index becomes available.
        let material_index = self
            .buffer::<GPUMaterial>()
            .read()
            .unwrap()
            .indices(material_id)
            .map(|range| range.range().start as i32);
        if let Some(material_index) = material_index {
            let mesh_material_ids = self.mesh_material_ids.read().unwrap();
            let mesh_buffer = self.buffer::<GPUMesh>();
            let mut meshes = mesh_buffer.write().unwrap();
            let mut changed = false;
            for (mesh_id, associated_material) in mesh_material_ids.iter() {
                if associated_material == material_id {
                    if let Some(mesh) = meshes.get_first_mut(mesh_id) {
                        if mesh.material_index != material_index {
                            mesh.material_index = material_index;
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                meshes.mark_as_dirty(render_context);
            }
        }
        self.constant_data
            .write()
            .unwrap()
            .invalidate_history(render_context);
    }
    pub fn update_material(
        &self,
        render_context: &RenderContext,
        material_id: &MaterialId,
        material_data: &MaterialData,
    ) {
        inox_profiler::scoped_profile!("render_buffers::update_material");
        let materials = self.buffer::<GPUMaterial>();
        let mut materials = materials.write().unwrap();
        if let Some(material) = materials.get_first_mut(material_id) {
            for (v, t) in material_data.texcoords_set.iter().enumerate() {
                let i = v & 3; // Equivalent to index % 4 (faster than modulo on power of 2)
                let j = v >> 2; // Equivalent to index / 4 (faster than division by power of 2)
                let mut v = f32::to_bits(material.textures_index_and_coord_set[j][i]);
                v |= (*t << 28) as u32;
                material.textures_index_and_coord_set[j][i] = f32::from_bits(v);
            }
            material.roughness_factor = material_data.roughness_factor;
            material.metallic_factor = material_data.metallic_factor;
            material.ior = material_data.ior;
            material.transmission_factor = material_data.transmission_factor;
            material.base_color = material_data.base_color.into();
            material.emissive_color = material_data.emissive_color.into();
            material.occlusion_strength = material_data.occlusion_strength;
            material.diffuse_color = material_data.diffuse_factor.into();
            material.specular_color = material_data.specular_glossiness_factor.into();
            material.attenuation_color_and_distance =
                material_data.attenuation_color_and_distance.into();
            material.thickness_factor = material_data.thickness_factor;
            material.normal_scale_and_alpha_cutoff = quantize_half(material_data.normal_scale)
                as u32
                | ((quantize_half(material_data.alpha_cutoff) as u32) << 16);
            material.emissive_strength = material_data.emissive_strength;
            material.flags = material_data.flags.into();
            materials.mark_as_dirty(render_context);
            self.constant_data
                .write()
                .unwrap()
                .invalidate_history(render_context);
        }
    }
    pub fn remove_material(&self, render_context: &RenderContext, material_id: &MaterialId) {
        inox_profiler::scoped_profile!("render_buffers::remove_material");

        self.buffer::<GPUMaterial>()
            .write()
            .unwrap()
            .remove(material_id);
        self.buffer::<GPUMaterial>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);
        self.constant_data
            .write()
            .unwrap()
            .invalidate_history(render_context);
    }

    pub fn add_light(&self, render_context: &RenderContext, light_id: &LightId, light: &mut Light) {
        inox_profiler::scoped_profile!("render_buffers::add_light");
        if !light.is_active() {
            self.remove_light(render_context, light_id);
            light.invalidate();
            return;
        }

        let lights = self.buffer::<GPULight>();
        let mut lights = lights.write().unwrap();
        let was_present = lights.get_first_with_index(light_id).is_some();
        let index = lights.push(light_id, *light.data()).1.start;
        light.set_light_index(index as _);
        lights.mark_as_dirty(render_context);
        drop(lights);

        if !was_present {
            let mut constant_data = self.constant_data.write().unwrap();
            let next_count = constant_data.num_lights() + 1;
            constant_data.set_num_lights(render_context, next_count);
        }
        self.constant_data
            .write()
            .unwrap()
            .invalidate_history(render_context);
    }
    pub fn update_light(
        &self,
        render_context: &RenderContext,
        light_id: &LightId,
        light_data: &GPULight,
    ) -> u32 {
        inox_profiler::scoped_profile!("render_buffers::update_light");
        let lights = self.buffer::<GPULight>();
        let mut lights = lights.write().unwrap();
        let (index, inserted) =
            if let Some((light, index)) = lights.get_first_with_index_mut(light_id) {
                *light = *light_data;
                (index, false)
            } else {
                let inserted = lights.push(light_id, *light_data).1;
                (inserted.start as u32, true)
            };
        lights.mark_as_dirty(render_context);
        drop(lights);
        if inserted {
            let mut constant_data = self.constant_data.write().unwrap();
            let next_count = constant_data.num_lights() + 1;
            constant_data.set_num_lights(render_context, next_count);
        }
        self.constant_data
            .write()
            .unwrap()
            .invalidate_history(render_context);
        index
    }
    pub fn remove_light(&self, render_context: &RenderContext, light_id: &LightId) -> bool {
        inox_profiler::scoped_profile!("render_buffers::remove_light");

        let lights = self.buffer::<GPULight>();
        let removed = lights.write().unwrap().remove(light_id);
        if !removed {
            return false;
        }
        lights.write().unwrap().mark_as_dirty(render_context);
        let mut constant_data = self.constant_data.write().unwrap();
        let next_count = constant_data.num_lights().saturating_sub(1);
        constant_data.set_num_lights(render_context, next_count);
        constant_data.invalidate_history(render_context);
        true
    }

    pub fn add_texture(
        &self,
        render_context: &RenderContext,
        texture_id: &TextureId,
        texture_data: &GPUTexture,
        lut_id: &Uid,
    ) -> usize {
        inox_profiler::scoped_profile!("render_buffers::add_texture");

        let uniform_index = self
            .buffer::<GPUTexture>()
            .write()
            .unwrap()
            .push(texture_id, *texture_data)
            .1
            .start;
        if !lut_id.is_nil() {
            self.constant_data
                .write()
                .unwrap()
                .set_LUT(render_context, lut_id, uniform_index as _);
        }

        self.buffer::<GPUTexture>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);
        uniform_index
    }
    pub fn remove_texture(&self, render_context: &RenderContext, texture_id: &TextureId) {
        inox_profiler::scoped_profile!("render_buffers::remove_texture");

        self.buffer::<GPUTexture>()
            .write()
            .unwrap()
            .remove(texture_id);

        self.buffer::<GPUTexture>()
            .write()
            .unwrap()
            .mark_as_dirty(render_context);
    }

    pub fn update_constant_data(
        &self,
        render_context: &RenderContext,
        view_proj_near_far_fov: (Matrix4, Matrix4, f32, f32, f32),
        screen_size: Vector2,
        debug_coords: Vector2,
    ) {
        inox_profiler::scoped_profile!("render_context::update_constant_data");
        let render = render_context.frame_dimensions().render;
        self.constant_data.write().unwrap().update(
            render_context,
            view_proj_near_far_fov,
            (screen_size, debug_coords),
            Vector2::new(render.width as f32, render.height as f32),
            self.tlas_start_index
                .read()
                .unwrap()
                .load(Ordering::Relaxed),
        );
    }
}
