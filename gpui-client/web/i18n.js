const storageKey='kodrik.horizon.language'
export let language='ru'
try { if(localStorage.getItem(storageKey)==='en') language='en' } catch {}
export function setLanguage(next) {
  language=next==='en'?'en':'ru'
  try { localStorage.setItem(storageKey,language) } catch {}
  window.dispatchEvent(new Event('horizon-language'))
}

// Russian source strings are the fallback. Only UI strings, never chat content.
export function t(source) {
  return language==='en' ? english.get(source)??source : source
}
const english=new Map(Object.entries({
  'Подтверждение действий':'Action approvals', 'Только просмотр':'Read only', 'Всегда спрашивать':'Always ask',
  'Автоматически':'Automatic', 'Полное доверие':'Full trust',
  'Не удалось проверить режим. Откройте меню снова.':'Could not verify the setting. Reopen the menu.',
  'Кодрик сможет выполнять действия без подтверждения в основном чате и всех его ветках. Включить полное доверие?':'Kodrik will be able to act without confirmation in the main chat and all its threads. Enable full trust?',
  'Язык':'Language', 'Тема':'Theme', 'Системная':'System', 'Светлая':'Light', 'Тёмная':'Dark',
  'Кодрик':'Kodrik', 'Горизонт · Кодрик':'Horizon · Kodrik',
  'Действия с перепиской':'Chat actions', 'Диалог':'Conversation',
  'Скопировать ответ':'Copy response', 'Сохранить диалог':'Save conversation', 'Сохранить ветку':'Save thread',
  'Ответ скопирован':'Response copied', 'Не удалось скопировать ответ':'Could not copy response',
  'Ветка.txt':'Thread.txt', 'Диалог с Кодриком.txt':'Conversation with Kodrik.txt',
  'Копировать код':'Copy code', 'Скопировано':'Copied', 'Не удалось скопировать':'Could not copy',
  'Изображение':'Image', 'Вы':'You', 'Сабагент':'Subagent',
  'Написать сообщение':'Write a message', 'Сообщение':'Message', 'Написать Кодрику':'Message Kodrik',
  'Прикрепить файлы':'Attach files', 'Убрать: ':'Remove: ', 'Отправить':'Send',
  'Остановить ответ':'Stop response', 'Не удалось остановить ответ. Попробуйте снова.':'Could not stop the response. Try again.',
  'Поиск':'Search', 'Поиск по диалогу и веткам':'Search conversation and threads', 'Поиск сообщений':'Search messages',
  'Ещё результаты':'More results', 'Найдено: ':'Results: ', 'Загрузка веток…':'Loading threads…',
  'Поиск неполный. Откройте поиск снова.':'Incomplete results. Reopen search to try again.',
  'Новое сообщение ↓':'New message ↓', 'Новое сообщение':'New message',
  'Не удалось отметить прочитанным.':'Could not mark as read.', 'Повторить':'Retry',
  'Сегодня':'Today', 'Вчера':'Yesterday', 'Загрузить более ранние сообщения':'Load earlier messages',
  'Ветка':'Thread', 'Открыть ветку: ':'Open thread: ', 'Закрыть ветку':'Close thread',
  'Назад к диалогу: ':'Back to conversation: ', 'Ответить в ветке':'Reply in thread',
  'В ответ · ':'Replying to · ', ' · Только в веб-чате, не в Telegram':' · Web chat only, not Telegram',
  'Убрать цитату':'Remove quote', 'Enter — ответить на сообщение':'Press Enter to reply',
  'Кодрик отвечает…':'Kodrik is replying…', 'Кодрик ждёт ответа':'Kodrik is waiting for a reply',
  'Ошибка ответа':'Response failed', 'Ответ готов':'Response ready',
  'Нужно подтверждение':'Approval needed', 'Ждёт ответа':'Awaiting reply', 'В работе':'In progress',
  'Можно продолжить?':'Can I go ahead?', 'Подробнее':'More details', 'Устройство: ':'Device: ', 'Рабочая папка: ':'Working directory: ',
  'Разрешить':'Allow', 'Отклонить':'Deny', 'Разрешено':'Allowed', 'Отклонено':'Denied',
  'Запрос больше не активен':'Request expired', 'Отправка…':'Sending…',
  'Не удалось отправить решение. Попробуйте снова.':'Could not submit your decision. Try again.',
  'Требуется подтверждение: ':'Approval required: ', 'Свой ответ':'Your answer', 'Отправить ответ':'Submit answer',
  'Не удалось отправить ответ. Попробуйте снова.':'Could not submit your answer. Try again.',
  'Доступ закрыт. Войдите снова.':'Access denied. Sign in again.', 'Подключение…':'Connecting…',
  'Не удалось подключиться.':'Could not connect.', 'Диалог изменился. Обновите страницу.':'Conversation changed. Reload the page.',
  'Остановлено':'Stopped', 'Не удалось выполнить задачу.':'Task failed.', 'Ошибка':'Error', 'Готово':'Done',
  'Диалог недоступен.':'Conversation unavailable.', 'Нет связи. Не удалось обновить ленту.':'Offline. Could not refresh the conversation.',
  'Выполнено':'Completed', 'Выполняется':'Running', 'Без результата':'No result', 'Загрузка…':'Loading…',
  'Конфликт. Уточните задачу в ветке: ':'Conflict. Clarify the task in the thread: ',
  'Файл слишком большой: ':'File too large: ', 'Доставка не подтверждена: ':'Delivery not confirmed: ',
  'Повторить отправку':'Retry sending', 'Снять':'Dismiss',
  'Не удалось открыть Горизонт. Обновите страницу.':'Could not open Horizon. Reload the page.'
}))
