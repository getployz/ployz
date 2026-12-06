---
title: Analytics
description: Count visitors, pages, sources and goals, and read each route's speed and failures, for each Environment, without cookies or a script.
---

Ployz records every request your Environment's domains serve, on the servers that serve them, and
sends it to Cloud as a request row. There is no script to add and no cookie banner to show. A visit
is a browser asking for an HTML page, and the same rows show how fast each route answers and which
requests failed.

Analytics is part of [Production](../account/organizations.md#billing). An Organization without it
sees **Analytics is part of Production** on every **Analytics** page, with a link to **Billing**.
Ployz keeps counting visits for an Environment that has analytics on, and the numbers show once
Production is added, as far back as Ployz keeps them. A self-hosted Cloud has no billing: it runs
analytics once its operator sets `ANALYTICS_ENABLED=true` and runs the
[`observe` profile](../self-hosting.md#keep-logs-and-metrics-in-cloud-optional), which keeps
the requests. Without ClickHouse, **Analytics** says it needs ClickHouse and names what to set up.

## Turn it on

1. Open the Environment and click **Analytics**.
2. Click **Turn on**. It takes an owner or admin of the Organization.

Counting starts within five minutes of turning it on, in your browser's time zone. The zone stays the Environment's for
good, so its days never shift under the numbers. Until the first visit lands, the page says so. If
visits arrived but none could be counted, it says no visits were counted.

Until you turn it on, the page says **Analytics are off for this site**, with **Turn on** beside it.

## Read the page

Pick **Web**, **API** or **Errors** at the top of the page. **Web** counts visits, the other two
read every request.

## Web

Pick **Today**, **7 days** or **30 days**, or a **From** and **Until** day. The cards show
**Visitors**, **Pageviews**, **Views per visit**, **Bounce rate** and **Visit duration** for the
range; the chart shows visitors and pageviews per hour for one day, per day for longer.

Below come the top **Pages**, **Sources**, **Entry pages**, **Campaigns** (`utm_campaign`),
**Languages** and **Hosts**. Click a page to see only visits that reached it; click **Page is**
to flip the filter to every other page, and the cross to clear it.

A dashed stretch of the chart is a partial day. That is today, whose visits are still arriving, or a
day on which some visitors could not be counted.

## API

**API** lists each route your services answered, with its **Requests**, **Errors** (the share
that answered 5xx), and the **p50**, **p95** and **p99** time to answer. A route is the
path with its ids, dates and content hashes replaced, so `/users/42` and `/users/7` both read
`/users/:id`. Click a column to sort by it.

**Slowest** lists the 20 slowest requests with their time, method, path, status, duration and
request id. Search your logs for the request id to see what that request did.

Pick **1h**, **6h**, **24h**, **7d** or **30d**, and a service, or **All services**.

## Errors

**Errors** charts the requests that answered 4xx or 5xx, per hour. **By route** counts them by route
and status, and **Newest** lists the latest with their request ids. It takes the same window and
service as **API**.

## Goals

A goal counts the visitors who reached a path. Under **Goals**, give it a name and a path such as
`/signup/done`. A `*` matches any run of characters, so `/signup*` counts `/signup` and
`/signup/done`. **Rate** is the goal's visitors over all visitors in the range.

## From the CLI or an agent

On a Ployz Cloud backend, `ployz analytics show` prints one view at a time: `web` (the default)
gives visitors, pageviews and the top pages and referrers; `api` the busiest routes with their
error rate and p50, p95 and p99; `errors` the 4xx and 5xx counts, failures by route and the
newest failing requests; `goals` each goal's visitors, views and rate.

```sh
ployz analytics show
ployz analytics show goals --range 7d
ployz analytics show api --window 1h --service web
ployz analytics show errors --project shop --env production
```

`--range` takes what **Web** takes: `today`, `7d`, `30d` or `2026-11-01..2026-11-07`. `--window`
and `--service` take what **API** and **Errors** take. `--project` and `--env` work as they do
for [`ployz uptime`](uptime.md#from-the-cli-or-an-agent). Each list shows up to 20 rows. The
sidebar and `ployz mcp` offer it as `analytics`. Where the page shows a notice instead of numbers,
the command refuses with the same words.

`ployz analytics on` turns analytics on, counting days in UTC unless you pass `--timezone`, such
as `--timezone Europe/Berlin`. `ployz analytics goal add NAME PATH` adds a goal, and
`ployz analytics goal rm NAME` deletes one by its name or path. An agent does all three through
the `analytics` tool's `on`, `goal_add` and `goal_rm` modes.

## Good to know

- **Visitors are counted per day.** Ployz tells visitors apart by a hash that changes every day and
  keeps no address. A visitor who comes back the next day counts again, and a visit that runs past
  midnight counts as two.
- **Single-page apps count their first page only.** Moving between routes in the browser asks the
  server for no HTML page, so Ployz never sees it.
- **What leaves your servers.** Each request row carries its time, service, host, method, path,
  status, duration, size, request id, referring host, language, UTM tags, user agent and the
  daily visitor hash. The visitor's IP address never leaves the server.
- **Bots are left out.** Each time you open a page, Cloud checks the user agents in the range
  against a list of known crawlers and tools. Bot requests count for no visit and show in neither
  **API** nor **Errors**. Cloud keeps the user agent with each request for 30 days, so a bot the
  list learns about later drops out of days already counted.
- **History.** Cloud keeps request rows 30 days. An older range starts at the oldest day kept, and
  the page says so.
