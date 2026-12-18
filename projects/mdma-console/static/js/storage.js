// @ts-check
// Browser storage that never throws (private mode, quota, no storage at all): what cannot be kept is
// just not kept. Pure: the storage is looked up when used, never on import.

/** @typedef {{ get: (key: string) => string | null, set: (key: string, value: string) => void, remove: (key: string) => void }} Store */

/**
 * @param {() => Pick<Storage, "getItem" | "setItem" | "removeItem">} [get] where the storage is (the browser's localStorage)
 * @returns {Store}
 */
export function safeStorage(get = () => localStorage) {
  return {
    get(key) {
      try {
        return get().getItem(key);
      } catch {
        return null;
      }
    },
    set(key, value) {
      try {
        get().setItem(key, value);
      } catch {
        /* not kept */
      }
    },
    remove(key) {
      try {
        get().removeItem(key);
      } catch {
        /* not kept */
      }
    },
  };
}

/** localStorage that never throws: a width that cannot be kept is just not kept. */
export const browserStorage = safeStorage();

/**
 * One preference of a fixed set of values: `read()` gives the kept one when it is `allowed`, else the
 * `fallback`; `write(v)` keeps `v`.
 * @param {Pick<Store, "get" | "set">} store
 * @param {string} key
 * @param {readonly string[]} allowed
 * @param {string} fallback
 */
export function pref(store, key, allowed, fallback) {
  return {
    read() {
      const v = store.get(key);
      return v !== null && allowed.includes(v) ? v : fallback;
    },
    /** @param {string} v */
    write: (v) => store.set(key, v),
  };
}
