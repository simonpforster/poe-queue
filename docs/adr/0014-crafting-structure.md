# ADR 0014: Structure of the Crafting Code

## Status

Accepted. Reorganises the code of ADR 0011 without changing behaviour.

## Context

ADR 0011 built one crafting process, the 21/20 gem by Vaal corruption, and its code grew around it: the odds maths, the buy price, the verdict and the gem recipe shared one domain file, and the use case, the ports and the page shared one file per layer. A second process would have meant copying the plumbing or untangling it first.

## Decision

Each layer separates what every process shares from what belongs to one process. The first process is `gem`.

| Layer | Shared | Per process |
|-------|--------|-------------|
| Domain, `crates/domain/src/crafting/` | `odds.rs`: `CraftEstimate::retry_until_success` (cost of attempts repeated until one succeeds, plus the unlucky case), `attempts_for_confidence`. `market.rs`: `typical_buy_price`. `verdict.rs`: `Verdict` | `gem.rs`: gem identity (`GemKind`, `GemTarget`), `CorruptionRecipe`, `CraftInputPrices` |
| Inbound ports, `crates/application/src/port/inbound/crafting/` | `mod.rs`: `CraftInput`, `BuyPrice`, `TradeProblem`, `TradeLookup`, `CraftServiceError` | `gem.rs`: `GemCraftView`, `CompareGemCraft`, `RefreshGemPrices` |
| Use cases, `crates/application/src/usecase/crafting/` | `prices.rs`: `CraftPrices`, the catalogue prices and input lines. `trade.rs`: the buy price and the trade problem of a cached or failed search | `gem.rs`: `GemCraftUseCase` |
| HTTP, `crates/adapter/src/inbound/http/crafting/` and `templates/partials/craft.html` | `mod.rs`: price tags, `InputRow`, `VerdictRow`, problem text. `craft.html`: the verdict line and input list | `gem.rs`: the rows, the handler and the entry note |

There is no `Recipe` trait. With one recipe it would only hide it. The shared seam is `CraftEstimate::retry_until_success(attempt_cost, success_chance, finish_cost)`: a recipe reduces itself to those three numbers. Add a trait when a second recipe shows what they have in common.

Callers use each process by its module path (`crafting::gem::GemTarget`). The shared port types stay at `port::inbound::crafting`, and `port::inbound::crafting::gem` is re-exported there.

### Adding a process

1. **Domain**: add `crafting/<process>.rs` with the recipe, its identity type if it has one, and its input prices. Its `estimate` calls `CraftEstimate::retry_until_success` when attempts repeat. Use `typical_buy_price` and `Verdict::compare` as they are. A process with a different cost shape (fixed cost, several stages) adds its estimate type beside `CraftEstimate` in `odds.rs`.
2. **Ports**: add `port/inbound/crafting/<process>.rs` with the view and the use case traits, built from the shared `CraftInput`, `BuyPrice` and `TradeProblem`. A new outbound port is needed only if the buy price comes from something other than the gem trade search.
3. **Use case**: add `usecase/crafting/<process>.rs`. Load inputs with `CraftPrices::load` and `CraftPrices::input`, build the buy side with `buy_price`, `cached_problem` and `search_failure`, and reuse the `trade_pricing` cache and refresh helpers.
4. **View**: add `http/crafting/<process>.rs` for the rows, built with `tag`, `input_row`, `verdict_row` and `problem_text`, and a template that calls the `craft.html` macros.
5. **Route and wiring**: register the handler in `router.rs`, build the use case in `build_app` (`lib.rs`) and hold it in `AppState`.
6. Write the ADR for the recipe's odds and inputs, as ADR 0011 does for the gem.

## Consequences

- A second process adds modules and a view. The odds maths, the buy price, the verdict, input pricing, trade problems and the page's pieces are not copied.
- Persistence is not shared yet: `gem_prices` and the trade search are keyed by gem. A process that prices something else needs its own repository, or a generalisation made then, once there are two cases to generalise from.
- Moving the code changed no behaviour: same routes, markup and numbers.
