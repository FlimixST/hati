--!strict

local state = require("./state")

export type NotificationAction = {
    key: string,
    label: string,
}

export type Notification = {
    id: number,
    app_name: string,
    icon: string?,
    summary: string,
    body: string?,
    urgency: number,
    actions: { NotificationAction },
    timestamp: number,
    timeout_ms: number,
}

export type Notifications = {
    list: state.ReadonlySignal<{ Notification }>,
    history: state.ReadonlySignal<{ Notification }>,
    dnd: state.ReadonlySignal<boolean>,
    available: state.ReadonlySignal<boolean>,
    start: () -> (boolean, string?),
    dismiss: (id: number) -> (),
    dismiss_all: () -> (),
    invoke: (id: number, action_key: string) -> (),
    set_dnd: (enabled: boolean) -> (),
    remove_history: (id: number) -> (),
    clear_history: () -> (),
}

return {} :: Notifications
