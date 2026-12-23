#ifndef HATI_PW_SHIM_H
#define HATI_PW_SHIM_H

#include <stdbool.h>
#include <stdint.h>

typedef struct HatiPw HatiPw;

enum {
    HATI_PW_NODE_SINK = 1,
    HATI_PW_NODE_SOURCE = 2,
    HATI_PW_NODE_APP = 3,
};

typedef struct {
    uint32_t id;
    uint8_t node_kind;
    bool corked;
    const char *name;
    const char *nick;
    const char *description;
    const char *app_name;
    const char *app_icon;
    const char *media_name;
    const char *form_factor;
    const char *bus;
} HatiPwNodeInfo;

typedef struct {
    void (*on_node_info)(void *userdata, const HatiPwNodeInfo *info);
    void (*on_node_props)(
        void *userdata,
        uint32_t id,
        bool has_mute,
        bool muted,
        bool has_vol,
        float max_linear_vol);
    void (*on_metadata_prop)(void *userdata, const char *key, const char *value);
    void (*on_global_remove)(void *userdata, uint32_t id);
} HatiPwCallbacks;

HatiPw *hati_pw_create(const HatiPwCallbacks *cbs, void *userdata);
void hati_pw_destroy(HatiPw *pw);
int hati_pw_get_fd(HatiPw *pw);
int hati_pw_iterate(HatiPw *pw);
int hati_pw_set_node_mute(HatiPw *pw, uint32_t node_id, bool muted);
int hati_pw_set_node_volume(HatiPw *pw, uint32_t node_id, float linear_volume);
int hati_pw_set_default_node(HatiPw *pw, bool is_sink, const char *name);

#endif
