DELETE FROM "notification" WHERE "kind" = 'crash' AND "target"->>'kind' = 'service' AND "target"->>'serviceId' ~ '^[0-9a-f]{32}$';
