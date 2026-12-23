--!strict

export type DbusMethodSpec = {
    input: string?,
    output: string?,
    call: (args: { any }) -> { any }?,
}

export type DbusPropertySpec = {
    signature: string,
    get: () -> any,
    set: ((value: any) -> ())?,
}

export type DbusBus = {
    call: (self: DbusBus, dest: string, path: string, iface: string, member: string, args: { any }?, cb: (ok: boolean, result: any) -> ()) -> (),
    call_typed: (self: DbusBus, dest: string, path: string, iface: string, member: string, signature: string, args: { any }, cb: (ok: boolean, result: any) -> ()) -> (),
    on: (self: DbusBus, sender: string?, path: string?, iface: string?, member: string?, cb: (args: { any }) -> ()) -> () -> (),
    own: (self: DbusBus, name: string) -> (boolean?, string?),
    export: (self: DbusBus, path: string, iface: string, methods: { [string]: DbusMethodSpec }, properties: { [string]: DbusPropertySpec }?) -> (boolean?, string?),
    add_object: (self: DbusBus, path: string, iface: string, methods: { [string]: DbusMethodSpec }, properties: { [string]: DbusPropertySpec }?) -> (boolean?, string?),
    emit: (self: DbusBus, path: string, iface: string, member: string, signature: string, args: { any }) -> (boolean?, string?),
    emit_properties_changed: (self: DbusBus, path: string, iface: string, names: { string }) -> (boolean?, string?),
}

export type Dbus = {
    session: () -> (DbusBus?, string?),
    system: () -> (DbusBus?, string?),
}

return (nil :: any) :: Dbus
