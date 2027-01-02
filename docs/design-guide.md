# Kodrik design guide

[Interactive examples](design-guide.html) · [Horizon interaction design](horizon-design.md)

Kodrik is a conversation partner. Give the exchange more space than the controls. When a task finishes, the reader should see the result first, then a way to continue, and only then the details of how it ran.

This guide describes the intended design, not a list of shipped features. Open `docs/design-guide.html` in a browser from a local checkout. The examples use local fonts and sample content. They do not connect to a chat or run commands.

## Layout and rhythm

Center the conversation in a column about 670 px wide. Leave 12 px on each side in Horizon. The guide itself uses 20 px page margins. Align the main and thread headers on the same vertical centerline. The page scrolls vertically; wide tables and code scroll inside their own bounds.

Use proximity before adding a border. For example, a delivery error sits directly above the composer. A command approval needs a distinct surface because the user is deciding whether to act.

| Space | Relationship |
| --- | --- |
| 4 px | Status to its field, caption to its value |
| 8 px | Icon to label, adjacent actions |
| 12 px | Compact padding, code inset |
| 16 px | Standard padding, related paragraphs |
| 20 px | Guide page gutter |
| 24 px | Related groups outside the conversation |
| 32 px | Sections |
| 48 px | Major breaks in a long view |

Conversation spacing follows the available height instead of the fixed scale. Use `clamp(22px, 4.4vh, 48px)` between messages. In chat panes up to 780 px wide, keep the gap at 22 px. Do not apply this gap between paragraphs of a single reply.

Use 5 px corners for inline code, 12 px for code blocks, 20 px for dialogs and 23 px for messages and approvals. Use circles for icon buttons and rounded ends for the compact composer. Keep the corner radius stable when it grows.

## Type and icons

| Role | Face | Size / weight |
| --- | --- | --- |
| Page title | Medeo Sans | 22 / 600 |
| Section heading | Medeo Sans | 18 / 600 |
| User message | Medeo Sans | 16 / 400 in wide panes, 15 / 400 up to 780 px; line height 1.53 |
| Assistant reply | Medeo Sans | 17 / 400 in wide panes, 16 / 400 up to 780 px; line height 1.53 |
| Approval buttons | Medeo Sans | 14 / 500 |
| Guide navigation | Medeo Sans | 16 / 500 |
| Supporting text | Medeo Sans | 14 / 400 |
| Code | Medeo Mono | 14 / 400 |
| Time, status and code header | Medeo Sans | 13 / 400 |

Sizes are in CSS pixels at default zoom. Allow text enlargement. Use outline icons with rounded ends and consistent optical weight (2 units on a 24-unit grid). Use 16 px inline, 20 px for actions and 24 px for prominent controls. A smaller glyph still needs a 44 × 44 px touch target. Give icon-only buttons accessible names. The animated face represents the speaker, not a control.

## Color by role

Start with the system appearance. Choose System, Light or Dark in the conversation menu. System follows device appearance; a manual choice stays in this browser. Pair each foreground with its actual surface, not just the page background.

| Role | Horizon Dark | Horizon Light |
| --- | --- | --- |
| Page | `#161616` | `#eff1f5` |
| Code block | `#191919` | `#dce0e7` |
| Composer | `#252525` | `#e6e9ef` |
| Assistant message | `#252525` | `#e6e9ef` |
| User message | `#3e639e` | `#d6dfea` |
| Subtle separator | `#444444` | `#bcc0cc` |
| Text | `#fafafa` | `#4c4f69` |
| Supporting text | `#bbbbbb` | `#5c5f77` |
| Links | `#cccccc` | `#195add` |
| Send and Allow | `#fafafa` | `#4c4f69` |
| Composer focus border | `#909090` | `#80838e` |
| Code keywords | `#cba6f7` | `#7930dc` |
| Code strings | `#a6e3a1` | `#2e6d18` |

Send and Allow use the page color for the foreground. On hover, change only the fill: `#cccccc` in dark mode and `#5c5f77` in light mode. Reserve bright blue for links in light mode.

