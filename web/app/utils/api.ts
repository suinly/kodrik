import type {BrowserContext} from './browser-tab'
import {LocalizedError} from './i18n.ts'
import {locale,t} from './i18n.ts'
const config = JSON.parse(document.getElementById('kodrik-config')!.textContent!);
export const base = new URL(config.prefix, window.location.href);
export const endpoint = (path: string) => new URL(`api/chat/${path}`, base).toString();
export const login = () => new URL(`auth/login?return_to=${encodeURIComponent(window.location.pathname+window.location.search)}`, base).toString();
// Snapshot attachment paths are relative to the original chat directory.
export const attachmentUrl = (url?: string) => url ? new URL(url, new URL('chat/', base)).href : undefined;

export class AuthenticationError extends Error {}
export class ConversationNotFoundError extends Error {}
export const messageOf = (error: unknown) => error instanceof TypeError ? t('Не удалось подключиться к серверу.') : error instanceof LocalizedError ? error.localizedMessage() : error instanceof Error ? t(error.message) : t("Не удалось подключиться к серверу.");

export type Conversation = { id: string; root_id?:string; parent_id?:string|null; title: string; title_default?:boolean; title_pending?: boolean; pinned?:boolean; busy: boolean; unread:boolean; unread_session_id:string|null; updated_at: string | null; snippet?:string|null; match_message?:string|null;webhook?:{id:string;name:string}|null;subagent?:boolean };
export type PublishedPage = {slug: string; title: string; url: string; visibility: 'private' | 'public'; document: boolean};
export type ConversationDraft = { text: string; files: File[]; missingFiles: string[]; revision: number; model?:string|null; pendingFiles?: {id:string;files:File[]} };
export type ToolOrigin = {label:string;project_root:string;environment:{connection_id:string;generation:string};tool_id:string};
export type FilePart = { type: 'file'; filename: string; genericLabel?:'photo'|'tool-image'; genericIndex?:number; mediaType: string; url?: string; origin?:ToolOrigin };
export type MessagePart =
  | { type: 'text'; text: string;format?:'code' }
  | FilePart
  | { type: 'dynamic-tool'; toolCallId: string; toolName: string; state: string; input: unknown; output?: unknown; liveOutput?:{stdout:string;stderr:string}; errorText?: string; images?:FilePart[]; origin?:ToolOrigin; attachment_saved?:boolean };
export type ChatMessage = { id: string; role: 'user' | 'assistant'; parts: MessagePart[]; associative_recall?: string[]; browser_context?:BrowserContext|null; created_at?:string|null; versions?:string[]; version?:number };
export type Subagent = {id:string;task:string;status:'running'|'completed'|'stopped'|'failed'|'interrupted';result:string|null;error:string|null;model?:string|null;profile_name?:string;cancel_requested?:boolean;token_usage?:TokenUsage|null;cost?:CostTotal|null};
export type CommandAuditMode = 'trusted'|'review'|'ask'|'read_only';
export type CommandAuditChange = {id:number;before_message:number;created_at:string;from:CommandAuditMode;to:CommandAuditMode};
export type RegisteredDevice = {id:string;label:string;expires_at:number};
export type EnvironmentStatus = {session_id:string;environment?:{connection_id:string;generation:string}|null;label:string;project_root:string;state:string;reason?:string|null};
export type CommandApproval = {id:string;run_id:string;call_id:string;tool_name?:string;arguments_json?:string;target?:{tool_kind:string;environment:{connection_id:string;generation:string};project_root:string;label?:string};cmd:string;workdir:string|null;reason:string;reason_code?:string;description?:string;description_ru?:string};

export async function checkedFetch(input: RequestInfo | URL, init?: RequestInit) {
  const headers=new Headers(init?.headers);
  headers.set('Accept-Language',locale.value);
  const response = await fetch(input, {...init,headers});
  if (!response.ok) {
    if (response.status === 401) throw new AuthenticationError(t("Сессия истекла. Войдите снова."));
    if (response.status === 404) throw new ConversationNotFoundError(t("Диалог удалён или не найден."));
    if (response.status === 409) {
      const detail=await response.json().catch(()=>null);
      if(detail?.error==='Command approval is no longer pending') throw new Error(t('Подтверждение команды больше не ожидается. Обновите историю.'));
      throw new Error(detail?.error==='Resume the queue in its original interface' ? t("Продолжите ожидающую очередь в исходном интерфейсе Telegram или CLI.") : t("Этот диалог ещё выполняется. Дождитесь завершения или остановите его."));
    }
    if (response.status === 429) {
      const detail=await response.json().catch(()=>null);
      if(detail?.error==='Too many password attempts') throw new Error(t('Слишком много попыток смены пароля. Подождите минуту.'));
      throw new Error(detail?.error==='Inbox queue is full' ? t("Очередь сообщений заполнена. Дождитесь выполнения предыдущих сообщений.") : t("Слишком много активных диалогов. Попробуйте позже."));
    }
    if (response.status === 413) throw new Error(t("Слишком большой файл или сообщение. Фото — до 20 MiB, файл — до 20 MB, суммарно — до 250 MB."));
    if (response.status === 400) {
      const detail = await response.json().catch(() => null);
      throw new Error(t(detail?.error || 'Проверьте текст, формат и размер вложений.'));
    }
    throw new Error(t("Не удалось выполнить запрос ({0}). Обновите историю перед повторной отправкой.", response.status));
  }
  return response;
}

