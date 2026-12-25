--!strict

export type HttpResponse = {
    status: number,
    body: string,
}

export type RequestOptions = {
    url: string,
    method: string?,
    headers: { [string]: string }?,
    body: string?,
    timeout: number?,
}

export type Net = {
    get: (url: string, callback: (ok: boolean, response: HttpResponse | string) -> ()) -> (boolean?, string?),
    request: (opts: RequestOptions, callback: (ok: boolean, response: HttpResponse | string) -> ()) -> (boolean?, string?),
}

return {} :: Net
