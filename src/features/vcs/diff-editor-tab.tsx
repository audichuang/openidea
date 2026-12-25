import { editorService, type EditorInput } from "@/workbench/contributions";
import { DiffEditor } from "./DiffEditor";
import type { DiffData } from "./diffInput";

export function DiffEditorTab({ input }: { input: EditorInput }) {
  const data = input.data as DiffData;
  if (data.embedded) return <DiffEditor input={input} tabInput={input} onNeighbour={data.onNeighbour} />;
  return <DiffEditor input={input} tabInput={input} onClose={() => void editorService().closeInput?.(input.key)} />;
}
