-- Cloud tokens no longer act on their own. Every Organization Token made before CI keys is removed. Every Agent sandbox token stops signing in but keeps its expiry, which still sets when the sandbox can be claimed and when it is torn down. Make a CI key with `ployz key add --ci --env ENV`.
DELETE FROM "organization_token" WHERE "kind" = 'cli';--> statement-breakpoint
UPDATE "organization_token" SET "secret_hash" = 'revoked:' || "id" WHERE "kind" = 'agent' AND "name" = 'Agent sandbox';
