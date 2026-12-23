#include "pw_shim.h"

#include <errno.h>
#include <math.h>
#include <pipewire/extensions/metadata.h>
#include <pipewire/pipewire.h>
#include <spa/param/param.h>
#include <spa/param/props.h>
#include <spa/param/route.h>
#include <spa/pod/builder.h>
#include <spa/pod/iter.h>
#include <stdlib.h>
#include <string.h>

#define HATI_PW_PROXIES_MAX 256
#define HATI_PW_CHANNELS_MAX 64
#define HATI_PW_ROUTES_MAX 16

enum {
    HATI_PW_KIND_NONE = 0,
    HATI_PW_KIND_NODE = 1,
    HATI_PW_KIND_METADATA = 2,
    HATI_PW_KIND_DEVICE = 3,
};

typedef struct {
    bool valid;
    int32_t index;
    int32_t device;
    bool has_mute;
    bool muted;
    bool has_vol;
    float max_vol;
    uint32_t channel_count;
    float channel_gains[HATI_PW_CHANNELS_MAX];
} HatiPwRoute;

typedef struct {
    bool in_use;
    uint8_t kind;
    uint8_t node_kind;
    bool corked;
    uint32_t id;
    struct pw_proxy *proxy;
    struct spa_hook listener;
    struct spa_hook proxy_listener;
    HatiPw *pw;
    uint32_t channel_count;
    float channel_gains[HATI_PW_CHANNELS_MAX];
    uint32_t device_id;
    int32_t card_profile_device;
    bool has_route;
    HatiPwRoute routes[HATI_PW_ROUTES_MAX];
} HatiPwProxy;

struct HatiPw {
    HatiPwCallbacks cbs;
    void *userdata;
    struct pw_loop *loop;
    bool loop_entered;
    struct pw_context *context;
    struct pw_core *core;
    struct spa_hook core_listener;
    int core_error;
    struct pw_registry *registry;
    struct spa_hook registry_listener;
    HatiPwProxy proxies[HATI_PW_PROXIES_MAX];
};

static const char *dict_str(const struct spa_dict *dict, const char *key) {
    return dict ? spa_dict_lookup(dict, key) : NULL;
}

static bool ends_with(const char *str, const char *suffix) {
    if (!str || !suffix) return false;
    const size_t slen = strlen(str);
    const size_t suflen = strlen(suffix);
    if (slen < suflen) return false;
    return strcmp(str + slen - suflen, suffix) == 0;
}

static HatiPwProxy *alloc_proxy_slot(HatiPw *pw) {
    for (size_t i = 0; i < HATI_PW_PROXIES_MAX; i++) {
        if (!pw->proxies[i].in_use) return &pw->proxies[i];
    }
    return NULL;
}

static HatiPwProxy *find_proxy_slot(HatiPw *pw, uint32_t id, uint8_t kind) {
    for (size_t i = 0; i < HATI_PW_PROXIES_MAX; i++) {
        HatiPwProxy *slot = &pw->proxies[i];
        if (!slot->in_use || slot->id != id) continue;
        if (kind == HATI_PW_KIND_NONE || slot->kind == kind) return slot;
    }
    return NULL;
}

static HatiPwProxy *find_metadata_slot(HatiPw *pw) {
    for (size_t i = 0; i < HATI_PW_PROXIES_MAX; i++) {
        HatiPwProxy *slot = &pw->proxies[i];
        if (slot->in_use && slot->kind == HATI_PW_KIND_METADATA && slot->proxy) {
            return slot;
        }
    }
    return NULL;
}

static uint32_t dict_u32(const struct spa_dict *dict, const char *key, uint32_t fallback) {
    const char *raw = dict_str(dict, key);
    if (!raw || raw[0] == '\0') return fallback;
    char *end = NULL;
    unsigned long val = strtoul(raw, &end, 10);
    if (!end || *end != '\0') return fallback;
    return (uint32_t)val;
}

