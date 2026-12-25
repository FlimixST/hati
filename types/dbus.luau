--!strict

export type DbusVariant = {
    signature: string,
    value: unknown,
}

export type DbusMethodSpec = {
    input: string?,
    output: string?,
    call: (args: { unknown }, sender: string?) -> { unknown }?,
}

export type DbusPropertySpec = {
    signature: string,
    get: () -> unknown,
    set: ((value: unknown) -> ())?,
}

export type DbusBus = {
    call: (self: DbusBus, dest: string, path: string, iface: string, member: string, args: { unknown }?, cb: (ok: boolean, result: unknown) -> ()) -> (boolean?, string?),
    call_typed: (self: DbusBus, dest: string, path: string, iface: string, member: string, signature: string, args: { unknown }?, cb: (ok: boolean, result: unknown) -> ()) -> (boolean?, string?),
    on: (self: DbusBus, sender: string?, path: string?, iface: string?, member: string?, cb: (args: { unknown }) -> ()) -> ((() -> ())?, string?),
    own: (self: DbusBus, name: string) -> (boolean?, string?),
    export: (self: DbusBus, path: string, iface: string, methods: { [string]: DbusMethodSpec }, properties: { [string]: DbusPropertySpec }?) -> (boolean?, string?),
    emit: (self: DbusBus, path: string, iface: string, member: string, signature: string?, args: { unknown }?) -> (boolean?, string?),
    emit_properties_changed: (self: DbusBus, path: string, iface: string, names: { string }) -> (boolean?, string?),
}

export type Dbus = {
    session: () -> (DbusBus?, string?),
    system: () -> (DbusBus?, string?),
}

return {} :: Dbus
