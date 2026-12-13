# Independent bars and window layouts

Open **Settings → Automations → Independent bars and windows**. Click **Edit bars** and **+ Bar**. Choose the display, edge, size, glass, width and hiding policy. When both bars request the same horizontal edge, Lucent puts the extra bar on the opposite edge. The regular bar keeps its Start button, tray and taskbar reservation.

Use the widget search to add content. Drag a widget to another row to reorder it, or use the arrow buttons. The lower area shows the primary bar's widgets. Drag one to **Drop on extra bar**, or drag from the extra bar to **Drop on primary bar**. Click **Apply** to save both layouts together. Use **Cancel** to discard the draft. Built-in Start and the tray belong to the regular bar. The primary app strip is also excluded from transfer.

The first version supports one extra bar per display with a regular Lucent bar. Turn on the existing **dock on all screens** preference to set up additional displays. A disconnected display's named configuration stays in the document and returns with that display. It does not fall back to a random display.

## JSON

Use **Export JSON** to save just the additional bars. **Import JSON** opens a draft you can edit before replacing the current additional bars. The main layout is edited in Lucent. The JSON excludes it. Use a unique ID for each bar and each widget instance. Use **primary** to follow the primary Lucent bar or the display name shown in the editor to target a particular display. A display-specific entry takes precedence over **primary** on that display.

See [a sample document](independent-bars.example.json). Version 1 supports up to eight entries and sixteen widgets per bar. Widget IDs and spans use Lucent's existing catalog. JSON files are limited to 256 KiB. Invalid layouts stay in the editor and cannot be applied.

Each extra bar can use the regular bar's Liquid Glass capture on its display, with a separate crop and surface. The **Transparent** option disables that crop and clears the bar background. If the regular bar uses a flat theme, snapshot mode is on, or live capture is disabled for that display, the extra bar uses the theme surface. A hidden extra bar unregisters its crop. The existing worker can keep capturing a visible extra bar even while the regular bar hides.

## Window layouts

Choose one of the four slots and click **Capture**. The slot stores up to 32 open, titled application windows, their application identities, window titles, display names, restored bounds and maximized state. To reuse a layout, open the apps you need and click **Restore**. Click **Undo** to return windows moved by the previous operation to their previous positions. An undo snapshot lasts until Lucent closes.

Lucent matches by app and exact title first. If the title changed, it moves the window only when one unmatched saved window and one unmatched open window remain for that app. Missing, ambiguous or minimized windows are skipped. When a display is absent, Lucent fits the bounds to the current primary display. Windows may refuse some requests, such as those targeting a higher-privilege app. The status reports how many move requests were sent and how many windows were skipped.

## Validation

Run `cargo test --locked --workspace --exclude glyphon`. On a two-screen machine, add an extra bar on both displays, test Liquid Glass on each, unplug and reconnect a display, and check fullscreen behavior and Explorer's reserved work area. Save and restore a window layout with mixed DPI, then test a missing display and Undo.

[Liquid Glass CPU, RAM and VRAM measurements](independent-bars-benchmark.md).
