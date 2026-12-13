export function walk(depth: number): number {
    return depth === 0 ? 0 : walk(depth - 1);
}

function even(n: number): boolean {
    return n === 0 || odd(n - 1);
}

const odd = (n: number): boolean => n !== 0 && even(n - 1);

class Tree {
    visit(): void {
        this.visit();
    }

    other(): void {
        visit();
    }
}

function visit(): void {}

function loop(): void {
    [1, 2].forEach(() => loop());
}
