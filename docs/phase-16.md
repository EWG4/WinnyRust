# Phase 16: the whole Microsoft Store, and explorer.exe for a while

## Store (`rs-apps/src/store/`)

- `catalog.rs` asks two places of Microsoft, without signing in:
  - `store.exe --format jsonl`, the command line of the Microsoft Store: ranked lists, categories,
    discounts, Game Pass, search, details, screenshots, similar products.
  - `displaycatalog.mp.microsoft.com`: the price before a discount, ratings, large pictures. This one
    is not documented. Without it, the Store still works with fewer pictures and no old prices.
- Prices are those of the region set in Windows. Lists are kept for 30 minutes and pictures for 30 days
  in `%LOCALAPPDATA%\rs-shell\cache\store`.
- `shop.rs` draws the pages: Home, Apps, Games, Deals, search, product. A row asks for its products
  only when one gets there, and pictures only load when they are seen.
- Free: installed with winget. Paid: bought on Microsoft's website or in the Microsoft Store app.
- Programs from winget get the picture of the same program in the Store, if there is one.

## explorer.exe for a while (`rs-shell-boot/src/borrow.rs`)

- `--borrow-explorer [WHAT]`: rs-shell stops, explorer.exe becomes the shell, and our bar runs beside
  it with a button to come back. `--come-back` ends that.
- The registry value is gone only while explorer.exe starts, so the next sign-in is rs-shell again. If
  anything fails in between, explorer.exe stays.
- explorer.exe would start the startup programs again. The key by which it knows that they have run
  (`SessionInfo\<n>\StartupHasBeenRun`, not documented) is set first.
- Coming back closes the windows of apps that need explorer.exe, then explorer.exe itself through the
  Restart Manager. Its folder windows close with it. Other programs stay open.

340 tests.
