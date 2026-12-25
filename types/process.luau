--!strict

export type ChildProcess = {
    write: (self: ChildProcess, data: string) -> boolean,
    close_stdin: (self: ChildProcess) -> (),
    kill: (self: ChildProcess, signal: number?) -> (boolean?, string?),
}

export type ExecResult = {
    code: number?,
    signal: number?,
    stdout: string,
    stderr: string,
}

export type SpawnOptions = {
    detached: boolean?,
    cwd: string?,
    stdout: ((chunk: string) -> ())?,
    stderr: ((chunk: string) -> ())?,
    exit: ((code: number?, signal: number?) -> ())?,
}

export type Process = {
    -- Detached launches have no child handle or stream callbacks.
    spawn: (argv: { string }, opts: SpawnOptions?) -> (ChildProcess | true | nil, string?),
    exec: (argv: { string }, callback: (ok: boolean, result: ExecResult) -> ()) -> (boolean?, string?),
}

return {} :: Process