static int32_t dict_i32(const struct spa_dict *dict, const char *key, int32_t fallback) {
    const char *raw = dict_str(dict, key);
    if (!raw || raw[0] == '\0') return fallback;
    char *end = NULL;
    long val = strtol(raw, &end, 10);
    if (!end || *end != '\0') return fallback;
    return (int32_t)val;
}

static HatiPwRoute *find_device_route(HatiPwProxy *dev, int32_t route_device) {
    if (!dev || !dev->in_use || dev->kind != HATI_PW_KIND_DEVICE || route_device < 0) return NULL;
    for (size_t i = 0; i < HATI_PW_ROUTES_MAX; i++) {
        if (dev->routes[i].valid && dev->routes[i].device == route_device) {
            return &dev->routes[i];
        }
    }
    return NULL;
}

static HatiPwRoute *upsert_device_route(HatiPwProxy *dev, int32_t route_device) {
    HatiPwRoute *existing = find_device_route(dev, route_device);
    if (existing) return existing;
    for (size_t i = 0; i < HATI_PW_ROUTES_MAX; i++) {
        if (!dev->routes[i].valid) {
            memset(&dev->routes[i], 0, sizeof(dev->routes[i]));
            dev->routes[i].valid = true;
            dev->routes[i].device = route_device;
            return &dev->routes[i];
        }
    }
    return NULL;
}

static void sync_node_route_fields(HatiPwProxy *slot, const struct spa_dict *props) {
    if (!slot || !props) return;
    const uint32_t dev_id = dict_u32(props, PW_KEY_DEVICE_ID, 0);
    if (dev_id != 0) slot->device_id = dev_id;
    const int32_t card_dev = dict_i32(props, "card.profile.device", -1);
    if (card_dev >= 0) slot->card_profile_device = card_dev;
}

static void apply_route_to_node(HatiPwProxy *node, const HatiPwRoute *route) {
    if (!node || !route || !node->in_use || !node->pw) return;
    node->has_route = true;
    if (route->has_mute || route->has_vol) {
        if (node->pw->cbs.on_node_props) {
            node->pw->cbs.on_node_props(
                node->pw->userdata,
                node->id,
                route->has_mute,
                route->muted,
                route->has_vol,
                route->max_vol);
        }
    }
}

static void destroy_proxy_slot(HatiPwProxy *slot) {
    if (!slot || !slot->in_use) return;
    slot->in_use = false;
    spa_hook_remove(&slot->listener);
    spa_hook_remove(&slot->proxy_listener);
    struct pw_proxy *proxy = slot->proxy;
    memset(slot, 0, sizeof(*slot));
    slot->card_profile_device = -1;
    if (proxy) pw_proxy_destroy(proxy);
}

static void on_proxy_destroy(void *data) {
    HatiPwProxy *slot = data;
    if (!slot || !slot->in_use) return;
    slot->in_use = false;
    spa_hook_remove(&slot->listener);
    spa_hook_remove(&slot->proxy_listener);
    memset(slot, 0, sizeof(*slot));
    slot->card_profile_device = -1;
}

static const struct pw_proxy_events proxy_events = {
    PW_VERSION_PROXY_EVENTS,
    .destroy = on_proxy_destroy,
};

static void emit_node_dict(HatiPwProxy *slot, const struct spa_dict *props) {
    HatiPw *pw = slot->pw;
    if (!pw || !pw->cbs.on_node_info) return;
    const char *name = dict_str(props, PW_KEY_NODE_NAME);
    if (!name && !props) return;
    const char *app_icon = dict_str(props, PW_KEY_APP_ICON_NAME);
    if (!app_icon) app_icon = dict_str(props, PW_KEY_APP_PROCESS_BINARY);
    HatiPwNodeInfo info = {
        .id = slot->id,
        .node_kind = slot->node_kind,
        .corked = slot->corked,
        .name = name,
        .nick = dict_str(props, PW_KEY_NODE_NICK),
        .description = dict_str(props, PW_KEY_NODE_DESCRIPTION),
        .app_name = dict_str(props, PW_KEY_APP_NAME),
        .app_icon = app_icon,
        .media_name = dict_str(props, PW_KEY_MEDIA_NAME),
        .form_factor = dict_str(props, PW_KEY_DEVICE_FORM_FACTOR),
        .bus = dict_str(props, PW_KEY_DEVICE_BUS),
    };
    pw->cbs.on_node_info(pw->userdata, &info);
}

