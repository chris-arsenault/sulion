import {
  type ChangeEvent,
  type FocusEvent,
  type KeyboardEvent,
  type MouseEvent,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";

import type { NodeState, PlanNodeSummary, PlanTreeNode } from "../api/types";
import { Icon } from "../icons";
import type { Maybe } from "../lib/types";
import "./PlanTree.css";

export type NavigablePlanNode = PlanTreeNode | PlanNodeSummary;

interface TreeBranch {
  node: NavigablePlanNode;
  children: TreeBranch[];
}

interface PlanTreeProps {
  nodes: NavigablePlanNode[];
  selectedNodeId?: string;
  showClosed?: boolean;
  variant?: "browser" | "sidebar";
  label?: string;
  onOpenNode: (id: string) => void;
}

function isNodeClosed(
  node: Pick<NavigablePlanNode, "kind" | "state">,
): boolean {
  if (node.kind === "capability") {
    return node.state === "canceled";
  }
  return node.state === "done" || node.state === "canceled";
}

function formatStateLabel(state: NodeState): string {
  return state.replace("_", " ");
}

export function PlanTree({
  nodes,
  selectedNodeId,
  showClosed = false,
  variant = "browser",
  label = "Plans",
  onOpenNode,
}: PlanTreeProps) {
  const [query, setQuery] = useState("");
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [focusedId, setFocusedId] = useState<Maybe<string>>(selectedNodeId);
  const treeRef = useRef<HTMLDivElement>(null);
  const revealedId = useRef<Maybe<string>>(undefined);
  const search = query.trim().toLocaleLowerCase();
  const byId = useMemo(
    () => new Map(nodes.map((node) => [node.id, node])),
    [nodes],
  );

  // Reveal a newly selected path without discarding other branch choices.
  useEffect(() => {
    if (!selectedNodeId) return;
    setCollapsed((previous) => {
      const next = new Set(previous);
      let parentId = byId.get(selectedNodeId)?.parent_id ?? null;
      while (parentId) {
        next.delete(parentId);
        parentId = byId.get(parentId)?.parent_id ?? null;
      }
      return next;
    });
    setFocusedId(selectedNodeId);
  }, [byId, selectedNodeId]);

  const roots = useMemo(() => {
    const branches = new Map<string, TreeBranch>();
    for (const node of nodes) {
      const matchesStatus =
        showClosed || !isNodeClosed(node) || node.id === selectedNodeId;
      if (
        !matchesStatus ||
        (search && !node.title.toLocaleLowerCase().includes(search))
      ) {
        continue;
      }
      // Retain every ancestor so filtering never promotes a child to a root.
      let current: Maybe<NavigablePlanNode> = node;
      while (current && !branches.has(current.id)) {
        branches.set(current.id, { node: current, children: [] });
        current = current.parent_id ? byId.get(current.parent_id) : undefined;
      }
    }
    const result: TreeBranch[] = [];
    for (const node of nodes) {
      const branch = branches.get(node.id);
      if (!branch) continue;
      const parent = node.parent_id ? branches.get(node.parent_id) : null;
      if (parent) parent.children.push(branch);
      else result.push(branch);
    }
    const sortChildren = (items: TreeBranch[]) => {
      items.sort((a, b) => a.node.position - b.node.position);
      for (const item of items) sortChildren(item.children);
    };
    sortChildren(result);
    return result;
  }, [byId, nodes, search, selectedNodeId, showClosed]);

  const visible = useMemo(() => {
    const rows: TreeBranch[] = [];
    const visit = (branch: TreeBranch) => {
      rows.push(branch);
      if (search || !collapsed.has(branch.node.id)) {
        branch.children.forEach(visit);
      }
    };
    roots.forEach(visit);
    return rows;
  }, [collapsed, roots, search]);

  const tabStop = visible.some((branch) => branch.node.id === focusedId)
    ? focusedId
    : visible[0]?.node.id;

  useEffect(() => {
    if (revealedId.current === selectedNodeId) return;
    const selected = treeRef.current?.querySelector('[aria-selected="true"]');
    if (selected) {
      selected.firstElementChild?.scrollIntoView?.({ block: "nearest" });
      revealedId.current = selectedNodeId;
    }
  }, [selectedNodeId, visible]);

  const toggle = useCallback((id: string) => {
    setCollapsed((previous) => {
      const next = new Set(previous);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const expandAll = useCallback(() => setCollapsed(new Set()), []);
  const collapseAll = useCallback(
    () => setCollapsed(new Set(nodes.map((node) => node.id))),
    [nodes],
  );
  const onQueryChange = useCallback(
    (event: ChangeEvent<HTMLInputElement>) => setQuery(event.target.value),
    [],
  );

  const onKeyDown = useCallback(
    (event: KeyboardEvent<HTMLDivElement>) => {
      const id = event.currentTarget.dataset.nodeId;
      const index = visible.findIndex((branch) => branch.node.id === id);
      const branch = visible[index];
      if (!branch) return;
      let target: Maybe<string>;
      switch (event.key) {
        case "ArrowDown":
          target = visible[index + 1]?.node.id;
          break;
        case "ArrowUp":
          target = visible[index - 1]?.node.id;
          break;
        case "Home":
          target = visible[0]?.node.id;
          break;
        case "End":
          target = visible.at(-1)?.node.id;
          break;
        case "ArrowRight":
          if (branch.children.length && collapsed.has(branch.node.id) && !search) {
            toggle(branch.node.id);
          } else {
            target = branch.children[0]?.node.id;
          }
          break;
        case "ArrowLeft":
          if (branch.children.length && !collapsed.has(branch.node.id) && !search) {
            toggle(branch.node.id);
          } else {
            target = branch.node.parent_id ?? undefined;
          }
          break;
        case "Enter":
        case " ":
          onOpenNode(branch.node.id);
          break;
        default:
          return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (target) {
        setFocusedId(target);
        const row = Array.from(
          treeRef.current?.querySelectorAll<HTMLElement>('[role="treeitem"]') ??
            [],
        ).find((element) => element.dataset.nodeId === target);
        row?.focus();
      }
    },
    [collapsed, onOpenNode, search, toggle, visible],
  );

  return (
    <>
      {variant === "browser" ? (
        <>
          <input
            type="search"
            aria-label="Search plans"
            placeholder="Find a node…"
            value={query}
            onChange={onQueryChange}
          />
          <div className="plan-tree__controls">
            <button
              type="button"
              onClick={expandAll}
              disabled={Boolean(search) || nodes.length === 0}
            >
              Expand all
            </button>
            <button
              type="button"
              onClick={collapseAll}
              disabled={Boolean(search) || nodes.length === 0}
            >
              Collapse all
            </button>
          </div>
        </>
      ) : null}
      <div
        ref={treeRef}
        role="tree"
        aria-label={label}
        className={`plan-tree plan-tree--${variant}`}
      >
        {roots.map((branch, index) => (
          <PlanTreeRow
            key={branch.node.id}
            branch={branch}
            level={1}
            position={index + 1}
            siblingCount={roots.length}
            collapsed={collapsed}
            searching={Boolean(search)}
            selectedNodeId={selectedNodeId}
            tabStop={tabStop}
            onToggle={toggle}
            onOpen={onOpenNode}
            onKeyDown={onKeyDown}
            onFocus={setFocusedId}
          />
        ))}
      </div>
      {nodes.length > 0 && roots.length === 0 ? (
        <p className="plan-tree__empty">
          {search
            ? "No matching plans."
            : "No open plans. Turn on Show closed to browse history."}
        </p>
      ) : null}
    </>
  );
}

interface PlanTreeRowProps {
  branch: TreeBranch;
  level: number;
  position: number;
  siblingCount: number;
  collapsed: Set<string>;
  searching: boolean;
  selectedNodeId: Maybe<string>;
  tabStop: Maybe<string>;
  onToggle: (id: string) => void;
  onOpen: (id: string) => void;
  onKeyDown: (event: KeyboardEvent<HTMLDivElement>) => void;
  onFocus: (id: string) => void;
}

function PlanTreeRow({
  branch,
  level,
  position,
  siblingCount,
  collapsed,
  searching,
  selectedNodeId,
  tabStop,
  onToggle,
  onOpen,
  onKeyDown,
  onFocus,
}: PlanTreeRowProps) {
  const { node, children } = branch;
  const metadataId = useId();
  const expanded = searching || !collapsed.has(node.id);
  const open = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      event.stopPropagation();
      onOpen(node.id);
    },
    [onOpen, node.id],
  );
  const focus = useCallback(
    (event: FocusEvent<HTMLDivElement>) => {
      event.stopPropagation();
      onFocus(node.id);
    },
    [onFocus, node.id],
  );
  const toggle = useCallback(
    (event: MouseEvent<HTMLButtonElement>) => {
      event.stopPropagation();
      // Pointer disclosure also returns keyboard focus to the owning tree item.
      event.currentTarget.parentElement?.parentElement?.focus();
      onToggle(node.id);
    },
    [onToggle, node.id],
  );

  const workerLabel = node.active_worker
    ? node.active_worker.role || node.active_worker.agent || "worker"
    : null;
  const isCapability = node.kind === "capability";

  return (
    <div
      role="treeitem"
      aria-label={node.title}
      aria-describedby={metadataId}
      aria-level={level}
      aria-posinset={position}
      aria-setsize={siblingCount}
      aria-selected={node.id === selectedNodeId}
      aria-expanded={children.length ? expanded : undefined}
      tabIndex={node.id === tabStop ? 0 : -1}
      data-node-id={node.id}
      className={`plan-tree__node plan-tree__node--${node.kind}`}
      onClick={open}
      onKeyDown={onKeyDown}
      onFocus={focus}
    >
      <div className="plan-tree__row" data-node-kind={node.kind}>
        {children.length ? (
          <button
            type="button"
            tabIndex={-1}
            className="plan-tree__disclosure"
            onClick={toggle}
            aria-label={`${expanded ? "Collapse" : "Expand"} ${node.title}`}
            disabled={searching}
          >
            <Icon
              name={expanded ? "chevron-down" : "chevron-right"}
              size={14}
            />
          </button>
        ) : (
          <span
            className={`plan-tree__leaf${isCapability ? " plan-tree__leaf--capability" : ""}`}
          >
            <Icon name={isCapability ? "layers" : "list-checks"} size={12} />
          </span>
        )}
        <span className="plan-tree__body">
          <span className="plan-tree__title-row">
            {isCapability ? (
              <span className="plan-tree__kind plan-tree__kind--capability">
                <Icon name="layers" size={12} />
                cap
              </span>
            ) : null}
            <strong>{node.title}</strong>
          </span>
          <span id={metadataId} className="plan-tree__meta">
            <span
              className={`plan-tree__status plan-tree__status--${node.state}`}
            >
              {formatStateLabel(node.state)}
            </span>
            {node.total_leaves > 0 ? (
              <span className="tabular">
                {node.done_leaves}/{node.total_leaves} leaves
              </span>
            ) : null}
            {node.blocked_leaves > 0 ? (
              <span className="plan-tree__blocked tabular">
                {node.blocked_leaves} blocked
              </span>
            ) : null}
            {node.open_questions > 0 ? (
              <span className="plan-tree__questions tabular">
                {node.open_questions}{" "}
                {node.open_questions === 1 ? "question" : "questions"}
              </span>
            ) : null}
            {workerLabel ? (
              <span className="plan-tree__worker">
                <Icon name="activity" size={12} />
                {workerLabel}
              </span>
            ) : null}
          </span>
          {node.total_leaves > 0 ? (
            <progress
              className="plan-tree__progress"
              value={node.done_leaves}
              max={Math.max(node.total_leaves, 1)}
              aria-label={`Leaf progress for ${node.title}`}
            />
          ) : null}
        </span>
      </div>
      {children.length && expanded ? (
        <div role="group" className="plan-tree__children">
          {children.map((child, index) => (
            <PlanTreeRow
              key={child.node.id}
              branch={child}
              level={level + 1}
              position={index + 1}
              siblingCount={children.length}
              collapsed={collapsed}
              searching={searching}
              selectedNodeId={selectedNodeId}
              tabStop={tabStop}
              onToggle={onToggle}
              onOpen={onOpen}
              onKeyDown={onKeyDown}
              onFocus={onFocus}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}
