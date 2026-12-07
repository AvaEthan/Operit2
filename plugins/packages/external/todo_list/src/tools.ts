/* METADATA
{
  "name": "todo",
  "display_name": { "zh": "待办清单", "en": "Todo List" },
  "description": { "zh": "记录并管理待办：添加、列出、勾选完成、删除、清除已完成。数据与侧栏面板共用同一空间数据库。", "en": "Track todos: add, list, toggle, remove, clear completed. Shares the same space database as the sidebar panel." },
  "enabledByDefault": true,
  "category": "Productivity",
  "tools": [
    {
      "name": "todo_list",
      "display": { "label": { "zh": "列出待办", "en": "List todos" } },
      "description": { "zh": "列出全部待办事项（含完成状态与时间）。", "en": "List all todo items with done state and timestamps." },
      "parameters": []
    },
    {
      "name": "todo_add",
      "display": { "label": { "zh": "添加待办", "en": "Add todo" } },
      "description": { "zh": "添加一条待办事项。", "en": "Add one todo item." },
      "parameters": [
        { "name": "text", "description": { "zh": "待办内容", "en": "Todo text" }, "type": "string", "required": true }
      ]
    },
    {
      "name": "todo_toggle",
      "display": { "label": { "zh": "勾选/取消", "en": "Toggle todo" } },
      "description": { "zh": "切换一条待办的完成状态。", "en": "Flip one todo's done state." },
      "parameters": [
        { "name": "id", "description": { "zh": "待办 id（todo_list 返回）", "en": "Todo id from todo_list" }, "type": "string", "required": true }
      ]
    },
    {
      "name": "todo_remove",
      "display": { "label": { "zh": "删除待办", "en": "Remove todo" } },
      "description": { "zh": "删除一条待办事项。", "en": "Remove one todo item." },
      "parameters": [
        { "name": "id", "description": { "zh": "待办 id", "en": "Todo id" }, "type": "string", "required": true }
      ]
    },
    {
      "name": "todo_clear_completed",
      "display": { "label": { "zh": "清除已完成", "en": "Clear completed" } },
      "description": { "zh": "删除全部已完成的待办。", "en": "Remove all completed todos." },
      "parameters": []
    }
  ]
}
*/

import {
  addTodo,
  clearCompleted,
  listTodos,
  removeTodo,
  toggleTodo,
} from "./persistence.js";

type Result = { ok: boolean; code?: string; message?: string; [key: string]: unknown };

/** Wraps one storage action into the structured three-state contract. */
async function guard(action: () => Promise<Result>): Promise<Result> {
  try {
    return await action();
  } catch (failure) {
    return {
      ok: false,
      code: "STORAGE_ERROR",
      message: failure instanceof Error ? failure.message : String(failure),
    };
  }
}

async function todo_list(): Promise<Result> {
  return guard(async () => {
    const items = await listTodos();
    return { ok: true, total: items.length, done: items.filter((r) => r.done).length, items };
  });
}

async function todo_add(params: { text?: string }): Promise<Result> {
  const text = params && params.text !== undefined ? String(params.text).trim() : "";
  if (text === "") return { ok: false, code: "MISSING_ARG", message: "缺少 text 参数" };
  return guard(async () => ({ ok: true, item: await addTodo(text) }));
}

async function todo_toggle(params: { id?: string }): Promise<Result> {
  const id = params && params.id !== undefined ? String(params.id) : "";
  if (id === "") return { ok: false, code: "MISSING_ARG", message: "缺少 id 参数" };
  return guard(async () => {
    await toggleTodo(id);
    const items = await listTodos();
    const item = items.find((r) => r.id === id);
    if (!item) return { ok: false, code: "NOT_FOUND", message: "没有这条待办：" + id };
    return { ok: true, item };
  });
}

async function todo_remove(params: { id?: string }): Promise<Result> {
  const id = params && params.id !== undefined ? String(params.id) : "";
  if (id === "") return { ok: false, code: "MISSING_ARG", message: "缺少 id 参数" };
  return guard(async () => {
    await removeTodo(id);
    return { ok: true, removed: id };
  });
}

async function todo_clear_completed(): Promise<Result> {
  return guard(async () => {
    const before = (await listTodos()).filter((r) => r.done).length;
    await clearCompleted();
    return { ok: true, removed: before };
  });
}

export { todo_list, todo_add, todo_toggle, todo_remove, todo_clear_completed };