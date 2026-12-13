export function start(tick: () => void): () => void {
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
}
