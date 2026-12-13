import * as fs from "node:fs";
import { helper } from "./helper.js";

export class Shape {
    constructor() {
        Object.defineProperty(this, "id", { value: 1 });
    }
}

export function meta(path: string, target: object): void {
    eval("1");
    const make = Function("return 1");
    const built = new Function("return 1");
    const proxy = new Proxy(target, {});
    Object.setPrototypeOf(target, null);
    Object.defineProperty(target, "x", { value: 1 });
    Reflect.set(target, "x", 1);
    import(path);
    import("./fixed.js");
    require(path);
    require("fixed");
    setTimeout("tick()", 10);
    setTimeout(() => meta(path, target), 10);
    fs.readFileSync = () => "";
    helper.cache = null;
    Math.random = () => 4;
    Array.prototype.last = 1;
    Shape.prototype = {};
    (target as { __proto__: null }).__proto__ = null;
    with (target) {
    }
    console.info(make, built, proxy);
}