Use text rather than color alone to convey delivery status. For normal text aim for at least 4.5:1 contrast, and 3:1 for large text and essential control shapes. Darken light-theme action text on tinted surfaces if necessary. Keep keyboard focus visible.

## Component rules

[See each component with an example](design-guide.html#elements).

- **Messages.** Place the user's text in a right-aligned blue-tinted bubble with 9 px vertical and 16 px horizontal padding. Place the assistant’s reply, code and thread link together in a left-aligned bubble (86% maximum width, 23 px radius, 11 px vertical and 16 px horizontal padding). Keep timestamps quiet. Follow new output only at the bottom; otherwise preserve the reading position and offer a jump to the latest message.
- **Threads.** Pair a 14 px icon with a 13 px title, separated by 4 px. Keep the 13 px status visible and truncate long titles with an ellipsis. Preserve a 44 px touch target. Open at the latest message unless following a search result. Closing a panel does not stop work. A follow-up continues the same thread, even after completion.
- **Code.** Use a darker background than the surrounding reply in both themes. Put the language on the left and Copy code on the right. Omit the label for untagged code. Preserve whitespace and copy only the source. Never execute markup from a message.
- **Composer.** Use + to attach files. Select a preview to remove it. Hide Send until there is text or an attachment. Replace the arrow with Stop while a response is running. Keep it above the keyboard and safe area. Grow to one third of the usable height, then scroll inside. Preserve separate drafts and attachments. Desktop Enter sends, Shift+Enter inserts a newline. Mobile Return inserts a newline. Never submit while composing with an IME.
- **Delivery.** Center a short, unboxed status above the composer. Place Retry beside a failure. Keep the draft and avoid silently resending an uncertain action.
- **Approval.** Match the borderless assistant bubble, including its padding and width limit. Ask “Can I go ahead?” with a circled question mark for standalone actions or the branch icon for threads. Underline the regular-weight title on hover and keyboard focus. Write in the first person. Name the action, target and consequence before the decision. Explain uncertainty in plain language instead of repeating an audit message. Show only the agent’s explanation, never the raw audit reason. Put the device name, exact command, arguments and working directory under “More details”. Expand it by default if there is no description. Make refusal as easy to find as approval. Match Allow to the fill and foreground of Send in both themes. Keep Deny outlined. Place Allow first. Give both buttons 24 px corners, 18 px horizontal padding and an 8 px gap. Disable both while sending, then collapse the card and show the result.
- **Menus.** Align icons, labels and current values. Put Language and Theme in the conversation menu. Escape closes only the top layer and returns focus to its trigger. No action depends on hover.

## Kodrik in the conversation

Place one 56 px Kodrik avatar 8 px from the left edge of the latest reply. Overlap its lower edge by 20 px and reserve 22 px of bottom padding so links remain clear. Reserve space so a blink, a change of expression or a new message never shifts the text. Keep idle motion subtle. During a reply, follow the speaker’s expression; return gently to rest when the reply ends. Show progress and errors in text independently of the face.

The [example](design-guide.html) illustrates idle motion only. See [Horizon’s character behavior](horizon-design.md#blob-is-the-speaker-not-a-button) for the full interaction model.

## Language and movement

Use sentence case and short verbs. Prefer “Could not send. Retry” to “An error occurred while sending your message.” Localize labels, accessible names, dates, times and errors together. Keep language names in their own language. Switching languages or themes must not rewrite messages, code or drafts.

Allow 80–120 ms for a press, 120–160 ms for a hover, 180 ms for a menu, 240 ms for a panel and 200–300 ms for state changes. Avoid shifting the reading position. With reduced motion, show the final state immediately and keep feedback available as text.

## Reviewing a screen

Try a narrow phone and a wide window in both themes and languages. Enlarge text, navigate by keyboard, and test with reduced motion. Check a long thread title, a wide code line, a failed delivery and an open draft. A reader should be able to recover from each interruption without losing their place or repeating an action.
