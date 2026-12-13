export function untyped(a, b: number) {
    return b;
}

export const arrow = (value) => value;

export function typed(a: string, b: number): number {
    return b + a.length;
}

function internal(a, b) {
    return a + b;
}

export class Store {
    constructor(private readonly size: number) {}

    get count(): number {
        return this.size;
    }

    set count(value) {}

    add(item): void {}

    private hidden(item) {}

    #secret(item) {}
}

export function options(path: string, force: boolean, verbose = false): void {}

export function swappable(width: number, height: number, name: string): void {}

export function anything(value: object, callback: Function, shape: {}): void {}
