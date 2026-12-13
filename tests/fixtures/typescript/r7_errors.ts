import assert from "node:assert";

export async function load(read: () => Promise<string>): Promise<string> {
    assert(read !== undefined);
    try {
        return await read();
    } catch {}
    try {
        return await read();
    } catch (error) {
        // Nothing to do.
    }
    read().catch(() => {});
    read().catch(() => undefined);
    read().catch(function () {});
    read().catch((error: unknown) => {
        throw new Error("load failed", { cause: error });
    });
    if (Math.random() > 2) throw "bad";
    if (Math.random() > 2) throw { code: 1 };
    if (Math.random() > 2) throw `bad ${1}`;
    throw new Error("unreachable");
}
