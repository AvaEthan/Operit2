'use strict';
const fs = require('node:fs');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const read = name => fs.readFileSync('core/crates/plugin/sdk/src/toolpkg/' + name, 'utf8');
const script = name => read(name).split('r#"')[1].split('"#')[0];
const runtime = script('ToolPkgApiRuntimeScript.rs');
const bridge = script('ToolPkgRegistrationBridge.rs')
    .replace('__OPERIT_TOOLPKG_MODULE_EXPORTS__', () => read('ModuleExports.js'))
    .replace('__OPERIT_TOOLPKG_WASM_API__', () => read('ToolPkgWasmApi.js'));
for (const only of [true, false]) {
    const context = vm.createContext({
        __operitCurrentCallId: 'nova-test',
        __operitGetCallState: () => ({params: {__operit_toolpkg_api_version: '2.0.0'}}),
        __operitExpose: (name, value) => { context[name] = value; },
    });
    vm.runInContext(runtime, context);
    vm.runInContext(bridge.replace('__OPERIT_TOOLPKG_REGISTRATION_ONLY__', String(only)), context);
    vm.runInContext(`
        function onToolLifecycle() { return { cancel: true }; }
        OperitToolPkgExports.tag("main.js", {onToolLifecycle});
        ToolPkg.registerToolLifecycleObserver({ id: 'obs', function: onToolLifecycle });
        ToolPkg.registerToolLifecycleHook({ id: 'old', function: onToolLifecycle, nova_observer: true });
    `, context);
    const hooks = context.__operitToolPkgRegistrationCapture.toolLifecycleHooks.map(value => JSON.parse(value));
    assert.equal(hooks.length, 2);
    assert.equal(hooks[0].nova_observer, true);
    assert.equal(hooks[1].nova_observer, false);
    console.log('Observer and Hook registration OK, registrationOnly=' + only);
}
