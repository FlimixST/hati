--!strict

export type Time = {
    now: () -> number,
    every: (ms: number, callback: () -> ()) -> (number?, string?),
    after: (ms: number, callback: () -> ()) -> (number?, string?),
    cancel: (id: number) -> (),
}

return (nil :: any) :: Time