static void on_node_info(void *data, const struct pw_node_info *info) {
    HatiPwProxy *slot = data;
    if (!slot || !slot->in_use || !info) return;
    bool state_changed = false;
    if ((info->change_mask & PW_NODE_CHANGE_MASK_STATE) != 0) {
        const bool next_corked = (info->state != PW_NODE_STATE_RUNNING);
        if (next_corked != slot->corked) {
            slot->corked = next_corked;
            state_changed = true;
        }
    }
    if (((info->change_mask & PW_NODE_CHANGE_MASK_PROPS) != 0 || state_changed) && info->props) {
        sync_node_route_fields(slot, info->props);
        emit_node_dict(slot, info->props);
        if (slot->device_id != 0 && slot->card_profile_device >= 0) {
            HatiPwProxy *dev = find_proxy_slot(slot->pw, slot->device_id, HATI_PW_KIND_DEVICE);
            HatiPwRoute *route = find_device_route(dev, slot->card_profile_device);
            if (route) apply_route_to_node(slot, route);
        }
    }
}

static bool read_channel_volumes_into(
    uint32_t *channel_count,
    float *channel_gains,
    const struct spa_pod *pod,
    float *max_vol) {
    uint32_t count, size, type;
    const float *volumes = spa_pod_get_array_full(pod, &count, &size, &type);
    if (!volumes || count == 0 || size != sizeof(float) || type != SPA_TYPE_Float) return false;
    if (count > HATI_PW_CHANNELS_MAX) {
        *channel_count = count;
        return false;
    }
    float peak = 0.0f;
    for (uint32_t i = 0; i < count; i++) {
        if (!isfinite(volumes[i]) || volumes[i] < 0.0f) return false;
        if (volumes[i] > peak) peak = volumes[i];
    }

    // Keep the last nonzero balance so lowering to zero does not reset it.
    if (peak > 0.0f || count != *channel_count) {
        for (uint32_t i = 0; i < count; i++) {
            channel_gains[i] = peak > 0.0f ? volumes[i] / peak : 1.0f;
        }
    }
    *channel_count = count;
    *max_vol = peak;
    return true;
}

static void parse_props_pod(
    const struct spa_pod_object *obj,
    uint32_t *channel_count,
    float *channel_gains,
    bool *has_mute,
    bool *muted,
    bool *has_vol,
    float *max_vol) {
    const struct spa_pod_prop *prop;
    SPA_POD_OBJECT_FOREACH(obj, prop) {
        if (prop->key == SPA_PROP_mute) {
            bool m = false;
            if (spa_pod_get_bool(&prop->value, &m) == 0) {
                *has_mute = true;
                *muted = m;
            }
        } else if (prop->key == SPA_PROP_channelVolumes) {
            if (read_channel_volumes_into(channel_count, channel_gains, &prop->value, max_vol)) {
                *has_vol = true;
            }
        } else if (prop->key == SPA_PROP_volume && !*has_vol) {
            float v = 0.0f;
            if (spa_pod_get_float(&prop->value, &v) == 0) {
                *has_vol = true;
                *max_vol = v;
            }
        }
    }
}

