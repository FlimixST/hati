--!strict

export type ReadonlySignal<T> = {
    get: (self: ReadonlySignal<T>) -> T,
    peek: (self: ReadonlySignal<T>) -> T,
    watch: (self: ReadonlySignal<T>, cb: (T) -> ()) -> () -> (),
    subscribe: (self: ReadonlySignal<T>, cb: (T) -> ()) -> () -> (),
}

export type Signal<T> = {
    get: (self: Signal<T>) -> T,
    peek: (self: Signal<T>) -> T,
    set: (self: Signal<T>, value: T) -> (),
    update: (self: Signal<T>, fn: (T) -> T) -> (),
    watch: (self: Signal<T>, cb: (T) -> ()) -> () -> (),
    subscribe: (self: Signal<T>, cb: (T) -> ()) -> () -> (),
}

export type State = {
    signal: <T>(initial: T) -> Signal<T>,
    lazy: <T>(inner: Signal<T>, on_access: () -> ()) -> ReadonlySignal<T>,
    computed: <T>(fn: () -> T) -> ReadonlySignal<T>,
    effect: (fn: () -> (() -> ())?) -> () -> (),
    batch: (fn: () -> ()) -> (),
    track: <T>(fn: () -> T, on_change: () -> ()) -> (T, () -> ()),
}

return (nil :: any) :: State
