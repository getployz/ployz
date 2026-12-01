-- Cloud tokens no longer act on their own: every Organization Token, and every Agent sandbox token, made before CI keys is revoked. Make a CI key with `ployz key add --ci --env ENV`.
DELETE FROM "organization_token" WHERE "kind" = 'cli' OR ("kind" = 'agent' AND "name" = 'Agent sandbox');