static void on_node_param(
    void *data,
    int seq,
    uint32_t id,
    uint32_t index,
    uint32_t next,
    const struct spa_pod *param) {
    (void)seq;
    (void)index;
    (void)next;
    HatiPwProxy *slot = data;
    if (!slot || !slot->in_use || !slot->pw->cbs.on_node_props) return;
    if (id != SPA_PARAM_Props || !param || !spa_pod_is_object(param)) return;
    // Hardware ALSA nodes report authoritative volume and mute on the device Route param.
    if (slot->has_route) return;

    const struct spa_pod_object *obj = (const struct spa_pod_object *)param;
    bool has_mute = false;
    bool muted = false;
    bool has_vol = false;
    float max_vol = 0.0f;
    parse_props_pod(
        obj,
        &slot->channel_count,
        slot->channel_gains,
        &has_mute,
        &muted,
        &has_vol,
        &max_vol);

    if (has_mute || has_vol) {
        slot->pw->cbs.on_node_props(
            slot->pw->userdata,
            slot->id,
            has_mute,
            muted,
            has_vol,
            max_vol);
    }
}

static const struct pw_node_events node_events = {
    PW_VERSION_NODE_EVENTS,
    .info = on_node_info,
    .param = on_node_param,
};

static void on_device_param(
    void *data,
    int seq,
    uint32_t id,
    uint32_t index,
    uint32_t next,
    const struct spa_pod *param) {
    (void)seq;
    (void)index;
    (void)next;
    HatiPwProxy *dev = data;
    if (!dev || !dev->in_use || dev->kind != HATI_PW_KIND_DEVICE) return;
    if (id != SPA_PARAM_Route || !param || !spa_pod_is_object(param)) return;

    const struct spa_pod_object *obj = (const struct spa_pod_object *)param;
    int32_t route_index = -1;
    int32_t route_device = -1;
    const struct spa_pod *props_pod = NULL;

    const struct spa_pod_prop *prop;
    SPA_POD_OBJECT_FOREACH(obj, prop) {
        if (prop->key == SPA_PARAM_ROUTE_index) {
            (void)spa_pod_get_int(&prop->value, &route_index);
        } else if (prop->key == SPA_PARAM_ROUTE_device) {
            (void)spa_pod_get_int(&prop->value, &route_device);
        } else if (prop->key == SPA_PARAM_ROUTE_props && spa_pod_is_object(&prop->value)) {
            props_pod = &prop->value;
        }
    }
    if (route_index < 0 || route_device < 0 || !props_pod) return;

    HatiPwRoute *route = upsert_device_route(dev, route_device);
    if (!route) return;
    route->index = route_index;
    route->device = route_device;

    bool has_mute = false;
    bool muted = false;
    bool has_vol = false;
    float max_vol = 0.0f;
    parse_props_pod(
        (const struct spa_pod_object *)props_pod,
        &route->channel_count,
        route->channel_gains,
        &has_mute,
        &muted,
        &has_vol,
        &max_vol);
    if (has_mute) {
        route->has_mute = true;
        route->muted = muted;
    }
    if (has_vol) {
        route->has_vol = true;
        route->max_vol = max_vol;
    }

    HatiPw *pw = dev->pw;
    for (size_t i = 0; i < HATI_PW_PROXIES_MAX; i++) {
        HatiPwProxy *node = &pw->proxies[i];
        if (!node->in_use || node->kind != HATI_PW_KIND_NODE) continue;
        if (node->device_id == dev->id && node->card_profile_device == route_device) {
            apply_route_to_node(node, route);
        }
    }
}

static const struct pw_device_events device_events = {
    PW_VERSION_DEVICE_EVENTS,
    .param = on_device_param,
};

static int on_metadata_property(
    void *data,
    uint32_t subject,
    const char *key,
    const char *type,
    const char *value) {
    (void)type;
    HatiPwProxy *slot = data;
    if (!slot || !slot->in_use || subject != PW_ID_CORE) return 0;
    if (slot->pw->cbs.on_metadata_prop) {
        slot->pw->cbs.on_metadata_prop(slot->pw->userdata, key, value);
    }
    return 0;
}

static const struct pw_metadata_events metadata_events = {
    PW_VERSION_METADATA_EVENTS,
    .property = on_metadata_property,
};

