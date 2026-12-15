// @ts-check
// Reading the node's answers defensively, for the Drives extension's pure modules: what an answer
// lacks or has wrong reads as nothing, never as a crash. Nothing runs at import time.

/**
 * @param {unknown} v
 * @returns {v is Record<string, any>}
 */
export const isObject = (v) => typeof v === "object" && v !== null && !Array.isArray(v);

/** A count the node sent: a whole number ≥ 0, else 0. @param {unknown} n */
export const count = (n) => (typeof n === "number" && Number.isFinite(n) && n > 0 ? Math.floor(n) : 0);
