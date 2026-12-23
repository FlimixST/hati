--!strict

export type ChildProcess = {
    write: (self: ChildProcess, data: string) -> boolean,
    close_stdin: (self: ChildProcess) -> (),
    kill: (self: ChildProcess, signal: number?) -> (),
}

export type ExecResult = {
    code: number?,
    signal: number?,
    stdout: string,
    stderr: string,
}

export type Process = {
    spawn: (argv: { string }, opts: {
        cwd: string?,
        stdout: ((chunk: string) -> ())?,
        stderr: ((chunk: string) -> ())?,
        exit: ((code: number?, signal: number?) -> ())?,
    }?) -> (ChildProcess?, string?),
    exec: (argv: { string }, callback: (ok: boolean, result: ExecResult) -> ()) -> (boolean?, string?),
}

return (nil :: any) :: Process