static uint8_t classify_node(const struct spa_dict *props) {
    const char *media_class = dict_str(props, PW_KEY_MEDIA_CLASS);
    if (!media_class) return 0;
    const char *device_class = dict_str(props, PW_KEY_DEVICE_CLASS);
    if (device_class && strcmp(device_class, "monitor") == 0) return 0;

    if (strcmp(media_class, "Audio/Sink") == 0 || strcmp(media_class, "Audio/Duplex") == 0) {
        return HATI_PW_NODE_SINK;
    }
    if (strcmp(media_class, "Audio/Source") == 0 ||
        strcmp(media_class, "Audio/Source/Virtual") == 0) {
        const char *name = dict_str(props, PW_KEY_NODE_NAME);
        if (ends_with(name, ".monitor")) return 0;
        return HATI_PW_NODE_SOURCE;
    }
    if (strcmp(media_class, "Stream/Output/Audio") == 0) {
        return HATI_PW_NODE_APP;
    }
    return 0;
}

static void on_registry_global(
    void *data,
    uint32_t id,
    uint32_t permissions,
    const char *type,
    uint32_t version,
    const struct spa_dict *props) {
    (void)permissions;
    (void)version;
    HatiPw *pw = data;
    if (!pw || !type) return;

    if (strcmp(type, PW_TYPE_INTERFACE_Node) == 0) {
        const uint8_t node_kind = classify_node(props);
        if (node_kind == 0) return;
        HatiPwProxy *slot = alloc_proxy_slot(pw);
        if (!slot) return;
        struct pw_proxy *proxy = pw_registry_bind(pw->registry, id, type, PW_VERSION_NODE, 0);
        if (!proxy) return;
        memset(slot, 0, sizeof(*slot));
        slot->in_use = true;
        slot->kind = HATI_PW_KIND_NODE;
        slot->node_kind = node_kind;
        slot->id = id;
        slot->proxy = proxy;
        slot->pw = pw;
        slot->card_profile_device = -1;
        sync_node_route_fields(slot, props);
        pw_proxy_add_listener(proxy, &slot->proxy_listener, &proxy_events, slot);
        pw_node_add_listener((struct pw_node *)proxy, &slot->listener, &node_events, slot);
        emit_node_dict(slot, props);
        if (slot->device_id != 0 && slot->card_profile_device >= 0) {
            HatiPwProxy *dev = find_proxy_slot(pw, slot->device_id, HATI_PW_KIND_DEVICE);
            HatiPwRoute *route = find_device_route(dev, slot->card_profile_device);
            if (route) apply_route_to_node(slot, route);
        }
        uint32_t param_id = SPA_PARAM_Props;
        pw_node_subscribe_params((struct pw_node *)proxy, &param_id, 1);
        pw_node_enum_params((struct pw_node *)proxy, 0, SPA_PARAM_Props, 0, UINT32_MAX, NULL);
    } else if (strcmp(type, PW_TYPE_INTERFACE_Device) == 0) {
        const char *media_class = dict_str(props, PW_KEY_MEDIA_CLASS);
        if (!media_class || strcmp(media_class, "Audio/Device") != 0) return;
        HatiPwProxy *slot = alloc_proxy_slot(pw);
        if (!slot) return;
        struct pw_proxy *proxy = pw_registry_bind(pw->registry, id, type, PW_VERSION_DEVICE, 0);
        if (!proxy) return;
        memset(slot, 0, sizeof(*slot));
        slot->in_use = true;
        slot->kind = HATI_PW_KIND_DEVICE;
        slot->id = id;
        slot->proxy = proxy;
        slot->pw = pw;
        slot->card_profile_device = -1;
        pw_proxy_add_listener(proxy, &slot->proxy_listener, &proxy_events, slot);
        pw_device_add_listener((struct pw_device *)proxy, &slot->listener, &device_events, slot);
        uint32_t param_id = SPA_PARAM_Route;
        pw_device_subscribe_params((struct pw_device *)proxy, &param_id, 1);
        pw_device_enum_params((struct pw_device *)proxy, 0, SPA_PARAM_Route, 0, UINT32_MAX, NULL);
    } else if (strcmp(type, PW_TYPE_INTERFACE_Metadata) == 0) {
        const char *meta_name = dict_str(props, PW_KEY_METADATA_NAME);
        if (!meta_name || strcmp(meta_name, "default") != 0) return;
        HatiPwProxy *slot = alloc_proxy_slot(pw);
        if (!slot) return;
        struct pw_proxy *proxy = pw_registry_bind(
            pw->registry,
            id,
            type,
            PW_VERSION_METADATA,
            0);
        if (!proxy) return;
        slot->in_use = true;
        slot->kind = HATI_PW_KIND_METADATA;
        slot->node_kind = 0;
        slot->corked = false;
        slot->id = id;
        slot->proxy = proxy;
        slot->pw = pw;
        pw_proxy_add_listener(proxy, &slot->proxy_listener, &proxy_events, slot);
        pw_metadata_add_listener(
            (struct pw_metadata *)proxy,
            &slot->listener,
            &metadata_events,
            slot);
    }
}

