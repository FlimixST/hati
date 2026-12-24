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
}

export type SceneOptions = {
    bg: (Color | "transparent" | boolean)?,
    camera: CameraOptions?,
    sun: SunOptions?,
    sky: (boolean | SkyOptions)?,
    env: string?,
    post: PostOptions?,
    shadows: boolean?,
    msaa: number?,
}

export type NodeOptions = {
    pos: Vec3?,
    rot: Vec3?,
    scale: (number | Vec3)?,
    visible: boolean?,
    parent: (Node | boolean)?,
    physics: boolean?,
    color: Color?,
    emissive: Color?,
    emissive_strength: number?,
    roughness: number?,
    metallic: number?,
}

export type PrimitiveOptions = NodeOptions & {
    size: (number | { number })?,
    radius: number?,
    color: Color?,
    texture: string?,
    emissive: Color?,
    emissive_strength: number?,
    roughness: number?,
    metallic: number?,
    unlit: boolean?,
    transparent: boolean?,
    cast_shadow: boolean?,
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

export type Node = {
    set: (self: Node, opts: NodeOptions) -> Node,
    pos: (self: Node, x: number, y: number, z: number) -> Node,
    rot: (self: Node, pitch: number, yaw: number, roll: number) -> Node,
    scale: (self: Node, sx: number, sy: number?, sz: number?) -> Node,
    visible: (self: Node, v: boolean) -> Node,
    parent: (self: Node, parent_node: Node?) -> Node,
    play: (self: Node, clip_or_path: (string | number)?, opts: PlayOptions?) -> (boolean, string?),
    stop: (self: Node) -> Node,
    clips: (self: Node) -> { string },
    morph: (self: Node, name: string, weight: number) -> boolean,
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
    sun: (self: Scene, opts: SunOptions) -> Scene,
    sky: (self: Scene, opts: boolean | SkyOptions) -> Scene,
    env: (self: Scene, path: string?) -> Scene,
    post: (self: Scene, opts: PostOptions) -> Scene,
    shadows: (self: Scene, enabled: boolean) -> Scene,
    msaa: (self: Scene, samples: number) -> Scene,
    add: (self: Scene, path: string, opts: NodeOptions?) -> (Node?, string?),
    box: (self: Scene, opts: PrimitiveOptions?) -> (Node?, string?),
    sphere: (self: Scene, opts: PrimitiveOptions?) -> (Node?, string?),
    plane: (self: Scene, opts: PrimitiveOptions?) -> (Node?, string?),
    light: (self: Scene, opts: LightOptions?) -> (Light?, string?),
    step: (self: Scene, dt: number?) -> Scene,
    pick: (self: Scene, x: number, y: number, w: number, h: number) -> Node?,
    destroy: (self: Scene) -> boolean,
}

export type SceneModule = {
    new: (opts: SceneOptions?) -> Scene,
}

return (nil :: any) :: SceneModule
