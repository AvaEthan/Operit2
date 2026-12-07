import type { Storage } from "../../../../types/v200/storage";
import { makeTodo, parseTodoRecord, type TodoRecord } from "./model.js";

let databasePromise: Promise<Storage.ObjectDatabase> | null = null;

/** Opens the plugin-owned object database under the shared space data directory. */
function openDatabase(): Promise<Storage.ObjectDatabase> {
  if (databasePromise === null) {
    databasePromise = Tools.Storage.objects.open({
      path: ToolPkg.getSpaceDataDir() + "/todos.sqlite",
    });
  }
  return databasePromise;
}

const TODOS_COLLECTION = "todos";

/** Reads the complete todo list, ordered by creation time (newest last). */
export async function listTodos(): Promise<TodoRecord[]> {
  const database = await openDatabase();
  const rows = await database.collection(TODOS_COLLECTION).list();
  const records: TodoRecord[] = [];
  for (const row of rows) {
    const record = parseTodoRecord(row.value);
    if (record !== null) records.push(record);
  }
  records.sort((left, right) => left.createdAt - right.createdAt);
  return records;
}

/** Adds one todo item and returns the stored record. */
export async function addTodo(text: string): Promise<TodoRecord> {
  const trimmed = text.trim();
  if (trimmed === "") throw new Error("待办内容不能为空");
  const record = makeTodo(trimmed);
  await (await openDatabase()).collection(TODOS_COLLECTION).put(record.id, record);
  return record;
}

/** Flips one record's done state in storage; no-op when the id is absent. */
export async function toggleTodo(id: string): Promise<void> {
  const database = await openDatabase();
  const collection = database.collection(TODOS_COLLECTION);
  const entry = await collection.get(id);
  if (entry === null) return;
  const record = parseTodoRecord(entry.value);
  if (record === null) return;
  const flipped = { ...record, done: !record.done, doneAt: record.done ? undefined : Date.now() };
  if (!flipped.done) delete (flipped as { doneAt?: number }).doneAt;
  await collection.put(id, flipped as Storage.Value, { expectedVersion: entry.version });
}

/** Removes one record from storage; no-op when the id is absent. */
export async function removeTodo(id: string): Promise<void> {
  const database = await openDatabase();
  const collection = database.collection(TODOS_COLLECTION);
  const entry = await collection.get(id);
  if (entry === null) return;
  await collection.remove(id, { expectedVersion: entry.version });
}

/** Removes all records that are currently marked done. */
export async function clearCompleted(): Promise<void> {
  const database = await openDatabase();
  const collection = database.collection(TODOS_COLLECTION);
  const rows = await collection.list();
  for (const row of rows) {
    const record = parseTodoRecord(row.value);
    if (record !== null && record.done) {
      await collection.remove(row.key, { expectedVersion: row.version });
    }
  }
}