static void on_registry_global_remove(void *data, uint32_t id) {
    HatiPw *pw = data;
    if (!pw) return;
    HatiPwProxy *slot = find_proxy_slot(pw, id, HATI_PW_KIND_NONE);
    if (slot) destroy_proxy_slot(slot);
    if (pw->cbs.on_global_remove) pw->cbs.on_global_remove(pw->userdata, id);
}

static const struct pw_registry_events registry_events = {
    PW_VERSION_REGISTRY_EVENTS,
    .global = on_registry_global,
    .global_remove = on_registry_global_remove,
};

static void on_core_error(void *data, uint32_t id, int seq, int result, const char *message) {
    (void)seq;
    (void)message;
    HatiPw *pw = data;
    if (id == PW_ID_CORE && result == -EPIPE) pw->core_error = result;
}

static const struct pw_core_events core_events = {
    PW_VERSION_CORE_EVENTS,
    .error = on_core_error,
};

HatiPw *hati_pw_create(const HatiPwCallbacks *cbs, void *userdata) {
    if (!cbs) return NULL;
    static bool pw_inited = false;
    if (!pw_inited) {
        pw_init(NULL, NULL);
        pw_inited = true;
    }

    HatiPw *pw = calloc(1, sizeof(HatiPw));
    if (!pw) return NULL;
    pw->cbs = *cbs;
    pw->userdata = userdata;

    pw->loop = pw_loop_new(NULL);
    if (!pw->loop) goto fail;
    pw_loop_enter(pw->loop);
    pw->loop_entered = true;

    pw->context = pw_context_new(pw->loop, NULL, 0);
    if (!pw->context) goto fail;

    pw->core = pw_context_connect(pw->context, NULL, 0);
    if (!pw->core) goto fail;
    pw_core_add_listener(pw->core, &pw->core_listener, &core_events, pw);

    pw->registry = pw_core_get_registry(pw->core, PW_VERSION_REGISTRY, 0);
    if (!pw->registry) goto fail;

    pw_registry_add_listener(pw->registry, &pw->registry_listener, &registry_events, pw);
    pw_loop_iterate(pw->loop, 0);
    return pw;

fail:
    hati_pw_destroy(pw);
    return NULL;
}

void hati_pw_destroy(HatiPw *pw) {
    if (!pw) return;
    for (size_t i = 0; i < HATI_PW_PROXIES_MAX; i++) {
        destroy_proxy_slot(&pw->proxies[i]);
    }
    if (pw->registry) {
        spa_hook_remove(&pw->registry_listener);
        pw_proxy_destroy((struct pw_proxy *)pw->registry);
        pw->registry = NULL;
    }
    if (pw->core) {
        spa_hook_remove(&pw->core_listener);
        pw_core_disconnect(pw->core);
        pw->core = NULL;
    }
    if (pw->context) {
        pw_context_destroy(pw->context);
        pw->context = NULL;
    }
    if (pw->loop) {
        if (pw->loop_entered) {
            pw_loop_leave(pw->loop);
            pw->loop_entered = false;
        }
        pw_loop_destroy(pw->loop);
        pw->loop = NULL;
    }
    free(pw);
}

