import assert from "node:assert";

export class UnusedError extends Error {}
export class ThrownError extends Error {}
export class CreatedError extends Error {}
export class NotAnError extends Base {}

export class Account {
    balance = 0;

    constructor(start: number) {
        this.balance = start;
        if (start < 0) throw new ThrownError("negative start");
    }

    withdraw(amount: number): CreatedError | null {
        assert(amount > 0);
        this.balance -= amount;
        if (this.balance < 0) throw new ThrownError("overdrawn");
        assert(this.balance >= 0);
        return null;
    }

    deposit(amount: number): Error {
        assert(amount > 0);
        assert(Number.isFinite(amount));
        try {
            this.balance += amount;
        } catch (error) {
            return new CreatedError("bad", { cause: error });
        }
        return new Error("done");
    }

    safe(read: () => void): void {
        try {
            read();
        } catch (error) {
            if (error instanceof ThrownError) return;
            throw error;
        }
    }
}
