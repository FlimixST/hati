--!strict

export type Color = { number } | string
export type Vec3 = { number }

export type OrbitOptions = {
    target: Vec3?,
    distance: number?,
    yaw: number?,
    pitch: number?,
}

export type CameraOptions = {
    pos: Vec3?,
    target: Vec3?,
    up: Vec3?,
    orbit: OrbitOptions?,
    vmd: (string | boolean)?,
    loop: boolean?,
    speed: number?,
    fov: number?,
    ortho: number?,
    near: number?,
    far: number?,
}

export type SunOptions = {
    dir: Vec3?,
    color: Color?,
    intensity: number?,
    ambient: Color?,
}

export type SkyOptions = {
    enabled: boolean?,
    zenith: Color?,
    horizon: Color?,
    ground: Color?,
    sun_disk: number?,
    ibl: number?,
}

export type FogOptions = {
    enabled: boolean?,
    color: Color?,
    start: number?,
    end_dist: number?,
    density: number?,
    mode: ("linear" | "exp" | "exp2")?,
}

export type PostOptions = {
    tone: ("agx" | "aces" | "none")?,
    bloom: number?,
    bloom_threshold: number?,
    exposure: number?,
    tint: Color?,
    saturation: number?,
    contrast: number?,
    vignette: number?,
    vignette_softness: number?,
    dof: number?,
    dof_focus: number?,
    dof_range: number?,
    ssao: number?,
    ssao_radius: number?,
    chromatic: number?,
    glitch: number?,
    grain: number?,
    shader: (PostShader | boolean)?,
    params: { number }?,
}

export type PhysicsOptions = {
    enabled: boolean?,
    gravity: Vec3?,
}

export type BodyOptions = {
    shape: ("box" | "sphere" | "capsule" | "cylinder")?,
    size: (number | Vec3)?,
    half_extents: Vec3?,
    radius: number?,
    height: number?,
    axis: ("x" | "y" | "z")?,
    motion: ("dynamic" | "static" | "kinematic")?,
    mass: number?,
    friction: number?,
    restitution: number?,
    linear_damping: number?,
    angular_damping: number?,
    lock_tilt: boolean?,
    group: number?,
    mask: number?,
}

export type RaycastHit = {
    node: Node?,
    point: Vec3,
    normal: Vec3,
    distance: number,
}

export type SceneOptions = {
    bg: (Color | "transparent" | boolean)?,
    camera: CameraOptions?,
    sun: SunOptions?,
    sky: (boolean | SkyOptions)?,
    env: string?,
    fog: (boolean | FogOptions)?,
    post: PostOptions?,
    shadows: boolean?,
    msaa: number?,
    fps_limit: (number | boolean)?,
    physics: (boolean | PhysicsOptions)?,
}

export type MaterialOptions = {
    color: Color?,
    opacity: number?,
    emissive: Color?,
    emissive_strength: number?,
    roughness: number?,
    metallic: number?,
    unlit: boolean?,
    transparent: boolean?,
    double_sided: boolean?,
    cast_shadow: boolean?,
    receive_shadow: boolean?,
    params: { number }?,
}

export type NodeOptions = MaterialOptions & {
    pos: Vec3?,
    rot: Vec3?,
    scale: (number | Vec3)?,
    visible: boolean?,
    parent: (Node | boolean)?,
    physics: boolean?,
}

export type PrimitiveOptions = NodeOptions & {
    size: (number | { number })?,
    radius: number?,
    height: number?,
    segments: number?,
    texture: string?,
}

export type MeshOptions = NodeOptions & {
    positions: { number },
    normals: { number }?,
    uvs: { number }?,
    indices: { number }?,
    texture: string?,
}

export type ShaderOptions = {
    cull: ("back" | "front" | "none")?,
    blend: ("none" | "alpha" | "straight" | "premul" | "premultiplied")?,
    depth_write: boolean?,
}

export type ParticleShape = "circle" | "star" | "petal" | "ring" | "smoke"

export type ParticleEmitterOptions = {
    pos: Vec3?,
    spread: (number | Vec3)?,
    vel_min: Vec3?,
    vel_max: Vec3?,
    gravity: Vec3?,
    drag: number?,
    size_start: number?,
    size_end: number?,
    color_start: Color?,
    color_end: Color?,
    life_min: number?,
    life_max: number?,
    shape: ParticleShape?,
    rot_min: number?,
    rot_max: number?,
    spin_min: number?,
    spin_max: number?,
}

export type ParticleOptions = ParticleEmitterOptions & {
    capacity: number?,
    seed: number?,
    additive: boolean?,
    visible: boolean?,
    rate: number?,
}

export type Bounds = {
    min: Vec3,
    max: Vec3,
}

export type Shader = {
    remove: (self: Shader) -> boolean,
}

export type PostShader = {
    remove: (self: PostShader) -> boolean,
}

export type Particles = {
    burst: (self: Particles, count: number, opts: ParticleEmitterOptions?) -> Particles,
    set: (self: Particles, opts: ParticleOptions) -> Particles,
    pos: (self: Particles, x: number, y: number, z: number) -> Particles,
    rate: (self: Particles, v: number) -> Particles,
    visible: (self: Particles, v: boolean) -> Particles,
    clear: (self: Particles) -> Particles,
    count: (self: Particles) -> number,
    remove: (self: Particles) -> boolean,
}

export type PlayOptions = {
    loop: boolean?,
    speed: number?,
    fade: number?,
}

export type LightOptions = {
    kind: ("point" | "spot")?,
    pos: Vec3?,
    color: Color?,
    intensity: number?,
    range: number?,
    dir: Vec3?,
    inner: number?,
    outer: number?,
    visible: boolean?,
}

