--!strict

export type Json = {
    encode: (value: any) -> (string?, string?),
    decode: (input: string) -> (any, string?),
}

return (nil :: any) :: Json
