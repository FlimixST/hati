--!strict

export type IpcConn = {
    write: (self: IpcConn, data: string) -> boolean,
    on_data: (self: IpcConn, callback: ((chunk: string) -> ())?) -> (),
    on_close: (self: IpcConn, callback: (() -> ())?) -> (),
    close: (self: IpcConn) -> (),
}

export type IpcServer = {
    close: (self: IpcServer) -> (),
}

export type Ipc = {
    connect: (path: string, handlers: { data: ((string) -> ())?, close: (() -> ())? }?) -> (IpcConn?, string?),
    listen: (path: string, on_connect: (conn: IpcConn) -> ()) -> (IpcServer?, string?),
}

return (nil :: any) :: Ipc
