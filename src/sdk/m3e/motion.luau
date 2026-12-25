--!strict

local _, req = ...
local spring = req("@hati/ui/spring")

-- Material 3 Expressive and Standard spring tokens (AndroidX v41.1.19).
local motion = {}

export type SpringSpec = {
    damping: number,
    stiffness: number,
}

export type MotionScheme = {
    fast_spatial: SpringSpec,
    default_spatial: SpringSpec,
    slow_spatial: SpringSpec,
    fast_effects: SpringSpec,
    default_effects: SpringSpec,
    slow_effects: SpringSpec,
}

motion.expressive = {
    fast_spatial = { damping = 0.6, stiffness = 800.0 },
    default_spatial = { damping = 0.8, stiffness = 380.0 },
    slow_spatial = { damping = 0.8, stiffness = 200.0 },
    fast_effects = { damping = 1.0, stiffness = 3800.0 },
    default_effects = { damping = 1.0, stiffness = 1600.0 },
    slow_effects = { damping = 1.0, stiffness = 800.0 },
}

motion.standard = {
    fast_spatial = { damping = 0.9, stiffness = 1400.0 },
    default_spatial = { damping = 0.9, stiffness = 700.0 },
    slow_spatial = { damping = 0.9, stiffness = 300.0 },
    fast_effects = { damping = 1.0, stiffness = 3800.0 },
    default_effects = { damping = 1.0, stiffness = 1600.0 },
    slow_effects = { damping = 1.0, stiffness = 800.0 },
}

function motion.step(
    value: number,
    velocity: number,
    target: number,
    spec: SpringSpec,
    dt: number
): (number, number)
    return spring.step(value, velocity, target, spec.damping, spec.stiffness, dt)
end

return motion