export async function api<T>(path: string, method = 'GET', body?:unknown): Promise<T> {
  const response = await checkedFetch(endpoint(path), { method, ...(body===undefined?{}:{headers:{'Content-Type':'application/json'},body:JSON.stringify(body)}) });
  if (response.status === 202 || response.status === 204) return undefined as T;
  return response.json();
}

export type RequestStatus = { status: 'Queued' | 'Running' | 'Done' | 'Cancelled' | 'Unanswered'; blocked_reason: string | null };
export async function requestStatus(conversation: string, request: string): Promise<RequestStatus | null> {
  const response = await fetch(endpoint(`sessions/${conversation}/requests/${request}`),{headers:{'Accept-Language':locale.value}});
  if (response.status === 404) return null;
  if (response.status === 401) throw new AuthenticationError(t("Сессия истекла. Войдите снова."));
  if (!response.ok) throw new Error(t("Не удалось проверить отправку. Повторите проверку позже."));
  return response.json();
}


export type CompactionProgress = {
  completed_tokens: number; total_tokens: number;
  completed_chunks: number; total_chunks: number; model_calls: number;
  started_at: string; request_started_at: string | null; finished_at: string | null;
  background: boolean; before_tokens: number; after_tokens: number | null;
};
export type Compaction = {
  status: 'preparing' | 'ready' | 'applied' | 'stale' | 'failed' | 'cancelled';
  progress?: CompactionProgress | null;
};
export type TokenUsage = {
  input_tokens:number;output_tokens:number|null;cached_tokens:number|null;
  total_tokens:number|null;requests:number;partial:boolean;
};
export type CostTotal = {total_usd:number;partial:boolean};
export type ModelCall = {id:string;model:string;kind:string;cost_usd:number|null;run_id?:string|null};
export type SessionCost = CostTotal & {calls:ModelCall[];models?: (CostTotal & {model:string;count:number})[]};
export type Snapshot = {
  model?: string | null;
  model_override?: string | null;
  type: 'snapshot'; session_id: string; run_id: string | null; revision: number;
  read_revision?: string | null;
  token_usage?: TokenUsage | null;
  session_cost?: SessionCost;
  run_cost?: Pick<SessionCost,'total_usd'|'partial'> | null;
  context_tokens?: number | null;
  context_limit?: number | null;
  context_compaction_threshold?: number | null;
  environment?: EnvironmentStatus | null;
  environment_revision?: number;
  title?: string;
  title_default?: boolean;
  titles_revision?: number;
  title_pending?: boolean;
  messages: ChatMessage[]; busy: boolean; cancel_requested: boolean;
  subagents?: Subagent[];
  command_approvals?: CommandApproval[];
  pending_question?: { id: string; prompt: string; options: string[] } | null;
  async_questions?: { id: string; prompt: string; options: string[] }[];
  command_audit_mode?: CommandAuditMode;
  command_audit_changes?: CommandAuditChange[];
  phase: string | { Failed?: { reason: string }; Parked?: { reason: string }; EnvironmentPaused?: { reason: string } } | null;
  blocked_reason: string | null;
  live: { current: Partial | null; interrupted: Partial | null };
  plan: { explanation?: string; plan: { step: string; status: string }[] } | null;
  queued: { id: string; text: string;browser_context?:BrowserContext|null; files?: string[]; photos?: number; webhook?: boolean }[];
  compaction?: Compaction | null;
};
type Partial = { preview?: string; attempt: number; text: string; status: 'Active' | 'Ready' | 'Interrupted' | 'Committed' };

// Snapshots replace canonical messages; the SDK's append-only UIMessageChunk stream cannot do this.
export async function watchSnapshots(conversation: string, signal: AbortSignal, receive: (snapshot: Snapshot) => void) {
  const response = await checkedFetch(endpoint(`sessions/${conversation}/events`), { signal });
  if (!response.body) throw new Error(t("Пустой поток состояния"));
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  let buffer = '';
  try {
    for (;;) {
      const { value, done } = await reader.read();
      if (done) throw new Error(t("Соединение закрыто"));
      buffer += value;
      let boundary;
      while ((boundary = buffer.indexOf('\n\n')) >= 0) {
        const frame = buffer.slice(0, boundary); buffer = buffer.slice(boundary + 2);
        const data = frame.split('\n').filter(line => line.startsWith('data:')).map(line => line.slice(5).trimStart()).join('\n');
        if (data) receive(JSON.parse(data) as Snapshot);
      }
    }
  } finally { await reader.cancel().catch(() => {}); reader.releaseLock(); }
}

export function backoff(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise(resolve => {
    const finish = () => { clearTimeout(timer); signal.removeEventListener('abort', finish); resolve(); };
    const timer = setTimeout(finish, ms);
    signal.addEventListener('abort', finish, { once: true });
    if (signal.aborted) finish();
  });
}
