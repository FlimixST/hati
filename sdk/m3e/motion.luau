--!strict

-- Material 3 Expressive and Standard spring tokens (AndroidX compose.material3 v41.1.19).

local motion = {}

export type SpringSpec = {
    damping: number?,
    stiffness: number?,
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
} :: MotionScheme

motion.standard = {
    fast_spatial = { damping = 0.9, stiffness = 1400.0 },
    default_spatial = { damping = 0.9, stiffness = 700.0 },
    slow_spatial = { damping = 0.9, stiffness = 300.0 },
    fast_effects = { damping = 1.0, stiffness = 3800.0 },
    default_effects = { damping = 1.0, stiffness = 1600.0 },
    slow_effects = { damping = 1.0, stiffness = 800.0 },
} :: MotionScheme

-- Analytical damped harmonic oscillator matching AndroidX SpringSimulation.kt.
function motion.step(
    value: number,
    velocity: number,
    target: number,
    spec: SpringSpec,
    dt: number
): (number, number)
    local damping = spec.damping or 0.85
    local stiffness = spec.stiffness or 260.0
    local natural_freq = math.sqrt(stiffness)
    local displacement = value - target
    local r = -damping * natural_freq
    local next_disp: number
    local next_vel: number

    if damping > 1.0 then
        local s = natural_freq * math.sqrt(damping * damping - 1.0)
        local gamma_plus = r + s
        local gamma_minus = r - s
        local coeff_b = (gamma_minus * displacement - velocity) / (gamma_minus - gamma_plus)
        local coeff_a = displacement - coeff_b
        local exp_m = math.exp(gamma_minus * dt)
        local exp_p = math.exp(gamma_plus * dt)
        next_disp = coeff_a * exp_m + coeff_b * exp_p
        next_vel = coeff_a * gamma_minus * exp_m + coeff_b * gamma_plus * exp_p
    elseif damping == 1.0 then
        local coeff_a = displacement
        local coeff_b = velocity + natural_freq * displacement
        local exp_t = math.exp(-natural_freq * dt)
        next_disp = (coeff_a + coeff_b * dt) * exp_t
        next_vel = next_disp * (-natural_freq) + coeff_b * exp_t
    else
        local damped_freq = natural_freq * math.sqrt(1.0 - damping * damping)
        local cos_coeff = displacement
        local sin_coeff = (1.0 / damped_freq) * ((-r * displacement) + velocity)
        local df_dt = damped_freq * dt
        local exp_r = math.exp(r * dt)
        local cos_t = math.cos(df_dt)
        local sin_t = math.sin(df_dt)
        next_disp = exp_r * (cos_coeff * cos_t + sin_coeff * sin_t)
        next_vel = next_disp * r + exp_r * (-damped_freq * cos_coeff * sin_t + damped_freq * sin_coeff * cos_t)
    end

    return next_disp + target, next_vel
end

return motion
