export function report(value: number): void {
    console.log(value);
    console.error(value);
    console.assert(value > 0);
}

export function main(): void {
    console.log("ok");
}
