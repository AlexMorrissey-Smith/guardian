// @ts-nocheck
export const A = 1;
// @ts-ignore
export const B: string = 1;
// @ts-expect-error
export const C: string = 2;
// @ts-expect-error R16 exception: the fixture checks the directive, not the value.
export const D: string = 3;
// eslint-disable-next-line
export const E = 1;
// eslint-disable-next-line no-magic-numbers
export const F = 2;
// eslint-disable-next-line no-magic-numbers -- R14 exception: a fixture value.
export const G = 3;
/* eslint-disable no-console */
// oxlint-disable-next-line
export const H = 4;
