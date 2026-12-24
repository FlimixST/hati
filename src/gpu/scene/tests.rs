use glam::Vec3;

use super::*;
use crate::runtime::test_runtime;

#[test]
fn luau_scene_api_configures_world_lights_viewport_and_window_backdrop() {
    let mut rt = test_runtime();
    rt.load_and_run_buffer(
        r##"
        local ui = require("@hati/ui")
        local scene = require("@hati/scene")
        local s = scene.new()
        local light = assert(s:light({ kind = "point" }))
        assert(light:remove())

        local missing, merr = s:add("nonexistent.glb")
        assert(missing == nil and type(merr) == "string")

        local g, gerr = s:group({ pos = { 1, 2, 3 }, rot = { 10, 20, 30 }, scale = { 2, 3, 4 } })
        assert(g ~= nil and gerr == nil)
        local gx, gy, gz = g:get_pos()
        assert(gx == 1 and gy == 2 and gz == 3)
        g:pos(4, 5, 6):rot(0, 90, 0):scale(2):visible(false)
        gx, gy, gz = g:get_pos()
        assert(gx == 4 and gy == 5 and gz == 6)
        local rp, ry, rr = g:get_rot()
        assert(rp == 0 and ry == 90 and rr == 0)
        local sx, sy, sz = g:get_scale()
        assert(sx == 2 and sy == 2 and sz == 2)
        g:look_at(4, 5, 16)
        local lp, ly, lr = g:get_rot()
        assert(math.abs(lp) < 0.01 and math.abs(ly) < 0.01 and lr == 0)
        assert(#g:materials() == 0 and #g:morphs() == 0)

        s:camera({ pos = { 0, 0, 5 }, target = { 0, 0, 0 }, fov = 60 })
        local px, py, pz = s:project(0, 0, 0, 200, 100)
        assert(px ~= nil and math.abs(px - 100) < 0.5 and math.abs(py - 50) < 0.5 and pz ~= nil)
        local bx = s:project(0, 0, 10, 200, 100)
        assert(bx == nil)

        local p, perr = s:particles({ capacity = 64, additive = true, rate = 60, shape = "star", color_start = "#ffaa00ff", color_end = "#ff000000" })
        assert(p ~= nil and perr == nil)
        p:burst(10, { pos = { 0, 1, 0 }, life_min = 0.5, life_max = 0.5 })
        assert(p:count() == 10)
        s:step(0.05)
        assert(p:count() > 10)
        p:clear()
        assert(p:count() == 0)
        assert(p:remove() == true)

        local bad_sh, sh_err = s:shader("nonexistent_shader.wgsl")
        assert(bad_sh == nil and type(sh_err) == "string")

        local bad_post, post_err = s:post_shader("nonexistent_post.wgsl")
        assert(bad_post == nil and type(post_err) == "string")

        local bad_mesh, mesh_err = s:mesh({ positions = { 0, 0, 0, 1, 0, 0, 0, 1, 0 }, indices = { 0, 1, 9 } })
        assert(bad_mesh == nil and type(mesh_err) == "string")

        local cloned, cerr = g:clone({ pos = { 2, 3, 4 }, scale = 3, color = "#ff3366", emissive = "#00ff88", emissive_strength = 2.0 })
        assert(cloned ~= nil and cerr == nil)
        cloned:tint("#33aaff"):tint({ color = "#ffaa00", opacity = 0.75, emissive = "#ffaa00", emissive_strength = 1.5 })
        local cx, cy, cz = cloned:get_pos()
        assert(cx == 2 and cy == 3 and cz == 4)
        local batch, berr = s:instances(g, {
            { pos = { 1, 0, 0 }, color = "#ff0000" },
            { pos = { 2, 0, 0 }, scale = 0.5, color = "#00ff00", emissive = "#00ff00", emissive_strength = 3.0 },
        })
        assert(batch ~= nil and berr == nil and #batch == 2)
        assert(cloned:remove() == true)
        assert(batch[1]:remove() == true and batch[2]:remove() == true)

        s:physics({ gravity = { 0, -9.81, 0 } })
        local floor_g = s:group({ pos = { 0, -0.5, 0 } })
        floor_g:body({ motion = "static", shape = "box", size = { 20, 1, 20 } })
        local ball_g = s:group({ pos = { 0, 3, 0 } })
        ball_g:body({ motion = "dynamic", shape = "sphere", radius = 0.5, restitution = 0.1 })
        for _ = 1, 90 do
            s:step(1 / 60)
        end
        local _, by, _ = ball_g:get_pos()
        assert(by < 1.5 and by > 0.3)
        ball_g:velocity(1, 2, 3)
        local vx, vy, vz = ball_g:get_velocity()
        assert(vx ~= nil and math.abs(vx - 1) < 0.01 and math.abs(vy - 2) < 0.01 and math.abs(vz - 3) < 0.01)
        ball_g:impulse(0, 1, 0)
        local hit = s:raycast({ 0, 5, 0 }, { 0, -1, 0 }, 10)
        assert(hit ~= nil and hit.node == ball_g and hit.distance > 0)
        ball_g:body(false)
        assert(ball_g:get_velocity() == nil)
        assert(ball_g:remove() == true and floor_g:remove() == true)

        local bad_ext_ok, bad_ext_err = s:add_async("model.obj", function() end)
        assert(bad_ext_ok == false and type(bad_ext_err) == "string")

        assert(g:remove() == true)

        local win = ui.window({
            width = 400,
            height = 300,
            scene = s,
        }, function()
            return ui.viewport(s, { width = 200, height = 150, radius = 12 })
        end)
        assert(win ~= nil)

        win:scene(nil)
        win:delete()
        assert(s:destroy() == true)
        "##,
        "@test_scene",
    )
    .expect("luau scene script");
}

#[test]
fn async_load_reports_missing_model_through_pump() {
    let mut rt = test_runtime();
    let result = rt
        .load_and_run_buffer(
            r#"
        local s = require("@hati/scene").new()
        local result = {}
        assert(s:add_async("nonexistent_async_model.glb", function(node, err)
            result.failed = node == nil and type(err) == "string"
        end))
        return result
    "#,
            "@test_scene_async",
        )
        .unwrap();
    let result = result.as_table().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !result.contains_key("failed").unwrap() {
        assert!(
            std::time::Instant::now() < deadline,
            "missing load callback"
        );
        rt.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(result.get::<bool>("failed").unwrap());
}

#[test]
fn ray_sphere_hit_returns_nearest_positive_distance() {
    let hit = camera::ray_sphere_hit(Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z, Vec3::ZERO, 1.0);
    assert!(hit.is_some());
    assert!((hit.unwrap() - 4.0).abs() < 1e-4);

    let miss = camera::ray_sphere_hit(Vec3::new(3.0, 0.0, 5.0), Vec3::NEG_Z, Vec3::ZERO, 1.0);
    assert!(miss.is_none());
}

#[test]
fn step_schedule_holds_60fps_on_100hz_and_144hz_vblanks() {
    for refresh_hz in [100.0_f64, 144.0_f64, 165.0_f64] {
        let mut next_s = 0.0_f64;
        let mut steps = 0_u32;
        let ticks = (refresh_hz * 2.0) as u32;
        for i in 1..=ticks {
            let now_s = f64::from(i) / refresh_hz;
            if step_due(next_s, now_s) {
                advance_step_schedule(&mut next_s, now_s, 1.0 / 60.0);
                steps += 1;
            }
        }
        let avg_fps = f64::from(steps) / 2.0;
        assert!(
            (avg_fps - 60.0).abs() <= 1.0,
            "refresh={refresh_hz} avg_fps={avg_fps}"
        );
    }
}

#[test]
fn static_backdrop_sleeps_and_shared_outputs_catch_up() {
    let rt = test_runtime();
    let mut mgr = rt.scenes.borrow_mut();
    let mut scene = SceneInstance::new();
    scene.last_render_frame = 5;
    scene.backdrop_last_rev = scene.revision;
    scene.last_auto_step_s = 1.0;
    scene.next_auto_step_s = 1.0 + 1.0 / 60.0;
    scene.fps_limit = Some(60.0);
    mgr.scenes.insert(1, scene);

    assert_eq!(mgr.backdrop_deadline(1, 5, false), None);
    assert_eq!(mgr.backdrop_deadline(1, 4, false), Some(0.0));
    assert_eq!(mgr.backdrop_deadline(1, 5, true), Some(1.0 + 1.0 / 60.0));
    assert_eq!(mgr.frame_time(1, 1.007), 1.0);
    assert_eq!(mgr.frame_time(1, 1.017), 1.017);
    mgr.scenes.get_mut(&1).unwrap().bump();
    assert!(mgr.backdrop_deadline(1, 5, false).is_some());
}

#[test]
fn cache_retains_pinned_models_and_rejects_stale_keys() {
    let mut gpu = SceneGpu::new();
    let entry = |i| CachedStaticModel {
        key: ModelKey {
            path: PathBuf::from("sample.glb"),
            modified: std::time::UNIX_EPOCH,
            len: i,
        },
        model_id: ModelId::INVALID,
        bounds: Bounds {
            min: [0.0; 3],
            max: [1.0; 3],
        },
        materials: vec![],
    };
    let mut pins: Vec<_> = (0..MAX_STATIC_MODELS as u64)
        .map(|i| gpu.cache_model(entry(i)).unwrap())
        .collect();
    assert!(gpu.cache_model(entry(100)).is_none());
    let mut stale = pins[0].key.clone();
    stale.modified += std::time::Duration::from_secs(1);
    assert!(gpu.cached_model(&stale).is_none());
    let released = pins.pop().unwrap().key.clone();
    assert!(gpu.cache_model(entry(100)).is_some());
    assert!(gpu.cached_model(&released).is_none());
    assert!(gpu.cached_model(&pins[0].key).is_some());
    assert_eq!(gpu.static_models.len(), MAX_STATIC_MODELS);
}
