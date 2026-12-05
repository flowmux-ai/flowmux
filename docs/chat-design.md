<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Chat tab design rules

The chat tab's look comes from one stylesheet,
`crates/flowmux/src/ui/chat_pane/chat.css`, and a small set of tokens that
`crates/flowmux/src/theme.rs` (`CHAT_TOKENS`) fills in. A unit test rejects raw
radii, text sizes, `alpha()`/`mix()` calls and hex colors in the stylesheet, so
a new value is a new token, added here and there together.

## Tokens

| Token | Value | Use |
|---|---|---|
| `$radius-xs` | 3px | Rail marks |
| `$radius-s` | 8px | Rows, chips, small popups |
| `$radius-m` | 12px | Message bubbles, answer cards, the command menu |
| `$radius-l` | 16px | The composer |
| `$radius-pill` | 99px | Badges |
| `$line` | text color at 14% | Borders and dividers |
| `$line-strong` | text color at 28% | Quote bars, rail marks |
| `$surface-1` | text color at 4.5% | Resting fills: composer, answer card, table heading |
| `$surface-2` | text color at 9% | Raised fills: the user's message, paste chips, badges |
| `$accent-tint` | accent at 18% | Selection, drop target, Flowmux commands |
| `$skill`, `$skill-tint` | violet, and violet at 16% | Skill badges |
| `$shadow-s`, `$shadow-l` | | A hover preview; a floating menu |
| `$text-body` | 1em | Commands and code, which libadwaita would size apart from the chat |
| `$text-h1`, `$text-h2`, `$text-h3` | 1.29em, 1.14em, 1.07em | Headings in an answer |
| `$text-small` | 0.85em | Badges and captions |
| `$text-tiny` | 8px | The rail's gap marker only |
| `$faint` | computed | Secondary text |

Lines and fills are the text color at a low opacity, so they follow every theme
and custom chat background without a color of their own.

## Text

- Body text is the base size: 100% in **Options → Chat → Text size**, times the
  chat's own zoom (Primary+Plus, Primary+Minus, Primary+0). Use a `$text-*`
  step for anything else; do not add sizes.
- Secondary text uses `$faint`, or the `dim-label` class, which the stylesheet
  maps to `$faint`. It is the text color at 72%, raised per theme until it
  keeps a 4.5:1 contrast with the chat's background. A unit test checks every
  preset.
- Do not fade text with `opacity`. `opacity` is for a whole control that is at
  rest, such as the turn rail.
- Monospace text uses `$text-body`, so commands and code blocks follow the
  chat's text size instead of libadwaita's fixed monospace size.
- State colors come from libadwaita: `@accent_color`, `@warning_color`,
  `@error_color`, and the `warning`, `error` and `success` classes.

## Layout

- The conversation uses the pane's full width; only the composer is clamped.
- Above the composer, from the top: the dock (a waiting request, then the
  turn's plan), a notice, pasted attachments, the composer, its controls.
  Add nothing between the composer and its controls.
- The dock is the one place that repeats something from the conversation. It
  holds what needs the user now. A lone permission request can be allowed
  there only when the dock shows all of its command or input; a longer one,
  a question, or several requests have **Show**.
- Popups over the conversation (command menu, rail preview) use the popover
  colors and a `$shadow-*`, never a `$surface-*` fill.
- A narrow pane ellipsizes one-line labels and wraps everything else; it never
  scrolls sideways.
