-- The digest a public tag pointed to when Cloud last asked its registry, per Organization.
-- `checked_at` is when it last asked, `changed_at` when the digest it got last differed
-- from the one before, both in Unix seconds.
CREATE TABLE config_image_observation (
    organization_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    digest TEXT NOT NULL,
    checked_at BIGINT NOT NULL,
    changed_at BIGINT NOT NULL,
    PRIMARY KEY (organization_id, tag)
);
