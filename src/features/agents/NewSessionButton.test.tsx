import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { registerActions } from "@/platform/actions";
import { useProject } from "@/platform/project";
import { NewSessionButton } from "./NewSessionButton";

describe("New Session toolbar button", () => {
  const newTask = vi.fn();
  let dispose: () => void;

  beforeEach(() => {
    dispose = registerActions([{ id: "agents.newTask", title: "New Agent Task", run: newTask }]);
    useProject.setState({ project: { root: "/p", name: "demo" } as never });
  });

  afterEach(() => {
    dispose();
    cleanup();
    newTask.mockReset();
    useProject.setState({ project: null, settings: null });
  });

  it("opens the New Task page", async () => {
    render(<NewSessionButton />);
    fireEvent.click(screen.getByRole("button", { name: "New Session" }));
    await act(async () => {});
    expect(newTask).toHaveBeenCalledOnce();
  });

  it("is hidden without a project", () => {
    useProject.setState({ project: null });
    render(<NewSessionButton />);
    expect(screen.queryByRole("button", { name: "New Session" })).toBeNull();
  });
});
