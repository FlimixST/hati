--!strict

export type AppEntry = {
    id: string,
    name: string,
    generic_name: string,
    comment: string,
    exec: string,
    icon: string,
    wm_class: string,
    categories: { string },
    keywords: string,
    terminal: boolean,
    path: string,
}

export type Apps = {
    list: () -> { AppEntry },
    refresh: () -> { AppEntry },
    fuzzy_score: (needle: string, haystack_lower: string) -> number,
    search: (query: string, limit: number?) -> { AppEntry },
    launch: (entry: AppEntry | string) -> boolean,
}

return (nil :: any) :: Apps
