# Relay Desktop Design System

Relay is a lightweight, plugin-first, human-in-the-loop workflow workbench for macOS (`nsh 0.7.2`, TSX + `nsh-shadcn`).

## Visual Language

- **Direction**: Quiet, minimal desktop workbench inspired by Linear and Raycast. Neutral Zinc surfaces, 1pt hairline boundaries, restrained indigo accent (`primary`) reserved for primary commits and active highlights, and semantic status colors paired with icons and text labels (never color alone).
- **Target platform**: macOS desktop (`platform.os === "macos"`), English UI copy in sentence case.
- **Window chrome**: Hidden system title bar (`titleBar: { style: "hidden", height: 44, controlsOffset: { x: 15, y: 15 } }`), default `1240×820`, minimum `920×600`, bounds restored across launches.
- **Appearances**: `System` (default), `Light`, and `Dark`, switched natively via `setColorScheme(...)`.
- **Icons**: Single SVG icon family (Lucide, 1.75–2pt stroke) rendered through `src/ui/Icon.tsx` with theme token `tintColor`. No text characters or emoji used as GUI icons.

## Semantic Tokens (`nsh.json` `"theme"`)

All presentation colors come from theme tokens—no raw hex, RGBA, HSLA, or palette classes in app code.

| Role | Purpose | Light | Dark |
| --- | --- | --- | --- |
| `background` / `foreground` | Primary work canvas and text | `#ffffff` / `#09090b` | `#09090b` / `#fafafa` |
| `card` / `card-foreground` | Step cards, config sections, empty-state card | `#ffffff` / `#09090b` | `#111114` / `#fafafa` |
| `popover` / `popover-foreground` | Menus, selects, dialogs, toasts | `#ffffff` / `#09090b` | `#141417` / `#fafafa` |
| `sidebar` / `sidebar-border` | Left navigation rail and divider | `#fafafa` / `#e4e4e7` | `#0c0c0f` / `#27272a` |
| `sidebar-accent` / `sidebar-accent-foreground` | Active and hovered sidebar item fill | `#f4f4f5` / `#09090b` | `#1f1f23` / `#fafafa` |
| `primary` / `primary-foreground` | Primary commit button, focus accent | `#4f46e5` / `#ffffff` | `#6366f1` / `#ffffff` |
| `muted` / `muted-foreground` | Subtle tracks, code surfaces, secondary metadata | `#f4f4f5` / `#71717a` | `#1c1c21` / `#a1a1aa` |
| `border` / `input` / `ring` | Hairlines, field outlines, focus rings | `#e4e4e7` / `#e4e4e7` / `#4f46e5` | `#27272a` / `#7c7c85` / `#6366f1` |
| `success` / `success-muted` | Ready, completed, healthy, connected | `#16a34a` / `#f0fdf4` | `#22c55e` / `#0e2618` |
| `warning` / `warning-muted` | Waiting approval, degraded, restart required | `#d97706` / `#fffbeb` | `#f59e0b` / `#2b200e` |
| `info` / `info-muted` | Running, starting, manual gate | `#2563eb` / `#eff6ff` | `#60a5fa` / `#132036` |
| `destructive` / `destructive-muted` | Failed, unknown error, destructive actions | `#dc2626` / `#fef2f2` | `#ef4444` / `#2c1215` |
| `radius` | Shared control and popup radius | `0.5rem` (8pt) | `0.5rem` (8pt) |

Form controls use `foreground` for entered and selected values, `muted-foreground` for placeholders, and `popover-foreground` for popup choices. In Dark mode, use `input` rather than the quieter `border` for field outlines; verify it against the surface and the shared control's tinted fill.

Shared outline and ghost buttons and dialog content supply `foreground` in Dark mode so labels and icons remain visible at rest. Keep primary and destructive colors, muted descriptions, and interaction states on their original variants.

## Layout & Alignment Spines