export type TintOptions = {
    color: Color?,
    opacity: number?,
    emissive: Color?,
    emissive_strength: number?,
}

export type Node = {
    set: (self: Node, opts: NodeOptions) -> Node,
    pos: (self: Node, x: number, y: number, z: number) -> Node,
    rot: (self: Node, pitch: number, yaw: number, roll: number) -> Node,
    scale: (self: Node, sx: number, sy: number?, sz: number?) -> Node,
    visible: (self: Node, v: boolean) -> Node,
    look_at: (self: Node, x: number, y: number, z: number) -> Node,
    get_pos: (self: Node) -> (number, number, number),
    get_rot: (self: Node) -> (number, number, number),
    get_scale: (self: Node) -> (number, number, number),
    bounds: (self: Node) -> Bounds?,
    morphs: (self: Node) -> { string },
    materials: (self: Node) -> { string },
    -- For shared primitives use tint for per-instance color and emission.
    -- Set other material properties and shaders before cloning.
    material: ((self: Node, opts: MaterialOptions) -> Node) & ((self: Node, index: number, opts: MaterialOptions) -> Node),
    tint: (self: Node, opts_or_color: Color | TintOptions) -> Node,
    shader: (self: Node, sh: Shader?, mat_index: number?) -> Node,
    parent: (self: Node, parent_node: Node?) -> Node,
    play: (self: Node, clip_or_path: (string | number)?, opts: PlayOptions?) -> (boolean, string?),
    stop: (self: Node) -> Node,
    clips: (self: Node) -> { string },
    morph: (self: Node, name: string, weight: number) -> boolean,
    clone: (self: Node, opts: NodeOptions?) -> (Node?, string?),
    body: (self: Node, opts: boolean | BodyOptions) -> Node,
    impulse: (self: Node, x: number, y: number, z: number) -> Node,
    velocity: (self: Node, x: number, y: number, z: number) -> Node,
    get_velocity: (self: Node) -> (number?, number?, number?),
    remove: (self: Node) -> boolean,
}

export type Light = {
    set: (self: Light, opts: LightOptions) -> Light,
    pos: (self: Light, x: number, y: number, z: number) -> Light,
    color: (self: Light, col: Color) -> Light,
    intensity: (self: Light, v: number) -> Light,
    range: (self: Light, v: number) -> Light,
    visible: (self: Light, v: boolean) -> Light,
    remove: (self: Light) -> boolean,
}

export type MusicOptions = {
    loop: boolean?,
    volume: number?,
}

export type Scene = {
    bg: (self: Scene, col: Color | "transparent" | boolean) -> Scene,
    camera: (self: Scene, opts_or_vmd: CameraOptions | string, play_opts: PlayOptions?) -> (Scene?, string?),
    music: (self: Scene, path: string?, opts: MusicOptions?) -> (boolean, string?),
    fps: (self: Scene) -> number,
    pause: (self: Scene, paused: boolean) -> Scene,
    fps_limit: (self: Scene, fps: (number | boolean)?) -> Scene,
    sun: (self: Scene, opts: SunOptions) -> Scene,
    sky: (self: Scene, opts: boolean | SkyOptions) -> Scene,
    env: (self: Scene, path: string?) -> Scene,
    fog: (self: Scene, opts: boolean | FogOptions) -> Scene,
    post: (self: Scene, opts: PostOptions) -> Scene,
    shadows: (self: Scene, enabled: boolean) -> Scene,
    msaa: (self: Scene, samples: number) -> Scene,
    add: (self: Scene, path: string, opts: NodeOptions?) -> (Node?, string?),
    add_async: ((self: Scene, path: string, cb: (node: Node?, err: string?) -> ()) -> (boolean, string?))
        & ((self: Scene, path: string, opts: NodeOptions?, cb: (node: Node?, err: string?) -> ()) -> (boolean, string?)),
    instances: (self: Scene, source: Node, transforms: { NodeOptions }) -> ({ Node }?, string?),
    physics: (self: Scene, opts: boolean | PhysicsOptions) -> Scene,
    raycast: (self: Scene, origin: Vec3, dir: Vec3, max_dist: number?, mask: number?) -> RaycastHit?,
    box: (self: Scene, opts: PrimitiveOptions?) -> (Node?, string?),
    sphere: (self: Scene, opts: PrimitiveOptions?) -> (Node?, string?),
    cylinder: (self: Scene, opts: PrimitiveOptions?) -> (Node?, string?),
    plane: (self: Scene, opts: PrimitiveOptions?) -> (Node?, string?),
    group: (self: Scene, opts: NodeOptions?) -> (Node?, string?),
    mesh: (self: Scene, opts: MeshOptions) -> (Node?, string?),
    shader: (self: Scene, source_or_path: string, opts: ShaderOptions?) -> (Shader?, string?),
    post_shader: (self: Scene, source_or_path: string) -> (PostShader?, string?),
    particles: (self: Scene, opts: ParticleOptions?) -> (Particles?, string?),
    light: (self: Scene, opts: LightOptions?) -> (Light?, string?),
    step: (self: Scene, dt: number?) -> Scene,
    pick: (self: Scene, x: number, y: number, w: number, h: number) -> Node?,
    project: (self: Scene, x: number, y: number, z: number, w: number, h: number) -> (number?, number?, number?),
    destroy: (self: Scene) -> boolean,
}

export type SceneModule = {
    new: (opts: SceneOptions?) -> Scene,
}

return (nil :: any) :: SceneModule