int hati_pw_get_fd(HatiPw *pw) {
    if (!pw || !pw->loop) return -1;
    return pw_loop_get_fd(pw->loop);
}

int hati_pw_iterate(HatiPw *pw) {
    if (!pw || !pw->loop) return -EINVAL;
    const int result = pw_loop_iterate(pw->loop, 0);
    return pw->core_error ? pw->core_error : result;
}

int hati_pw_set_node_mute(HatiPw *pw, uint32_t node_id, bool muted) {
    if (!pw) return -EINVAL;
    HatiPwProxy *slot = find_proxy_slot(pw, node_id, HATI_PW_KIND_NODE);
    if (!slot || !slot->proxy) return -ENOENT;

    if (slot->device_id != 0 && slot->card_profile_device >= 0) {
        HatiPwProxy *dev = find_proxy_slot(pw, slot->device_id, HATI_PW_KIND_DEVICE);
        HatiPwRoute *route = find_device_route(dev, slot->card_profile_device);
        if (dev && dev->proxy && route) {
            uint8_t buf[512];
            struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof(buf));
            struct spa_pod_frame f_route;
            struct spa_pod_frame f_props;
            spa_pod_builder_push_object(&b, &f_route, SPA_TYPE_OBJECT_ParamRoute, SPA_PARAM_Route);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_index, 0);
            spa_pod_builder_int(&b, route->index);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_device, 0);
            spa_pod_builder_int(&b, route->device);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_props, 0);
            spa_pod_builder_push_object(&b, &f_props, SPA_TYPE_OBJECT_Props, SPA_PARAM_Props);
            spa_pod_builder_prop(&b, SPA_PROP_mute, 0);
            spa_pod_builder_bool(&b, muted);
            spa_pod_builder_pop(&b, &f_props);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_save, 0);
            spa_pod_builder_bool(&b, true);
            struct spa_pod *pod = spa_pod_builder_pop(&b, &f_route);
            if (!pod) return -ENOMEM;
            return pw_device_set_param((struct pw_device *)dev->proxy, SPA_PARAM_Route, 0, pod);
        }
    }

    uint8_t buf[256];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof(buf));
    struct spa_pod_frame f;
    spa_pod_builder_push_object(&b, &f, SPA_TYPE_OBJECT_Props, SPA_PARAM_Props);
    spa_pod_builder_prop(&b, SPA_PROP_mute, 0);
    spa_pod_builder_bool(&b, muted);
    struct spa_pod *pod = spa_pod_builder_pop(&b, &f);
    if (!pod) return -ENOMEM;

    return pw_node_set_param((struct pw_node *)slot->proxy, SPA_PARAM_Props, 0, pod);
}

