--!strict

export type HttpResponse = {
    status: number,
    body: string,
}

export type Net = {
    get: (url: string, callback: (ok: boolean, response: HttpResponse | string) -> ()) -> (boolean?, string?),
    request: (opts: {
        url: string,
        method: string?,
        headers: { [string]: string }?,
        body: string?,
    }, callback: (ok: boolean, response: HttpResponse | string) -> ()) -> (boolean?, string?),
}

return (nil :: any) :: Net
