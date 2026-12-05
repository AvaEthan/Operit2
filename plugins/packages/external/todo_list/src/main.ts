import TodoPanel from "./ui/todo_panel.ui.js";

const TODO_ROUTE = "toolpkg:com.operit.todo_list:ui:panel";

/** Registers the todo panel route and its sidebar navigation entry. */
export function registerToolPkg(): boolean {
  ToolPkg.registerUiRoute({
    id: "panel",
    route: TODO_ROUTE,
    runtime: "compose_dsl",
    screen: TodoPanel,
    params: {},
    title: { zh: "待办清单", en: "Todo List" },
    keepAlive: true,
  });

  ToolPkg.registerNavigationEntry({
    id: "todo_sidebar",
    route: TODO_ROUTE,
    surface: "main_sidebar_plugins",
    title: { zh: "待办清单", en: "Todo List" },
    icon: "CheckCircle",
    order: 200,
  });

  return true;
}

/** Connectivity probe used by the plugin loader. */
export function test_connection(): { passed: boolean } {
  return { passed: true };
}

/** A UI-only plugin exposes no business tools. */
export function test_tool_call(): { passed: boolean; message: string } {
  return { passed: false, message: "此插件仅提供界面，没有业务工具" };
}