/** Live document services for a native comparison window, without editor tabs or session restoration. */
import { _provideCodePreview, _provideDocumentAttacher } from "@/editor/api";
import { useProject } from "@/platform/project";
import { notifications } from "@/workbench/contributions";
import { ipcBackend } from "./backend";
import { previewExtensions } from "./cm/preview";
import { installColorScheme } from "./colorSchemeRuntime";
import { attachDocument } from "./model/attachment";
import { DocumentManager, notSaved, type DocModel } from "./model/document";

export { isNotSaved } from "./model/document";

class EmbeddedDocumentManager extends DocumentManager {
  // Keep files visited in this comparison until it closes, including unsaved
  // edits in a row that is no longer selected. No project tab/session is made.
  override release(_model: DocModel) {}
}

export function activateEmbeddedDocuments() {
  const manager = new EmbeddedDocumentManager(ipcBackend, {
    settings: () => useProject.getState().settings,
    notify: (message) => notifications().notify(message),
  });
  manager.start();
  _provideDocumentAttacher((path, options) => attachDocument(manager, path, options));
  _provideCodePreview((path) => previewExtensions(path, useProject.getState().settings?.editor, ipcBackend));
  const offColor = installColorScheme();
  const offSettings = useProject.subscribe((s, prev) => {
    if (s.settings !== prev.settings) manager.applySettings();
  });
  return {
    dirty: () => [...manager.byId.values()].some((model) => model.getMeta().dirty),
    // A refused document stays unsaved: callers (closing the window) must not go on as if saved.
    // Save skips a document made read-only on disk without refusing it, so check what stays dirty.
    async save() {
      await manager.saveAll("explicit");
      const unsaved = [...manager.byId.values()].filter((model) => model.getMeta().dirty);
      if (unsaved.length) throw notSaved(unsaved.map((model) => model.path).join(", "));
    },
    savePaths: (paths: readonly string[]) =>
      Promise.all(
        paths.map(async (path) => {
          const model = manager.get(path);
          if ((await model?.save("explicit")) || model?.getMeta().dirty) throw notSaved(path);
        }),
      ).then(() => {}),
    async dispose() {
      _provideDocumentAttacher(null);
      _provideCodePreview(null);
      offSettings();
      offColor();
      manager.stop();
      const results = await Promise.allSettled(
        [...manager.byId.values()].map(async (model) => {
          await model.sync.whenIdle();
          model.dispose();
          await ipcBackend.close(model.doc);
        }),
      );
      manager.byPath.clear();
      manager.byId.clear();
      const failure = results.find((r): r is PromiseRejectedResult => r.status === "rejected");
      if (failure) throw failure.reason;
    },
  };
}
