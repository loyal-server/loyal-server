# 20: Key performance indicators

> **Design approved 2026-12-20.**

**Goal:** an app counts what matters to its business, and the dashboard shows it first. The third of [round 2](later/admin-polish-2.md).

## Scope

- **The app declares metrics** and records them with `track`, from handlers and from pages. For the orders example: `conversion` for each order, `purchase` by SKU with its quantity, `total_spend`, and in the page `sign_in_clicked`.
- **Settings:** an admin marks which metrics are KPIs, puts the steps of a funnel in order from the events that the app records, and chooses the currency.
- **Overview:** the KPIs in the last hour, and a section of their own with charts, the values of each label, and the funnel.

## Main choices

1. **Code records, admins choose.** Only the code knows what an order costs.

   ```ts
   // app.config.ts
   metrics: {
     conversion: { description: "Orders made" },
     purchase: { description: "Items ordered", by: ["sku"] },
     total_spend: { description: "Spent", unit: "money" },
     sign_in_clicked: { description: "Went to sign in", from: "page" },
   },
   // in the handler of orders.create
   track("conversion");
   track("purchase", quantity, { sku });
   track("total_spend", total);
   // in the page, from "loyal-server/client"
   track("sign_in_clicked");
   ```

2. **Only calls that succeed count,** once, when they end.
3. **Sums per hour are stored, not events,** in a file of their own, `metrics.db`, outside snapshots, kept 2 years. No user and no visitor is stored with them.
4. **Labels are few.** At most 2 for a metric and 500 values of each in a day; what is more goes under "other". A label never holds an email address or a name.
5. **A funnel compares counts, not people.** Such as page views, sign-ins, orders: "40 orders for 900 page views". It cannot say that one visitor did both, since nobody is followed.
6. **A page can record only what says `from: "page"`,** one at a time, without a number or label. Anyone can send these, so they are for funnels, limited per client as calls are, and never money. What must be right is recorded by a handler.
7. **Money is a unit of a metric, for any app.** Amounts are whole numbers of the smallest unit, such as cents. The currency is one setting of each instance, an ISO 4217 code, chosen in Settings, and the browser formats with it. Without one, amounts show as plain numbers. An app with several currencies records them as separate metrics.

## Steps

1. `metrics` in the config, `track` for handlers, pages and tests, and `metrics.db`. *Built:* `track` collects in the worker and returns with the reply, at most 100 entries of 1 kB a call; the server keeps those that the app declares, when the call succeeds, and drops labels that it did not declare. Pages record through `POST /_app/track`, only from their own origin, 120 a minute from each client. Calls from the dashboard do not count, so that trying an endpoint adds nothing. Sums are stored every 5 seconds and at a clean stop, so a crash can lose the last 5. `dev` records into its data folder.
2. Settings: which are KPIs, the funnel and the currency. *Built:* a KPIs card on the Settings screen, for apps that declare metrics: a box for each, funnel steps added from a list and moved up, down or out, at most 8, and a currency of three letters. The choice is stored in `metrics.db`, checked against what the app declares, and in the audit trail; admins change it, viewers see it. The example app declares four metrics and records them. `check.mjs` marks KPIs, builds a funnel, saves and reads it back.
3. The Overview's numbers, section and funnel, the example app and the docs. *Built:* `/api/kpis/report` gives the chosen metrics over the Overview's time: their totals, a series, the ten largest values of each label, and the funnel. Nothing in it knows an app's names; a test uses another app than the example. The KPI cards are first under the choice of time. Sums are by the hour, so the last hour's numbers are of this clock hour and the one before, and "1 hour" shows a day. Money is formatted by the browser with the currency's own decimals. The admin MCP does not reach the report, since labels can hold what users typed.

## Done when

- An order in the example raises conversion by 1, purchase of its SKU by its quantity, and total spend by its total; a refused order raises none.
- The Overview shows them after marking them as KPIs.
- A page cannot record a metric without `from: "page"`, or give it a number.
- A total in EUR and in JPY shows with the right decimals.
- A test holds that no user or address reaches `metrics.db`.
