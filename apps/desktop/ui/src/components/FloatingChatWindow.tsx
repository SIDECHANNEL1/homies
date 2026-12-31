import type {
  ActiveCall,
  AppStateSnapshot,
  CoreCommand,
  IncomingCall,
  OutgoingCall,
  UnifiedConversationSummary,
  UnifiedMessage,
} from "../types/core";
import { CallHud } from "./CallHud";
import { CallSheet } from "./CallSheet";
import { ChatTimeline } from "./ChatTimeline";
import { NewChatModal } from "./NewChatModal";

interface FloatingChatWindowProps {
  snapshot: AppStateSnapshot;
  targetConvId: string;
  openConversation: UnifiedConversationSummary | null;
  isPendingComposition?: boolean;
  newChatOpen?: boolean;
  newChatInitialGatewayId?: string;
  newChatNotice?: string | null;
  replyTarget: UnifiedMessage | null;
  reasoningExpandedById: Record<string, boolean>;
  searchOpen: boolean;
  alwaysOnTop: boolean;
  bannerError: string | null;
  activeCall: ActiveCall | null;
  outgoingCall: OutgoingCall | null;
  incomingCall: IncomingCall | null;
  onCloseNewChat?: () => void;
  onToggleReasoning: (id: string, defaultOpen?: boolean) => void;
  onSetReplyTarget: (msg: UnifiedMessage | null) => void;
  onOpenSearch: () => void;
  onCloseSearch: () => void;
  onStartCall: (conv: UnifiedConversationSummary) => void;
  onDismissError: () => void;
  onToggleAlwaysOnTop: () => void;
  onFocusMainWindow: () => void;
  onToggleMute: () => void;
  onToggleSpeaker: () => void;
  onEndCall: () => void;
  onCancelOutgoing: () => void;
  onAcceptCall: () => void;
  onDeclineCall: () => void;
  onDispatch: (command: CoreCommand) => Promise<void>;
  onDispatchStrict?: (command: CoreCommand) => Promise<void>;
}

export function FloatingChatWindow({
  snapshot,
  targetConvId,
  openConversation,
  isPendingComposition = false,
  newChatOpen = false,
  newChatInitialGatewayId,
  newChatNotice = null,
  replyTarget,
  reasoningExpandedById,
  searchOpen,
  alwaysOnTop,
  bannerError,
  activeCall,
  outgoingCall,
  incomingCall,
  onCloseNewChat,
  onToggleReasoning,
  onSetReplyTarget,
  onOpenSearch,
  onCloseSearch,
  onStartCall,
  onDismissError,
  onToggleAlwaysOnTop,
  onFocusMainWindow,
  onToggleMute,
  onToggleSpeaker,
  onEndCall,
  onCancelOutgoing,
  onAcceptCall,
  onDeclineCall,
  onDispatch,
  onDispatchStrict,
}: FloatingChatWindowProps) {
  const showLoadedMessages =
    !isPendingComposition && snapshot.open_conversation_id === targetConvId;

  return (
    <div className="floating-chat-shell" data-testid="floating-chat-window">
      <ChatTimeline
        conversation={openConversation}
        gateways={snapshot.gateways}
        messages={showLoadedMessages ? snapshot.open_messages : []}
        hasMoreHistory={showLoadedMessages ? snapshot.open_has_more : false}
        streamingThinking={showLoadedMessages ? snapshot.open_streaming_thinking : ""}
        streamingText={showLoadedMessages ? snapshot.open_streaming_text : ""}
        toolEvents={showLoadedMessages ? snapshot.open_tool_events : []}
        waitingItems={isPendingComposition ? [] : snapshot.waiting_items}
        replyTarget={replyTarget}
        reasoningExpandedById={reasoningExpandedById}
        onToggleReasoning={onToggleReasoning}
        onSetReplyTarget={onSetReplyTarget}
        searchOpen={searchOpen}
        paletteOpen={false}
        modalOpen={Boolean(incomingCall) || newChatOpen}
        onOpenSearch={onOpenSearch}
        onCloseSearch={onCloseSearch}
        inspectorOpen={false}
        onToggleInspector={() => {}}
        onStartCall={onStartCall}
        bannerError={bannerError}
        onDismissError={onDismissError}
        isFloatingWindow
        alwaysOnTop={alwaysOnTop}
        onToggleAlwaysOnTop={onToggleAlwaysOnTop}
        onFocusMainWindow={onFocusMainWindow}
        onDispatch={onDispatch}
        onDispatchStrict={onDispatchStrict}
      />
      <CallHud
        call={activeCall}
        outgoingCall={outgoingCall}
        onToggleMute={onToggleMute}
        onToggleSpeaker={onToggleSpeaker}
        onEnd={onEndCall}
        onCancelOutgoing={onCancelOutgoing}
      />
      <CallSheet
        call={incomingCall}
        onAccept={onAcceptCall}
        onDecline={onDeclineCall}
      />
      <NewChatModal
        open={newChatOpen}
        gateways={snapshot.gateways}
        initialGatewayId={newChatInitialGatewayId}
        notice={newChatNotice}
        onClose={() => onCloseNewChat?.()}
        onDispatch={onDispatchStrict ?? onDispatch}
      />
    </div>
  );
}
