--!strict

local state = require("./state")

export type NotificationAction = {
    key: string,
    label: string,
}

export type Notification = {
    id: number,
    app_name: string,
    app_icon: string,
    summary: string,
    body: string,
    urgency: number,
    actions: { NotificationAction },
    timestamp: number,
    timeout_ms: number,
}

export type Notifications = {
    list: state.ReadonlySignal<{ Notification }>,
    history: state.ReadonlySignal<{ Notification }>,
    dnd: state.ReadonlySignal<boolean>,
    start: () -> boolean,
    dismiss: (id: number) -> (),
    dismiss_all: () -> (),
    invoke: (id: number, action_key: string) -> (),
    set_dnd: (enabled: boolean) -> (),
    clear_history: () -> (),
}

return (nil :: any) :: Notifications
