-- Ten-minute aggregates for charts with buckets of ten minutes or more (`metrics-store.server.ts`). The raw tables are ordered
-- by neither Server nor Service, so without these a long chart of one reads every Server's raw samples.
-- They are projections, not tables with a view: ClickHouse keeps one inside each part, built from that part's rows, so late
-- samples, the TTL and deletes change both together, and a part without one is read raw. Cloud may start before or after this
-- file runs, and an unfinished backfill makes charts slower, never wrong.
-- The day leads the key, in the tables' own partition expression, so one filter skips whole partitions with or without a projection.
-- No expression here may throw: a sample from a Server whose clock is far off would fail its whole insert, and the backfill.
-- toUnixTimestamp throws before 1970 and after 2106.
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
        intDiv(toUnixTimestamp64Second(TimeUnix), 600),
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
        intDiv(toUnixTimestamp64Second(TimeUnix), 600)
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
        intDiv(toUnixTimestamp64Second(TimeUnix), 600),
        argMax(Value, TimeUnix),
        max(TimeUnix)
    GROUP BY
        OrgId,
        toDate(TimeUnix),
        MetricName,
        ResourceAttributes['ployz.machine'],
        Attributes['kind'],
        intDiv(toUnixTimestamp64Second(TimeUnix), 600)
)
;

-- The backfill, for parts written before the projection. ClickHouse runs it in the background and resumes it after a restart, so
-- each starts only when a part lacks the projection and none is unfinished. mutations_sync = 0 keeps a server that waits for
-- mutations by default from holding this file until the backfill ends.
-- only when: SELECT count() > 0 AND (SELECT count() FROM system.mutations WHERE database = 'otel' AND table = 'otel_metrics_sum' AND match(command, 'MATERIALIZE PROJECTION ten_minutes\\b') AND NOT is_done AND NOT is_killed) = 0 FROM system.parts WHERE database = 'otel' AND table = 'otel_metrics_sum' AND active AND rows > 0 AND NOT has(projections, 'ten_minutes')
ALTER TABLE otel.otel_metrics_sum MATERIALIZE PROJECTION ten_minutes SETTINGS mutations_sync = 0
;

-- only when: SELECT count() > 0 AND (SELECT count() FROM system.mutations WHERE database = 'otel' AND table = 'otel_metrics_gauge' AND match(command, 'MATERIALIZE PROJECTION ten_minutes\\b') AND NOT is_done AND NOT is_killed) = 0 FROM system.parts WHERE database = 'otel' AND table = 'otel_metrics_gauge' AND active AND rows > 0 AND NOT has(projections, 'ten_minutes')
ALTER TABLE otel.otel_metrics_gauge MATERIALIZE PROJECTION ten_minutes SETTINGS mutations_sync = 0
;