int hati_pw_set_node_volume(HatiPw *pw, uint32_t node_id, float linear_volume) {
    if (!pw || !isfinite(linear_volume) || linear_volume < 0.0f) return -EINVAL;
    HatiPwProxy *slot = find_proxy_slot(pw, node_id, HATI_PW_KIND_NODE);
    if (!slot || !slot->proxy) return -ENOENT;

    if (slot->device_id != 0 && slot->card_profile_device >= 0) {
        HatiPwProxy *dev = find_proxy_slot(pw, slot->device_id, HATI_PW_KIND_DEVICE);
        HatiPwRoute *route = find_device_route(dev, slot->card_profile_device);
        if (dev && dev->proxy && route) {
            uint32_t count = route->channel_count;
            if (count > HATI_PW_CHANNELS_MAX) return -ENOTSUP;
            uint8_t buf[768];
            struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof(buf));
            struct spa_pod_frame f_route;
            struct spa_pod_frame f_props;
            spa_pod_builder_push_object(&b, &f_route, SPA_TYPE_OBJECT_ParamRoute, SPA_PARAM_Route);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_index, 0);
            spa_pod_builder_int(&b, route->index);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_device, 0);
            spa_pod_builder_int(&b, route->device);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_props, 0);
            spa_pod_builder_push_object(&b, &f_props, SPA_TYPE_OBJECT_Props, SPA_PARAM_Props);
            if (count == 0) {
                spa_pod_builder_prop(&b, SPA_PROP_volume, 0);
                spa_pod_builder_float(&b, linear_volume);
            } else {
                float volumes[HATI_PW_CHANNELS_MAX];
                for (uint32_t i = 0; i < count; i++) {
                    volumes[i] = route->channel_gains[i] * linear_volume;
                }
                spa_pod_builder_prop(&b, SPA_PROP_channelVolumes, 0);
                spa_pod_builder_array(&b, sizeof(float), SPA_TYPE_Float, count, volumes);
            }
            spa_pod_builder_pop(&b, &f_props);
            spa_pod_builder_prop(&b, SPA_PARAM_ROUTE_save, 0);
            spa_pod_builder_bool(&b, true);
            struct spa_pod *pod = spa_pod_builder_pop(&b, &f_route);
            if (!pod) return -ENOMEM;
            return pw_device_set_param((struct pw_device *)dev->proxy, SPA_PARAM_Route, 0, pod);
        }
    }

    uint32_t count = slot->channel_count;
    if (count > HATI_PW_CHANNELS_MAX) return -ENOTSUP;

    uint8_t buf[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(buf, sizeof(buf));
    struct spa_pod_frame f;
    spa_pod_builder_push_object(&b, &f, SPA_TYPE_OBJECT_Props, SPA_PARAM_Props);
    if (count == 0) {
        spa_pod_builder_prop(&b, SPA_PROP_volume, 0);
        spa_pod_builder_float(&b, linear_volume);
    } else {
        float volumes[HATI_PW_CHANNELS_MAX];
        for (uint32_t i = 0; i < count; i++) volumes[i] = slot->channel_gains[i] * linear_volume;
        spa_pod_builder_prop(&b, SPA_PROP_channelVolumes, 0);
        spa_pod_builder_array(&b, sizeof(float), SPA_TYPE_Float, count, volumes);
    }
    struct spa_pod *pod = spa_pod_builder_pop(&b, &f);
    if (!pod) return -ENOMEM;

    return pw_node_set_param((struct pw_node *)slot->proxy, SPA_PARAM_Props, 0, pod);
}

int hati_pw_set_default_node(HatiPw *pw, bool is_sink, const char *name) {
    if (!pw || !name || name[0] == '\0') return -EINVAL;
    HatiPwProxy *slot = find_metadata_slot(pw);
    if (!slot || !slot->proxy) return -ENOENT;

    char json[512];
    const char *prefix = "{\"name\":\"";
    const size_t prefix_len = strlen(prefix);
    size_t pos = prefix_len;
    memcpy(json, prefix, prefix_len);
    for (const char *p = name; *p != '\0'; p++) {
        if (*p == '"' || *p == '\\') {
            if (pos + 2 >= sizeof(json) - 3) return -ENAMETOOLONG;
            json[pos++] = '\\';
            json[pos++] = *p;
        } else {
            if (pos + 1 >= sizeof(json) - 3) return -ENAMETOOLONG;
            json[pos++] = *p;
        }
    }
    json[pos++] = '"';
    json[pos++] = '}';
    json[pos] = '\0';

    const char *key = is_sink
        ? "default.configured.audio.sink"
        : "default.configured.audio.source";
    return pw_metadata_set_property(
        (struct pw_metadata *)slot->proxy,
        PW_ID_CORE,
        key,
        "Spa:String:JSON",
        json);
}
