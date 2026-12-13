var total = 0;

export function add(value, enabled = false) {
    total += value;
    return enabled ? total : 0;
}

export async function load(read) {
    try {
        return await read();
    } catch {}
}
