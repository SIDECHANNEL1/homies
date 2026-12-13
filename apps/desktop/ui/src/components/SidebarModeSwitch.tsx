import { useRef, type KeyboardEvent } from "react";
import type { DirtyBoxTab } from "../types/core";
import { IconChats, IconUser } from "./Icons";

interface SidebarModeSwitchProps {
  activeTab: DirtyBoxTab;
  onSelectTab: (tab: DirtyBoxTab) => void;
}

export function SidebarModeSwitch({ activeTab, onSelectTab }: SidebarModeSwitchProps) {
  const homiesRef = useRef<HTMLButtonElement>(null);
  const chatsRef = useRef<HTMLButtonElement>(null);

  const activateAndFocus = (tab: DirtyBoxTab) => {
    onSelectTab(tab);
    if (tab === "homies") {
      homiesRef.current?.focus();
    } else {
      chatsRef.current?.focus();
    }
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      activateAndFocus(activeTab === "homies" ? "chats" : "homies");
    } else if (e.key === "Home") {
      e.preventDefault();
      activateAndFocus("homies");
    } else if (e.key === "End") {
      e.preventDefault();
      activateAndFocus("chats");
    }
  };

  return (
    <div className="sidebar-mode-dock" data-no-drag>
      <div
        className="segmented-bar sidebar-mode-bar"
        role="tablist"
        aria-label="Conversations and agents"
      >
        <button
          ref={homiesRef}
          type="button"
          role="tab"
          aria-selected={activeTab === "homies"}
          className={
            activeTab === "homies"
              ? "segmented-item sidebar-mode-tab active"
              : "segmented-item sidebar-mode-tab"
          }
          onClick={() => onSelectTab("homies")}
          onKeyDown={handleKeyDown}
        >
          <IconUser size={13} />
          <span>Homies</span>
        </button>
        <button
          ref={chatsRef}
          type="button"
          role="tab"
          aria-selected={activeTab === "chats"}
          className={
            activeTab === "chats"
              ? "segmented-item sidebar-mode-tab active"
              : "segmented-item sidebar-mode-tab"
          }
          onClick={() => onSelectTab("chats")}
          onKeyDown={handleKeyDown}
        >
          <IconChats size={13} />
          <span>Chats</span>
        </button>
      </div>
    </div>
  );
}
