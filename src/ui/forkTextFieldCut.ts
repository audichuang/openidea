/**
 * Fork: a text field's right-click menu (upstream l0ng-ai/openidea#7593) leaves out Cut. Its delete
 * runs after an asynchronous clipboard write and acts on whatever is focused and selected then,
 * which may not be the text copied. Tests flip it to cover upstream.
 */
export const forkTextFieldCut = { upstream: false };
