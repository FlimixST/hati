--!strict

export type Json = {
    encode: (value: unknown) -> (string?, string?),
    decode: (input: string) -> (unknown, string?),
}

return {} :: Json
