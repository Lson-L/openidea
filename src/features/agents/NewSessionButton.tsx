import { BarButton, Icon } from "@/ui";
import { executeAction } from "@/platform/actions";
import { shortcutLabel } from "@/platform/keymap";
import { useProject } from "@/platform/project";
import { useTx } from "@/platform/i18n";

/**
 * Main toolbar: opens the New Task page, the same page the Agents tool window's `+`
 * and Ctrl+Alt+Shift+I (⇧⌘I) open.
 */
export function NewSessionButton() {
  const tx = useTx();
  const projectOpen = useProject((s) => s.project !== null);
  if (!projectOpen) return null;
  const label = tx("New Session");
  return (
    <BarButton
      variant="title"
      tooltip={label}
      shortcut={shortcutLabel("agents.newTask")}
      aria-label={label}
      onClick={() => void executeAction("agents.newTask")}
    >
      <Icon name="plus" size={16} />
      <span data-toolbar-label="">{label}</span>
    </BarButton>
  );
}
