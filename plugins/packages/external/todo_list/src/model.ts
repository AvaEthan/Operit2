/** Shared todo record type and validation helpers. */

export type TodoRecord = {
  id: string;
  text: string;
  done: boolean;
  createdAt: number;
  doneAt?: number;
};

/** Checks whether an unknown persisted value is a valid todo record. */
export function isTodoRecord(value: unknown): value is TodoRecord {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  if (typeof record.id !== "string" || record.id.trim() === "") return false;
  if (typeof record.text !== "string" || record.text.trim() === "") return false;
  if (typeof record.done !== "boolean") return false;
  if (typeof record.createdAt !== "number") return false;
  if (record.doneAt !== undefined && typeof record.doneAt !== "number") return false;
  return true;
}

/** Normalizes an arbitrary candidate into a valid record or null. */
export function parseTodoRecord(value: unknown): TodoRecord | null {
  return isTodoRecord(value) ? value : null;
}

/** Creates a fresh todo record with the given text. */
export function makeTodo(text: string): TodoRecord {
  const now = Date.now();
  return {
    id: `${now.toString(36)}-${Math.random().toString(36).slice(2, 10)}`,
    text: text.trim(),
    done: false,
    createdAt: now,
  };
}

/** Returns a copy of one record with its done state flipped. */
export function flipDone(record: TodoRecord): TodoRecord {
  const now = Date.now();
  if (record.done) {
    const copy: TodoRecord = { ...record, done: false };
    delete copy.doneAt;
    return copy;
  }
  return { ...record, done: true, doneAt: now };
}
