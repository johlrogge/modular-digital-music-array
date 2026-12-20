// Browser storage that never throws (private mode, quota, no storage at all): what cannot be kept is
// just not kept. Pure: the storage is looked up when used, never on import.

export type Store = {
  get: (key: string) => string | null;
  set: (key: string, value: string) => void;
  remove: (key: string) => void;
};

/** Where the storage is: the browser's localStorage unless a test says otherwise. */
type StorageSource = () => Pick<Storage, "getItem" | "setItem" | "removeItem">;

export function safeStorage(get: StorageSource = () => localStorage): Store {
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
export const browserStorage: Store = safeStorage();

/**
 * One preference of a fixed set of values: `read()` gives the kept one when it is `allowed`, else the
 * `fallback`; `write(v)` keeps `v`.
 */
export function pref(
  store: Pick<Store, "get" | "set">,
  key: string,
  allowed: readonly string[],
  fallback: string,
) {
  return {
    read(): string {
      const v = store.get(key);
      return v !== null && allowed.includes(v) ? v : fallback;
    },
    write: (v: string): void => store.set(key, v),
  };
}
