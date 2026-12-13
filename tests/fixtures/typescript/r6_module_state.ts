var legacy = 1;
let counter = 0;
export let shared = "";
const cache = new Map<string, number>();
export const DEFAULTS = { port: 80 };
const NAMES = ["a", "b"];
const FROZEN = Object.freeze({ port: 80 });
const CONSTANT = { port: 80 } as const;
const VIEW: readonly string[] = ["a"];
const TABLE_READONLY: ReadonlyMap<string, number> = new Map();
const LIMIT = 10;

export function use(): number {
    let local = LIMIT;
    var inner = 2;
    local += inner;
    return local + legacy + counter + shared.length + cache.size + DEFAULTS.port + NAMES.length
        + FROZEN.port + CONSTANT.port + VIEW.length + TABLE_READONLY.size;
}
