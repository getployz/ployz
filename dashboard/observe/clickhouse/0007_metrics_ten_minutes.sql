-- Ten-minute aggregates for charts with buckets of ten minutes or more (`metrics-store.server.ts`). The raw tables are ordered
-- by neither Server nor Service, so without these a long chart of one reads every Server's raw samples.
-- They are projections, not tables with a view: ClickHouse keeps one inside each part, built from that part's rows, so late
-- samples, the TTL and deletes change both together, and a part without one is read raw. Cloud may start before or after this
-- file runs, and an unfinished backfill makes charts slower, never wrong.
-- The day leads the key because a projection's rows aren't skipped by partition.
-- A query uses one only if it groups and filters by the expressions listed here. To change the list, add a projection under a
-- new name: IF NOT EXISTS keeps the old one as it is.
ALTER TABLE otel.otel_metrics_sum ADD PROJECTION IF NOT EXISTS ten_minutes
(
    SELECT
        OrgId,
        toDate(TimeUnix),
        MetricName,
        ResourceAttributes['ployz.namespace'],
        ResourceAttributes['ployz.service.name'],
        ResourceAttributes['ployz.machine'],
        ResourceAttributes['container.id'],
        Attributes['cpu'],
        Attributes['state'],
        Attributes['device'],
        Attributes['direction'],
        Attributes['interface'],
        Attributes['device_major'],
        Attributes['device_minor'],
        Attributes['operation'],
        Attributes['ployz.namespace'],
        Attributes['ployz.volume'],
        MetricName = 'container.memory.usage.limit' AND Value = 0,
        intDiv(toUnixTimestamp(TimeUnix), 600),
        any(IsMonotonic),
        argMax(Value, TimeUnix),
        avg(Value),
        max(TimeUnix),
        count(),
        groupBitmapIf(toUInt64(toUnixTimestamp64Milli(TimeUnix)), MetricName = 'container.memory.usage.total')
    GROUP BY
        OrgId,
        toDate(TimeUnix),
        MetricName,
        ResourceAttributes['ployz.namespace'],
        ResourceAttributes['ployz.service.name'],
        ResourceAttributes['ployz.machine'],
        ResourceAttributes['container.id'],
        Attributes['cpu'],
        Attributes['state'],
        Attributes['device'],
        Attributes['direction'],
        Attributes['interface'],
        Attributes['device_major'],
        Attributes['device_minor'],
        Attributes['operation'],
        Attributes['ployz.namespace'],
        Attributes['ployz.volume'],
        MetricName = 'container.memory.usage.limit' AND Value = 0,
        intDiv(toUnixTimestamp(TimeUnix), 600)
)
;

ALTER TABLE otel.otel_metrics_gauge ADD PROJECTION IF NOT EXISTS ten_minutes
(
    SELECT
        OrgId,
        toDate(TimeUnix),
        MetricName,
        ResourceAttributes['ployz.machine'],
        Attributes['kind'],
        intDiv(toUnixTimestamp(TimeUnix), 600),
        argMax(Value, TimeUnix),
        max(TimeUnix)
    GROUP BY
        OrgId,
        toDate(TimeUnix),
        MetricName,
        ResourceAttributes['ployz.machine'],
        Attributes['kind'],
        intDiv(toUnixTimestamp(TimeUnix), 600)
)
;

-- The backfill. It runs in the background after this statement returns and survives a restart. A part that already has its
-- projection is left as it is, so running this file again repeats no work.
ALTER TABLE otel.otel_metrics_sum MATERIALIZE PROJECTION ten_minutes
;

ALTER TABLE otel.otel_metrics_gauge MATERIALIZE PROJECTION ten_minutes
;
