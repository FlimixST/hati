--!strict

export type StatInfo = {
    kind: string,
    size: number,
    mtime: number,
}

export type StatvfsInfo = {
    total: number,
    used: number,
    avail: number,
    free: number,
}

export type Fs = {
    read: (path: string) -> (string?, string?),
    write: (path: string, data: string) -> (boolean?, string?),
    append: (path: string, data: string) -> (boolean?, string?),
    exists: (path: string) -> boolean,
    stat: (path: string) -> (StatInfo?, string?),
    statvfs: (path: string) -> (StatvfsInfo?, string?),
    list: (path: string) -> ({ string }?, string?),
    mkdir: (path: string) -> (boolean?, string?),
    remove: (path: string) -> (boolean?, string?),
    watch: (path: string, callback: (filename: string) -> ()) -> ((() -> ())?, string?),
    env: (name: string) -> string?,
    cwd: () -> (string?, string?),
}

return (nil :: any) :: Fs
