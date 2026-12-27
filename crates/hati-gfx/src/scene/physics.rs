//! 3D rigid-body physics integration over `mani::physics::PhysicsWorld`.

use std::collections::HashMap;

use glam::Vec3;
use mani::core::Transform;
use mani::physics::{
    BodyDesc, BodyHandle, BodyType, ColliderShape, CollisionEvent, PhysicsError, PhysicsWorld,
    QueryFilter, RaycastHit,
};
use slotmap::Key;

use super::NodeId;

/// Result of a scene physics raycast mapped back to a [`NodeId`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneRaycastHit {
    pub node: NodeId,
    pub point: Vec3,
    pub normal: Vec3,
    pub distance: f32,
}

/// Per-scene rigid-body physics world mapping `NodeId`s to `mani::physics::BodyHandle`s.
#[derive(Debug)]
pub struct ScenePhysics {
    world: PhysicsWorld,
    node_to_body: HashMap<NodeId, BodyHandle>,
    body_to_node: HashMap<BodyHandle, NodeId>,
}

impl Default for ScenePhysics {
    fn default() -> Self {
        Self::new()
    }
}

impl ScenePhysics {
    pub fn new() -> Self {
        Self {
            world: PhysicsWorld::new(),
            node_to_body: HashMap::new(),
            body_to_node: HashMap::new(),
        }
    }

    pub fn world(&self) -> &PhysicsWorld {
        &self.world
    }

    pub fn world_mut(&mut self) -> &mut PhysicsWorld {
        &mut self.world
    }

    pub fn gravity(&self) -> Vec3 {
        self.world.gravity()
    }

    pub fn set_gravity(&mut self, gravity: Vec3) {
        self.world.set_gravity(gravity);
    }

    /// Attaches or replaces a rigid body and primitive collider on `node`.
    ///
    /// # Errors
    /// Returns [`PhysicsError`] if body dimensions or scale are invalid.
    pub fn add_body(
        &mut self,
        node: NodeId,
        mut desc: BodyDesc,
    ) -> Result<BodyHandle, PhysicsError> {
        let _ = self.remove_body(node);
        desc.user_data = node.data().as_ffi();
        let handle = self.world.add_body(desc)?;
        self.node_to_body.insert(node, handle);
        self.body_to_node.insert(handle, node);
        Ok(handle)
    }

    /// Convenience helper for adding a box/sphere/capsule/cylinder body at `transform`.
    ///
    /// # Errors
    /// Returns [`PhysicsError`] if shape parameters or transform scale are invalid.
    pub fn add_primitive_body(
        &mut self,
        node: NodeId,
        body_type: BodyType,
        shape: ColliderShape,
        transform: Transform,
        mass: Option<f32>,
    ) -> Result<BodyHandle, PhysicsError> {
        let desc = BodyDesc {
            body_type,
            shape,
            transform,
            mass,
            ..BodyDesc::default()
        };
        self.add_body(node, desc)
    }

    pub fn remove_body(&mut self, node: NodeId) -> bool {
        let Some(handle) = self.node_to_body.remove(&node) else {
            return false;
        };
        self.body_to_node.remove(&handle);
        let _ = self.world.remove_body(handle);
        true
    }

    pub fn body_handle(&self, node: NodeId) -> Option<BodyHandle> {
        self.node_to_body.get(&node).copied()
    }

