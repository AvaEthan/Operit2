import type { ComposeDslContext, ComposeNode } from "../../../../../types/v200/compose-dsl";
import type { TodoRecord } from "../model.js";
import {
  addTodo,
  clearCompleted,
  listTodos,
  removeTodo,
  toggleTodo,
} from "../persistence.js";

/** Renders the todo list panel for the toolbox workspace. */
export default function TodoPanel(ctx: ComposeDslContext): ComposeNode {
  const colors = ctx.MaterialTheme.colorScheme;
  const [draft, setDraft] = ctx.useState("todo-draft", "");
  const [records, setRecords] = ctx.useState<TodoRecord[]>("todo-records", []);
  const [loading, setLoading] = ctx.useState("todo-loading", true);
  const [error, setError] = ctx.useState("todo-error", "");
  const [busy, setBusy] = ctx.useState("todo-busy", false);

  // Loads the list once on mount; without this the panel spins forever.
  ctx.useEffect("todo-initial-load", () => {
    void refresh();
    return () => {};
  }, []);

  /** Reloads the full list from durable storage. */
  async function refresh(): Promise<void> {
    try {
      setError("");
      setRecords(await listTodos());
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setLoading(false);
    }
  }

  /** Adds the current draft and clears the input. */
  async function submit(): Promise<void> {
    const text = draft.trim();
    if (text === "" || busy) return;
    setBusy(true);
    try {
      await addTodo(text);
      setDraft("");
      await refresh();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  /** Toggles one record and refreshes the list. */
  async function toggle(id: string): Promise<void> {
    if (busy) return;
    setBusy(true);
    try {
      await toggleTodo(id);
      await refresh();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  /** Removes one record and refreshes the list. */
  async function remove(id: string): Promise<void> {
    if (busy) return;
    setBusy(true);
    try {
      await removeTodo(id);
      await refresh();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  /** Removes all completed records and refreshes the list. */
  async function purge(): Promise<void> {
    if (busy) return;
    setBusy(true);
    try {
      await clearCompleted();
      await refresh();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  /** Renders one list row with checkbox, text and delete button. */
  function row(record: TodoRecord): ComposeNode {
    const done = record.done;
    return ctx.UI.Row(
      {
        key: "todo:" + record.id,
        fillMaxWidth: true,
        padding: { horizontal: 4, vertical: 2 },
        spacing: 8,
        verticalAlignment: "center",
      },
      [
        ctx.UI.Checkbox({
          key: "todo-check:" + record.id,
          checked: done,
          enabled: !busy,
          onCheckedChange: () => { void toggle(record.id); },
        }),
        ctx.UI.Text({
          key: "todo-text:" + record.id,
          text: record.text,
          style: "bodyMedium",
          weight: 1,
          maxLines: 3,
          overflow: "ellipsis",
          ...(done ? { color: colors.onSurfaceVariant.copy({ alpha: 0.6 }) } : {}),
        }),
        ctx.UI.IconButton({
          key: "todo-delete:" + record.id,
          enabled: !busy,
          width: 32,
          height: 32,
          onClick: () => { void remove(record.id); },
        }, ctx.UI.Icon({ name: "Delete", size: 18, tint: colors.error })),
      ],
    );
  }

  /** Renders the empty state when there are no records yet. */
  function empty(): ComposeNode {
    return ctx.UI.Column({ fillMaxWidth: true, padding: 24, spacing: 8, horizontalAlignment: "center" }, [
      ctx.UI.Icon({ name: "PlaylistAddCheck", size: 40, tint: colors.onSurfaceVariant.copy({ alpha: 0.5 }) }),
      ctx.UI.Text({ text: "还没有待办事项", style: "bodyMedium", color: colors.onSurfaceVariant }),
    ]);
  }

  const completedCount = records.filter((record) => record.done).length;
  const rows = records.map(row);

  return ctx.UI.LazyColumn({ key: "todo-root", fillMaxSize: true, padding: 16, spacing: 12 }, [
    ctx.UI.Row({ spacing: 8, verticalAlignment: "center" }, [
      ctx.UI.Icon({ name: "CheckCircle", size: 20, tint: colors.primary }),
      ctx.UI.Text({ text: "待办清单", style: "titleMedium", fontWeight: "700" }),
      ...(records.length > 0
        ? [ctx.UI.Text({ text: `${completedCount}/${records.length}`, style: "labelMedium", color: colors.onSurfaceVariant })]
        : []),
    ]),
    ctx.UI.Row({ spacing: 8, verticalAlignment: "center", fillMaxWidth: true }, [
      ctx.UI.TextField({
        key: "todo-input",
        value: draft,
        onValueChange: setDraft,
        onSubmitted: () => { void submit(); },
        singleLine: true,
        placeholder: "添加一条待办…",
        weight: 1,
      }),
      ctx.UI.Button({
        key: "todo-add",
        text: "添加",
        enabled: draft.trim() !== "" && !busy,
        onClick: () => { void submit(); },
      }),
    ]),
    ...(error !== "" ? [ctx.UI.Text({ text: error, style: "bodySmall", color: colors.error })] : []),
    ...(loading
      ? [ctx.UI.Box({ fillMaxWidth: true, padding: 24, contentAlignment: "center" }, ctx.UI.CircularProgressIndicator({ width: 20, height: 20, strokeWidth: 2 }))]
      : rows.length === 0 ? [empty()] : rows),
    ...(completedCount > 0
      ? [ctx.UI.Row({ fillMaxWidth: true, horizontalArrangement: "end" }, [
          ctx.UI.TextButton({ key: "todo-clear", text: "清除已完成", enabled: !busy, onClick: () => { void purge(); } }),
        ])]
      : []),
  ]);
}