- **Sidebar**: Fixed `w-56` (`224pt`), collapsible via toolbar icon or `⌘\`. Top `44pt` drag region clears macOS traffic lights using `titleBar().left`. Selected items use surface fill and stronger foreground—no leading accent bars.
- **Top header band**: Shared `h-11` (`44pt`) band aligned across the sidebar and active workspace with a single bottom `border-b border-border` owner. Interactive items opt out of dragging (`desktop={{ windowDrag: false }}`).
- **Master–detail workspaces**: Workflows (`w-72` list + `flex-1` editor), Runs (`w-80` virtualized list + `flex-1` inspector), Instances (`w-80` list + `flex-1` editor), Plugins (`w-80` list + `flex-1` detail). Single `border-r border-border` hairline between panes.
- **Settings workspace**: The same page header as other destinations, with scrollable, full-width Connection, Relay proxy, and Appearance cards inset by `p-6`. The appearance control stays compact. Connection and proxy errors stay next to their respective controls.
- **Typography & spacing**: Platform UI font for prose and chrome, monospace (`font-mono`) for IDs, JSON payloads, template expressions, `when` conditions, and log lines. Comparable counts, timeouts, and step numbers use `tabular-nums`. Standard spacing steps (`gap-1`, `gap-2`, `gap-3`, `gap-4`, `gap-6`, `p-4`, `p-6`).
- **Text selection**: `selectable` only on copyable content (`CodeBlock`, logs, error details, full run/plugin IDs); controls and navigation rows keep the default arrow cursor.

## Motion Tokens

Defined in `src/ui/motion.ts` and honored across CSS transitions and `LayoutAnimation`:

| Token | Duration | Use |
| --- | --- | --- |
| `instant` | `120ms` | Hover washes, color changes, subtle icon tint transitions |
| `fast` | `180ms` | Press scale (`0.97`), focus rings, switch thumb glide, status changes |
| `base` | `240ms` | Layout animations (sidebar collapse, step card add/remove/reorder), tab content swap |
| `slow` | `360ms` | Dialog/popover reveal timing reference |

Every transition honors reduced motion (`motion-reduce:` classes and `!reduceMotion()` guards around `LayoutAnimation`).

## Motion Inventory

### `AppShell`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Sidebar nav item hover / press | `transition-colors duration-120` wash; subtle press fill (`active:bg-sidebar-accent`) | Instant color swap |
| Sidebar active destination changes, including Settings | Surface fill, stronger foreground and label weight; `transition-colors duration-120` on the row | Instant |
| Sidebar collapse / expand (`⌘\`) | `LayoutAnimation` (`base`, 240ms ease-out) via `animateNextLayout` | Instant layout change |
| Connection footer button press | `transition-colors duration-120`, press wash | Instant |
| Offline reconnect banner appear/dismiss | `LayoutAnimation` (`base`, 240ms) | Instant |
| Toast arrive / dismiss | Subtle border/opacity transition (`fast`, 180ms) | Instant |

### `RelaydCompatibilityPage`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Checking, upgrade notice, or workspace replaces the window content | Immediate swap; no overlay or delayed workspace mount | Same |
| Retry hover, press and focus | Shared `Button` wash and focus ring, `transition-colors duration-120` | Instant |
| Retry in progress or recheck error | Immediate disabled state and inline status text; no spinner or layout animation | Same |

### `SettingsPage`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Enter / leave Settings | Immediate desktop workspace swap; no overlay or page motion | Same |
| URL focus and button hover / press | Shared `Input` and `Button` hover and focus; press deepens the button wash | Instant |
| Appearance option hover, press and selection | Shared `ToggleGroup` focus and state styling; `transition-colors duration-180` on the options and the shared seam next to the selection | Instant |
| Save / reconnect, status and inline errors | Immediate busy label, disabled controls, status text and inline errors; no artificial loading motion | Same |
| Proxy address and save / retry controls | Shared `Input` focus and `Button` hover / press states; repaint using existing control transitions | Instant |
| Proxy load, retry, save and error | Show inline loading or error in place of unavailable data; preserve a typed address on save failure; update the restart reminder when saving succeeds | Same; no artificial loading motion |
| Proxy save response fails | Replace the editor with loading text while rereading; restore it from the response or show a retry without stale values | Same |

### `DashboardPage`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Refresh button press | Button press scale `0.97` (`fast`, 180ms) & hover wash (`instant`, 120ms) | No scale, instant fill |
| Quick-jump buttons hover / press | `transition-colors duration-120` hover wash, `active:scale-[0.97]` (`fast`, 180ms) | Instant fill, no scale |

### `WorkflowsPage`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Workflow row hover / select | `transition-colors duration-120` hover wash, `duration-180` selected fill | Instant |
| Add / remove / duplicate / reorder step card | `LayoutAnimation` (`base`, 240ms ease-out) | Instant |
| Trigger mode toggle (`Manual` / `Plugin trigger`) | `LayoutAnimation` (`base`, 240ms) + active tab color transition (`fast`) | Instant |
| Step `Auto` / `Manual` mode switch | `transition-colors duration-180` | Instant |
| Action & instance `Select` popup open/close | `nsh-shadcn` Select popup transition | Instant |
| Add, replace or remove conditions and rules | `LayoutAnimation` (`fast`, 180ms); the match control appears with the second rule | Instant layout |
| Condition fields, match mode, value source and false policy | App-owned Select and Input use semantic text, border and focus tokens; Select hover, press and popup fade use `fast`; `LayoutAnimation` (`fast`) when the value control changes | Instant |
| Variable picker in conditions and parameters | Same Select styling with native search, keyboard selection and dismissal; long trigger labels truncate without changing the control width | Instant |
| Condition add, replace and remove buttons | App-owned buttons use semantic foreground, hover and press fills, and `fast` transitions without changing their bounds | Instant |
| Shared schema field help and variable descriptions | Ghost help button uses the `instant` hover wash and shared Tooltip reveal; picker descriptions arrive with their rows, without extra motion | Instant |
| Insert or replace a parameter variable; save-time validation | Update the field or inline error immediately; no motion for typing, search results or validation text | Same |
| Run workflow dialog open/close | `nsh-shadcn` Dialog transition | Instant |
| Step toolbar icon buttons hover / press | `transition-colors duration-120`, `active:scale-[0.95]` | Instant, no scale |
| Save button press / saving state | `active:scale-[0.97]` (`fast`, 180ms), spinner replaces icon | Instant, spinner still shown |

### `RunsPage`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Status filter segment switch | `transition-colors duration-180` selected background | Instant |
| Run row hover / select (virtualized `List`) | `transition-colors duration-120` row wash (no per-cell motion objects) | Instant |
| Inspector tab switch (`Steps`/`Logs`/`Quick Actions`/`Context`) | `nsh-shadcn` Tabs selection transition (`fast`, 180ms) | Instant |
| Expand / collapse step config & output | `LayoutAnimation` (`fast`, 180ms) + chevron orientation swap | Instant |
| Confirm rerun of a failed or unknown step | Shared native `AlertDialog`; names the step and warns about repeated external actions for unknown outcomes | System behavior |
| Submit a confirmed rerun | Compact outline `Button` hover and focus (`instant`, 120ms); busy label, availability and status update immediately; request errors use the shared toast | Instant |
| Run becomes filtered; downstream steps become not run | Replace the text and icon in the existing status badge without moving the row; archiving leaves the downstream badges unchanged | Same |
| Waiting approval card appear / resolve | `LayoutAnimation` (`base`, 240ms) | Instant |
| Draft form ↔ Raw JSON toggle | `transition-colors duration-180` active segment | Instant |
| Live log lines appended over WebSocket | No per-line animation (high-frequency data stream) | No motion |
| Approve / Quick action / Archive buttons | `active:scale-[0.97]` (`fast`, 180ms), disabled opacity while busy | Instant, no scale |

### `InstancesPage`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Plugin filter `Select` open/close | `nsh-shadcn` Select popup transition | Instant |
| Instance row hover / select | `transition-colors duration-120` / `duration-180` | Instant |
| Enabled `Switch` toggle | Native `nsh-shadcn` Switch thumb translate + track color (`fast`, 180ms) | Instant |
| `oneOf` conditional fields appear/hide | `LayoutAnimation` (`fast`, 180ms) | Instant |
| Secret visibility eye button | `active:scale-[0.95]` (`fast`, 180ms), glyph swaps between `eye` / `eye-off` | Instant |
| Dynamic options loading | Spinner while `POST /api/instances/:id/options` runs | Static busy text/spinner |

### `PluginsPage`
| Change | Tool & Tokens | Reduced motion |
| --- | --- | --- |
| Restart-required banner appear | `LayoutAnimation` (`base`, 240ms) | Instant |
| Plugin row hover / select | `transition-colors duration-120` / `duration-180` | Instant |
| Plugin runtime status becomes available or unavailable | Update the existing badge text and icon immediately; show `Syncing` only during refresh, without a spinner | Same |
| Install plugin button / upload progress | `active:scale-[0.97]` (`fast`, 180ms), disabled + spinner during upload | Instant |
| Uninstall button & `AlertDialog` | Native macOS `AlertDialog` presentation | System behavior |
| Use Relay proxy switch | Shared `Switch` focus, track color and thumb glide; disable the switch while saving and move the thumb only when relayd confirms | Instant state change |
| Proxy load, retry, missing address and save feedback | Replace inline status text immediately; shared `Button` hover / press on retry; no extra card motion | Instant |
| Proxy preference save response fails | Hide the switch until the saved preference is reread; show an unconfirmed message if the value matches, or retry if the read fails | Same |
