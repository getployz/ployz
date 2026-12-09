DELETE FROM "notification" WHERE "kind" = 'domain-attention' AND starts_with("dedupe_key", 'domain-attention:cluster:');