    pub fn body_handles(&self) -> impl Iterator<Item = (NodeId, BodyHandle)> + '_ {
        self.node_to_body
            .iter()
            .map(|(&node, &handle)| (node, handle))
    }

    pub fn apply_impulse(&mut self, node: NodeId, impulse: Vec3) -> Result<(), PhysicsError> {
        let Some(&handle) = self.node_to_body.get(&node) else {
            return Err(PhysicsError::InvalidBodyHandle);
        };
        self.world.apply_impulse(handle, impulse, true)
    }

    pub fn apply_torque_impulse(&mut self, node: NodeId, torque: Vec3) -> Result<(), PhysicsError> {
        let Some(&handle) = self.node_to_body.get(&node) else {
            return Err(PhysicsError::InvalidBodyHandle);
        };
        self.world.apply_torque_impulse(handle, torque, true)
    }

    pub fn set_velocity(&mut self, node: NodeId, velocity: Vec3) -> Result<(), PhysicsError> {
        let Some(&handle) = self.node_to_body.get(&node) else {
            return Err(PhysicsError::InvalidBodyHandle);
        };
        self.world.set_linear_velocity(handle, velocity, true)
    }

    pub fn velocity(&self, node: NodeId) -> Option<Vec3> {
        let &handle = self.node_to_body.get(&node)?;
        self.world.linear_velocity(handle).ok()
    }

    pub fn angular_velocity(&self, node: NodeId) -> Option<Vec3> {
        let &handle = self.node_to_body.get(&node)?;
        self.world.angular_velocity(handle).ok()
    }

    pub fn set_transform(
        &mut self,
        node: NodeId,
        transform: Transform,
    ) -> Result<(), PhysicsError> {
        let Some(&handle) = self.node_to_body.get(&node) else {
            return Err(PhysicsError::InvalidBodyHandle);
        };
        self.world.set_transform(handle, transform)
    }

    pub fn set_kinematic_target(
        &mut self,
        node: NodeId,
        transform: Transform,
    ) -> Result<(), PhysicsError> {
        let Some(&handle) = self.node_to_body.get(&node) else {
            return Err(PhysicsError::InvalidBodyHandle);
        };
        self.world.set_next_kinematic_transform(handle, transform)
    }

    /// Casts a ray and maps the closest hit body back to its owning [`NodeId`].
    pub fn raycast(
        &mut self,
        origin: Vec3,
        direction: Vec3,
        max_distance: f32,
        filter: QueryFilter,
    ) -> Option<SceneRaycastHit> {
        let hit: RaycastHit = self
            .world
            .raycast(origin, direction, max_distance, filter)?;
        let &node = self.body_to_node.get(&hit.body)?;
        Some(SceneRaycastHit {
            node,
            point: hit.point,
            normal: hit.normal,
            distance: hit.distance,
        })
    }

    /// Steps the simulation and returns updated `(NodeId, Transform)` pairs for active bodies.
    pub fn step(&mut self, dt_sec: f32) -> Vec<(NodeId, Transform)> {
        if !dt_sec.is_finite() || dt_sec <= 0.0 || self.world.body_count() == 0 {
            return Vec::new();
        }
        let substeps = self.world.step(dt_sec);
        if substeps == 0 || self.node_to_body.is_empty() {
            return Vec::new();
        }
        let mut updates = Vec::with_capacity(self.node_to_body.len());
        for (&node, &handle) in &self.node_to_body {
            if let Ok(transform) = self.world.transform(handle) {
                updates.push((node, transform));
            }
        }
        updates
    }

    pub fn drain_collision_events(&mut self) -> Vec<CollisionEvent> {
        self.world.drain_collision_events().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slotmap::SlotMap;

    #[test]
    fn dynamic_body_falls_under_gravity_and_responds_to_raycast() {
        let mut nodes: SlotMap<NodeId, ()> = SlotMap::with_key();
        let node = nodes.insert(());

        let mut physics = ScenePhysics::new();
        physics
            .add_primitive_body(
                node,
                BodyType::Dynamic,
                ColliderShape::Sphere { radius: 0.5 },
                Transform::from_position(Vec3::new(0.0, 5.0, 0.0)),
                Some(1.0),
            )
            .unwrap();

        let hit = physics
            .raycast(
                Vec3::new(0.0, 5.0, 5.0),
                Vec3::NEG_Z,
                20.0,
                QueryFilter::default(),
            )
            .unwrap();
        assert_eq!(hit.node, node);

        let updates = physics.step(0.1);
        assert_eq!(updates.len(), 1);
        assert!(updates[0].1.position.y < 5.0);
        assert!(physics.velocity(node).unwrap().y < 0.0);
    }
}
