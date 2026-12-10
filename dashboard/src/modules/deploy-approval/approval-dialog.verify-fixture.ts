import type { VersionsDraft } from "@ployz/sdk";
import type { PlannedPick } from "./deploy-tap";

export const NEW_SERVICE: VersionsDraft = {
  "bundle": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"environment\":\"little-finch-production\",\"expires_at\":700000,\"issued_at\":100000,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\",\"signer\":\"passkey\",\"steps\":[{\"digest\":\"18f9283e75056c31f209b52161e9875c049ee4c8a15bf50a10ffde89db06c6a1\",\"index\":0,\"kind\":\"deploy\"}]}",
  "confirm": [],
  "lines": [
    "Approved postgres: ghcr.io/railwayapp-templates/postgres-ssl:18@sha256:b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
    "  variables DATABASE_URL=\"postgresql://postgres:\" + (sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0) + \"@postgres.internal:5432/ployz\", PGDATA=/var/lib/postgresql/data/pgdata, POSTGRES_PASSWORD=(sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0)",
    "  mounts managed volume postgres-data at /var/lib/postgresql/data, read-write: a new volume",
    "  placement {\"constraints\":[\"node.labels.region==default\"]}",
    "  healthcheck {\"deadline_millis\":300000,\"interval_millis\":10000,\"retries\":3,\"start_period_millis\":300000,\"state\":\"configured\",\"test\":[\"CMD-SHELL\",\"pg_isready -h 127.0.0.1 -p 5432\"],\"timeout_millis\":5000}",
    "  labels {\"cloud.ployz.service.id\":\"bbfa50ed-4439-4583-816a-a4131eb8e1f0\"}",
    "  stop_timeout_secs 30"
  ],
  "steps": [
    {
      "births": {
        "postgres-data": {
          "made_at": 100000,
          "name": "postgres-data",
          "namespace": "little-finch-production",
          "nonce": "0dd39743d5eb8fb6f21e2979a7682115"
        }
      },
      "body": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"digest\":\"995f7cb1d751201d97dd04d84136f0e95723cdc38ff8916266f717bf36b16a87\",\"namespace\":\"little-finch-production\",\"proposal\":{\"index\":0,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\"},\"service\":\"postgres\",\"signed_at\":100000,\"signer\":\"passkey\"}",
      "image": "ghcr.io/railwayapp-templates/postgres-ssl:18@sha256:b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
      "service": "postgres",
      "tag": "ghcr.io/railwayapp-templates/postgres-ssl:18"
    }
  ],
  "summaries": [
    {
      "base": "new",
      "health": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start",
      "host": [],
      "image": {
        "digest": "b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
        "repository": "ghcr.io/railwayapp-templates/postgres-ssl",
        "tag": "18"
      },
      "placement": "Default region",
      "service": "postgres",
      "storage": [
        {
          "confirm": false,
          "data": "a new volume",
          "fresh": true,
          "read_only": false,
          "target": "/var/lib/postgresql/data",
          "volume": "postgres-data"
        }
      ],
      "variables": [
        {
          "name": "DATABASE_URL",
          "value": [
            {
              "kind": "text",
              "text": "postgresql://postgres:"
            },
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "postgres"
            },
            {
              "kind": "text",
              "text": "@postgres.internal:5432/ployz"
            }
          ]
        },
        {
          "name": "PGDATA",
          "value": [
            {
              "kind": "text",
              "text": "/var/lib/postgresql/data/pgdata"
            }
          ]
        },
        {
          "name": "POSTGRES_PASSWORD",
          "value": [
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "postgres"
            }
          ]
        }
      ],
      "rows": [
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "after": "ghcr.io/railwayapp-templates/postgres-ssl:18",
            "digest": "b0e2b5723f1a",
            "kind": "value"
          }
        },
        {
          "label": "Variables",
          "risk": "none",
          "shows": {
            "chips": [
              {
                "sealed": true,
                "text": "DATABASE_URL"
              },
              {
                "sealed": false,
                "text": "PGDATA"
              },
              {
                "sealed": true,
                "text": "POSTGRES_PASSWORD"
              }
            ],
            "kind": "chips"
          }
        },
        {
          "label": "Volume",
          "risk": "none",
          "shows": {
            "after": "/var/lib/postgresql/data, new",
            "kind": "value"
          },
          "subject": "postgres-data"
        },
        {
          "label": "Placement",
          "risk": "none",
          "shows": {
            "after": "Default region",
            "kind": "value"
          }
        },
        {
          "label": "Health check",
          "risk": "none",
          "shows": {
            "after": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start",
            "kind": "value"
          }
        },
        {
          "label": "New service",
          "risk": "none",
          "shows": {
            "kind": "note"
          }
        }
      ]
    }
  ]
};

export const UPDATE: VersionsDraft = {
  "bundle": "",
  "confirm": [],
  "lines": [
    "Approved postgres: ghcr.io/railwayapp-templates/postgres-ssl:18@sha256:b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
    "  variables DATABASE_URL=\"postgresql://postgres:\" + (sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0) + \"@postgres.internal:5432/ployz\", PGDATA=/var/lib/postgresql/data/pgdata, PGPORT=5432, POSTGRES_DB=ployz, POSTGRES_PASSWORD=(sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0)",
    "  1 volume keeps the data you approved (signed 1 Jan 00:00 UTC)",
    "  placement {\"constraints\":[\"node.labels.region==default\"]}",
    "  healthcheck {\"deadline_millis\":300000,\"interval_millis\":10000,\"retries\":3,\"start_period_millis\":300000,\"state\":\"configured\",\"test\":[\"CMD-SHELL\",\"pg_isready -h 127.0.0.1 -p 5432\"],\"timeout_millis\":5000}",
    "  labels {\"cloud.ployz.service.id\":\"bbfa50ed-4439-4583-816a-a4131eb8e1f0\"}",
    "  stop_timeout_secs 30"
  ],
  "steps": [],
  "summaries": [
    {
      "base": "update",
      "health": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start",
      "host": [],
      "image": {
        "digest": "b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
        "repository": "ghcr.io/railwayapp-templates/postgres-ssl",
        "tag": "18",
        "was": "17"
      },
      "service": "postgres",
      "storage": [],
      "variables": [
        {
          "change": "added",
          "name": "PGDATA",
          "value": [
            {
              "kind": "text",
              "text": "/var/lib/postgresql/data/pgdata"
            }
          ]
        },
        {
          "change": "changed",
          "name": "PGPORT",
          "value": [
            {
              "kind": "text",
              "text": "5432"
            }
          ]
        },
        {
          "change": "added",
          "name": "POSTGRES_DB",
          "value": [
            {
              "kind": "text",
              "text": "ployz"
            }
          ]
        }
      ],
      "rows": [
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "kind": "value",
            "before": "ghcr.io/railwayapp-templates/postgres-ssl:17",
            "after": "ghcr.io/railwayapp-templates/postgres-ssl:18",
            "digest": "b0e2b5723f1a"
          }
        },
        {
          "label": "Variables",
          "risk": "none",
          "shows": {
            "kind": "chips",
            "chips": [
              {
                "text": "PGDATA",
                "mark": "added",
                "sealed": false
              },
              {
                "text": "PGPORT",
                "mark": "changed",
                "sealed": false
              },
              {
                "text": "POSTGRES_DB",
                "mark": "added",
                "sealed": false
              }
            ]
          }
        },
        {
          "label": "Health check",
          "risk": "none",
          "shows": {
            "kind": "value",
            "before": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 4 retries, up to 5 min to start",
            "after": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start"
          }
        }
      ]
    }
  ]
};

export const SEALED_ELSEWHERE: VersionsDraft = {
  "bundle": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"environment\":\"little-finch-production\",\"expires_at\":700000,\"issued_at\":100000,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\",\"signer\":\"passkey\",\"steps\":[{\"digest\":\"6e96175b08a6d4d9d56a4347b6280db75b8c8f8911ac6d93b92f8663133c43a1\",\"index\":0,\"kind\":\"deploy\"}]}",
  "confirm": [],
  "lines": [
    "Approved web: ghcr.io/acme/web@sha256:3333333333333333333333333333333333333333333333333333333333333333",
    "  variables DATABASE_URL=\"postgresql://postgres:\" + (sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0) + \"@postgres.internal:5432/ployz\", FEATURE_SEARCH=on, LOG_LEVEL=info, NODE_ENV=production, PORT=8080, REDIS_URL=redis://redis.internal:6379, SENTRY_DSN=https://abc@o1.ingest.sentry.io/42, SESSION_SECRET (sealed)",
    "  command [\"node\",\"server.js\"]",
    "  healthcheck {\"path\":\"/health\",\"port\":8080,\"state\":\"http\",\"timeout_seconds\":60}",
    "  labels {\"cloud.ployz.service.id\":\"7d3c6a52-1b0e-4c55-9a8e-2f0b6a1c9d11\"}"
  ],
  "steps": [
    {
      "births": {},
      "body": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"digest\":\"a45a41c870a718782d3ede1adf4d0bfd2b258958f07a4bdb95ddf4ff25320d10\",\"namespace\":\"little-finch-production\",\"proposal\":{\"index\":0,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\"},\"service\":\"web\",\"signed_at\":100000,\"signer\":\"passkey\"}",
      "image": "ghcr.io/acme/web@sha256:3333333333333333333333333333333333333333333333333333333333333333",
      "service": "web"
    }
  ],
  "summaries": [
    {
      "base": "new",
      "command": "node server.js",
      "health": "HTTP /health on port 8080, up to 1 min to start",
      "host": [],
      "image": {
        "digest": "3333333333333333333333333333333333333333333333333333333333333333",
        "repository": "ghcr.io/acme/web"
      },
      "service": "web",
      "storage": [],
      "variables": [
        {
          "name": "DATABASE_URL",
          "value": [
            {
              "kind": "text",
              "text": "postgresql://postgres:"
            },
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service_id": "bbfa50ed-4439-4583-816a-a4131eb8e1f0"
            },
            {
              "kind": "text",
              "text": "@postgres.internal:5432/ployz"
            }
          ]
        },
        {
          "name": "FEATURE_SEARCH",
          "value": [
            {
              "kind": "text",
              "text": "on"
            }
          ]
        },
        {
          "name": "LOG_LEVEL",
          "value": [
            {
              "kind": "text",
              "text": "info"
            }
          ]
        },
        {
          "name": "NODE_ENV",
          "value": [
            {
              "kind": "text",
              "text": "production"
            }
          ]
        },
        {
          "name": "PORT",
          "value": [
            {
              "kind": "text",
              "text": "8080"
            }
          ]
        },
        {
          "name": "REDIS_URL",
          "value": [
            {
              "kind": "text",
              "text": "redis://redis.internal:6379"
            }
          ]
        },
        {
          "name": "SENTRY_DSN",
          "value": [
            {
              "kind": "text",
              "text": "https://abc@o1.ingest.sentry.io/42"
            }
          ]
        },
        {
          "name": "SESSION_SECRET",
          "value": [
            {
              "key": "SESSION_SECRET",
              "kind": "sealed"
            }
          ]
        }
      ],
      "rows": [
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "ghcr.io/acme/web",
            "digest": "333333333333"
          }
        },
        {
          "label": "Variables",
          "risk": "none",
          "shows": {
            "kind": "chips",
            "chips": [
              {
                "text": "DATABASE_URL",
                "sealed": true
              },
              {
                "text": "FEATURE_SEARCH",
                "sealed": false
              },
              {
                "text": "LOG_LEVEL",
                "sealed": false
              },
              {
                "text": "NODE_ENV",
                "sealed": false
              },
              {
                "text": "PORT",
                "sealed": false
              },
              {
                "text": "REDIS_URL",
                "sealed": false
              },
              {
                "text": "SENTRY_DSN",
                "sealed": false
              },
              {
                "text": "SESSION_SECRET",
                "sealed": true
              }
            ]
          }
        },
        {
          "label": "Start command",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "node server.js"
          }
        },
        {
          "label": "Health check",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "HTTP /health on port 8080, up to 1 min to start"
          }
        },
        {
          "label": "New service",
          "risk": "none",
          "shows": {
            "kind": "note"
          }
        }
      ]
    }
  ]
};

export const THREE_SERVICES: VersionsDraft = {
  "bundle": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"environment\":\"little-finch-production\",\"expires_at\":700000,\"issued_at\":100000,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\",\"signer\":\"passkey\",\"steps\":[{\"digest\":\"18f9283e75056c31f209b52161e9875c049ee4c8a15bf50a10ffde89db06c6a1\",\"index\":0,\"kind\":\"deploy\"},{\"digest\":\"b4512db14a5e0f3500071cd0411e7292e48ca2badb099ab2b4138eff01fdcf74\",\"index\":1,\"kind\":\"deploy\"},{\"digest\":\"17efbd3d7851e76f487cbe56d5273ed8d2042ff51be28a5fcc312edd274ed3d8\",\"index\":2,\"kind\":\"deploy\"}]}",
  "confirm": [],
  "lines": [
    "Approved postgres: ghcr.io/railwayapp-templates/postgres-ssl:18@sha256:b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
    "  variables DATABASE_URL=\"postgresql://postgres:\" + (sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0) + \"@postgres.internal:5432/ployz\", PGDATA=/var/lib/postgresql/data/pgdata, POSTGRES_PASSWORD=(sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0)",
    "  mounts managed volume postgres-data at /var/lib/postgresql/data, read-write: a new volume",
    "  placement {\"constraints\":[\"node.labels.region==default\"]}",
    "  healthcheck {\"deadline_millis\":300000,\"interval_millis\":10000,\"retries\":3,\"start_period_millis\":300000,\"state\":\"configured\",\"test\":[\"CMD-SHELL\",\"pg_isready -h 127.0.0.1 -p 5432\"],\"timeout_millis\":5000}",
    "  labels {\"cloud.ployz.service.id\":\"bbfa50ed-4439-4583-816a-a4131eb8e1f0\"}",
    "  stop_timeout_secs 30",
    "Approved web: ghcr.io/acme/web@sha256:3333333333333333333333333333333333333333333333333333333333333333",
    "  variables DATABASE_URL=\"postgresql://postgres:\" + (sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0) + \"@postgres.internal:5432/ployz\", FEATURE_SEARCH=on, LOG_LEVEL=info, NODE_ENV=production, PORT=8080, REDIS_URL=redis://redis.internal:6379, SENTRY_DSN=https://abc@o1.ingest.sentry.io/42, SESSION_SECRET (sealed)",
    "  command [\"node\",\"server.js\"]",
    "  healthcheck {\"path\":\"/health\",\"port\":8080,\"state\":\"http\",\"timeout_seconds\":60}",
    "  labels {\"cloud.ployz.service.id\":\"7d3c6a52-1b0e-4c55-9a8e-2f0b6a1c9d11\"}",
    "Approved worker: ghcr.io/acme/worker@sha256:2222222222222222222222222222222222222222222222222222222222222222",
    "  variables DATABASE_URL=\"postgresql://postgres:\" + (sealed \"POSTGRES_PASSWORD\" of service bbfa50ed-4439-4583-816a-a4131eb8e1f0) + \"@postgres.internal:5432/ployz\", QUEUE=default",
    "  command [\"node\",\"worker.js\"]",
    "  labels {\"cloud.ployz.service.id\":\"0e0f8b5c-77aa-4c1e-9d4f-55e1d0c0aa01\"}"
  ],
  "steps": [
    {
      "births": {
        "postgres-data": {
          "made_at": 100000,
          "name": "postgres-data",
          "namespace": "little-finch-production",
          "nonce": "0dd39743d5eb8fb6f21e2979a7682115"
        }
      },
      "body": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"digest\":\"995f7cb1d751201d97dd04d84136f0e95723cdc38ff8916266f717bf36b16a87\",\"namespace\":\"little-finch-production\",\"proposal\":{\"index\":0,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\"},\"service\":\"postgres\",\"signed_at\":100000,\"signer\":\"passkey\"}",
      "image": "ghcr.io/railwayapp-templates/postgres-ssl:18@sha256:b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
      "service": "postgres",
      "tag": "ghcr.io/railwayapp-templates/postgres-ssl:18"
    },
    {
      "births": {},
      "body": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"digest\":\"a45a41c870a718782d3ede1adf4d0bfd2b258958f07a4bdb95ddf4ff25320d10\",\"namespace\":\"little-finch-production\",\"proposal\":{\"index\":1,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\"},\"service\":\"web\",\"signed_at\":100000,\"signer\":\"passkey\"}",
      "image": "ghcr.io/acme/web@sha256:3333333333333333333333333333333333333333333333333333333333333333",
      "service": "web"
    },
    {
      "births": {},
      "body": "{\"cluster\":\"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=\",\"digest\":\"e3b5d848d49f062e4478ea9f83c3723aefb81484c40b248a09aa82071466adf1\",\"namespace\":\"little-finch-production\",\"proposal\":{\"index\":2,\"operation\":\"0f8fad5bd9cb469fa16570867728950e\"},\"service\":\"worker\",\"signed_at\":100000,\"signer\":\"passkey\"}",
      "image": "ghcr.io/acme/worker@sha256:2222222222222222222222222222222222222222222222222222222222222222",
      "service": "worker"
    }
  ],
  "summaries": [
    {
      "base": "new",
      "health": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start",
      "host": [],
      "image": {
        "digest": "b0e2b5723f1aebd1d3eec685c671800492120280973ca3d1c9ec77310b774e08",
        "repository": "ghcr.io/railwayapp-templates/postgres-ssl",
        "tag": "18"
      },
      "placement": "Default region",
      "service": "postgres",
      "storage": [
        {
          "confirm": false,
          "data": "a new volume",
          "fresh": true,
          "read_only": false,
          "target": "/var/lib/postgresql/data",
          "volume": "postgres-data"
        }
      ],
      "variables": [
        {
          "name": "DATABASE_URL",
          "value": [
            {
              "kind": "text",
              "text": "postgresql://postgres:"
            },
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "postgres"
            },
            {
              "kind": "text",
              "text": "@postgres.internal:5432/ployz"
            }
          ]
        },
        {
          "name": "PGDATA",
          "value": [
            {
              "kind": "text",
              "text": "/var/lib/postgresql/data/pgdata"
            }
          ]
        },
        {
          "name": "POSTGRES_PASSWORD",
          "value": [
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "postgres"
            }
          ]
        }
      ],
      "rows": [
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "after": "ghcr.io/railwayapp-templates/postgres-ssl:18",
            "digest": "b0e2b5723f1a",
            "kind": "value"
          }
        },
        {
          "label": "Variables",
          "risk": "none",
          "shows": {
            "chips": [
              {
                "sealed": true,
                "text": "DATABASE_URL"
              },
              {
                "sealed": false,
                "text": "PGDATA"
              },
              {
                "sealed": true,
                "text": "POSTGRES_PASSWORD"
              }
            ],
            "kind": "chips"
          }
        },
        {
          "label": "Volume",
          "risk": "none",
          "shows": {
            "after": "/var/lib/postgresql/data, new",
            "kind": "value"
          },
          "subject": "postgres-data"
        },
        {
          "label": "Placement",
          "risk": "none",
          "shows": {
            "after": "Default region",
            "kind": "value"
          }
        },
        {
          "label": "Health check",
          "risk": "none",
          "shows": {
            "after": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start",
            "kind": "value"
          }
        },
        {
          "label": "New service",
          "risk": "none",
          "shows": {
            "kind": "note"
          }
        }
      ]
    },
    {
      "base": "new",
      "command": "node server.js",
      "health": "HTTP /health on port 8080, up to 1 min to start",
      "host": [],
      "image": {
        "digest": "3333333333333333333333333333333333333333333333333333333333333333",
        "repository": "ghcr.io/acme/web"
      },
      "service": "web",
      "storage": [],
      "variables": [
        {
          "name": "DATABASE_URL",
          "value": [
            {
              "kind": "text",
              "text": "postgresql://postgres:"
            },
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "postgres"
            },
            {
              "kind": "text",
              "text": "@postgres.internal:5432/ployz"
            }
          ]
        },
        {
          "name": "FEATURE_SEARCH",
          "value": [
            {
              "kind": "text",
              "text": "on"
            }
          ]
        },
        {
          "name": "LOG_LEVEL",
          "value": [
            {
              "kind": "text",
              "text": "info"
            }
          ]
        },
        {
          "name": "NODE_ENV",
          "value": [
            {
              "kind": "text",
              "text": "production"
            }
          ]
        },
        {
          "name": "PORT",
          "value": [
            {
              "kind": "text",
              "text": "8080"
            }
          ]
        },
        {
          "name": "REDIS_URL",
          "value": [
            {
              "kind": "text",
              "text": "redis://redis.internal:6379"
            }
          ]
        },
        {
          "name": "SENTRY_DSN",
          "value": [
            {
              "kind": "text",
              "text": "https://abc@o1.ingest.sentry.io/42"
            }
          ]
        },
        {
          "name": "SESSION_SECRET",
          "value": [
            {
              "key": "SESSION_SECRET",
              "kind": "sealed"
            }
          ]
        }
      ],
      "rows": [
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "ghcr.io/acme/web",
            "digest": "333333333333"
          }
        },
        {
          "label": "Variables",
          "risk": "none",
          "shows": {
            "kind": "chips",
            "chips": [
              {
                "text": "DATABASE_URL",
                "sealed": true
              },
              {
                "text": "FEATURE_SEARCH",
                "sealed": false
              },
              {
                "text": "LOG_LEVEL",
                "sealed": false
              },
              {
                "text": "NODE_ENV",
                "sealed": false
              },
              {
                "text": "PORT",
                "sealed": false
              },
              {
                "text": "REDIS_URL",
                "sealed": false
              },
              {
                "text": "SENTRY_DSN",
                "sealed": false
              },
              {
                "text": "SESSION_SECRET",
                "sealed": true
              }
            ]
          }
        },
        {
          "label": "Start command",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "node server.js"
          }
        },
        {
          "label": "Health check",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "HTTP /health on port 8080, up to 1 min to start"
          }
        },
        {
          "label": "New service",
          "risk": "none",
          "shows": {
            "kind": "note"
          }
        }
      ]
    },
    {
      "base": "new",
      "command": "node worker.js",
      "host": [],
      "image": {
        "digest": "2222222222222222222222222222222222222222222222222222222222222222",
        "repository": "ghcr.io/acme/worker"
      },
      "service": "worker",
      "storage": [],
      "variables": [
        {
          "name": "DATABASE_URL",
          "value": [
            {
              "kind": "text",
              "text": "postgresql://postgres:"
            },
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "postgres"
            },
            {
              "kind": "text",
              "text": "@postgres.internal:5432/ployz"
            }
          ]
        },
        {
          "name": "QUEUE",
          "value": [
            {
              "kind": "text",
              "text": "default"
            }
          ]
        }
      ],
      "rows": [
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "ghcr.io/acme/worker",
            "digest": "222222222222"
          }
        },
        {
          "label": "Variables",
          "risk": "none",
          "shows": {
            "kind": "chips",
            "chips": [
              {
                "text": "DATABASE_URL",
                "sealed": true
              },
              {
                "text": "QUEUE",
                "sealed": false
              }
            ]
          }
        },
        {
          "label": "Start command",
          "risk": "none",
          "shows": {
            "kind": "value",
            "after": "node worker.js"
          }
        },
        {
          "label": "New service",
          "risk": "none",
          "shows": {
            "kind": "note"
          }
        }
      ]
    }
  ]
};

export const SENTRY: VersionsDraft = {
  "bundle": "",
  "confirm": [],
  "lines": [],
  "steps": [],
  "summaries": [
    {
      "base": "update",
      "host": [],
      "image": {
        "digest": "65645c7bb6a02222222222222222222222222222222222222222222222222222",
        "repository": "nginx",
        "tag": "1.28-alpine",
        "was": "1.27-alpine"
      },
      "rows": [
        {
          "label": "Variables",
          "risk": "warning",
          "shows": {
            "chips": [
              {
                "mark": "changed",
                "sealed": false,
                "text": "LOG_LEVEL"
              },
              {
                "mark": "removed",
                "sealed": false,
                "text": "OLD_KEY"
              },
              {
                "mark": "added",
                "sealed": false,
                "text": "PORT"
              },
              {
                "mark": "changed",
                "sealed": true,
                "text": "SENTRY_DSN"
              }
            ],
            "kind": "chips"
          }
        },
        {
          "label": "Open paths",
          "risk": "warning",
          "shows": {
            "chips": [
              {
                "mark": "added",
                "sealed": false,
                "text": "/webhook/*"
              },
              {
                "mark": "added",
                "sealed": false,
                "text": "/api/health"
              }
            ],
            "kind": "chips"
          },
          "subject": "acme.com"
        },
        {
          "label": "Ports",
          "risk": "warning",
          "shows": {
            "kind": "ports",
            "ports": [
              {
                "container": "3000",
                "hostname": "acme.com",
                "mark": "removed",
                "protocol": "https",
                "public": "443"
              },
              {
                "container": "8080",
                "hostname": "acme.com",
                "mark": "added",
                "protocol": "https",
                "public": "443"
              },
              {
                "container": "8080",
                "hostname": "web.ada.ployz.test",
                "mark": "added",
                "protocol": "https",
                "public": "443"
              }
            ]
          }
        },
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "after": "nginx:1.28-alpine",
            "before": "nginx:1.27-alpine",
            "digest": "65645c7bb6a0",
            "full": "sha256:65645c7bb6a02222222222222222222222222222222222222222222222222222",
            "kind": "value"
          }
        },
        {
          "label": "Sends who signed in as",
          "risk": "none",
          "shows": {
            "chips": [
              {
                "mark": "added",
                "sealed": false,
                "text": "X-WEBAUTH-USER"
              }
            ],
            "kind": "chips"
          },
          "subject": "acme.com"
        },
        {
          "label": "Configs",
          "risk": "none",
          "shows": {
            "files": [
              {
                "lines": [
                  {
                    "sign": "kept",
                    "text": "redis:"
                  },
                  {
                    "sign": "removed",
                    "text": "  host: redis.internal"
                  },
                  {
                    "sign": "added",
                    "text": "  host: redis.shop.internal"
                  },
                  {
                    "sign": "kept",
                    "text": "  port: 6379"
                  }
                ],
                "mark": "changed",
                "name": "config.yml"
              },
              {
                "lines": [
                  {
                    "sign": "added",
                    "text": "SENTRY_OPTIONS = {"
                  },
                  {
                    "sign": "added",
                    "text": "  \"system.url-prefix\": \"https://sentry.acme.com\","
                  },
                  {
                    "sign": "added",
                    "text": "}"
                  }
                ],
                "mark": "added",
                "name": "sentry.conf.py"
              },
              {
                "lines": [
                  {
                    "sign": "removed",
                    "text": "allow 10.0.0.0/8;"
                  },
                  {
                    "sign": "added",
                    "text": "allow 10.0.0.0/8;\\r"
                  },
                  {
                    "sign": "removed",
                    "text": "deny all;"
                  },
                  {
                    "sign": "added",
                    "text": "deny all;\\u{202e}",
                    "unterminated": true
                  }
                ],
                "mark": "changed",
                "name": "nginx.conf"
              }
            ],
            "kind": "configs"
          }
        },
        {
          "label": "Stop grace period",
          "risk": "none",
          "shows": {
            "after": "40 s",
            "before": "30 s",
            "kind": "value"
          }
        }
      ],
      "service": "web",
      "storage": [],
      "variables": [
        {
          "change": "changed",
          "name": "LOG_LEVEL",
          "value": [
            {
              "kind": "text",
              "text": "debug"
            }
          ]
        },
        {
          "change": "removed",
          "name": "OLD_KEY",
          "value": []
        },
        {
          "change": "added",
          "name": "PORT",
          "value": [
            {
              "kind": "text",
              "text": "8080"
            }
          ]
        },
        {
          "change": "changed",
          "name": "SENTRY_DSN",
          "value": [
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "web"
            }
          ]
        }
      ]
    },
    {
      "base": "unknown",
      "health": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start",
      "host": [],
      "image": {
        "repository": "ghcr.io/railwayapp-templates/postgres-ssl",
        "tag": "18"
      },
      "rows": [
        {
          "label": "Image",
          "risk": "none",
          "shows": {
            "after": "ghcr.io/railwayapp-templates/postgres-ssl:18",
            "kind": "value"
          }
        },
        {
          "label": "Variables",
          "risk": "none",
          "shows": {
            "chips": [
              {
                "sealed": true,
                "text": "DATABASE_URL"
              },
              {
                "sealed": false,
                "text": "PGDATA"
              },
              {
                "sealed": true,
                "text": "POSTGRES_PASSWORD"
              }
            ],
            "kind": "chips"
          }
        },
        {
          "label": "Health check",
          "risk": "none",
          "shows": {
            "after": "pg_isready -h 127.0.0.1 -p 5432 every 10 s, 5 s timeout, 3 retries, up to 5 min to start",
            "kind": "value"
          }
        },
        {
          "label": "First signed version",
          "risk": "none",
          "shows": {
            "kind": "note"
          }
        }
      ],
      "service": "worker",
      "storage": [],
      "variables": [
        {
          "name": "DATABASE_URL",
          "value": [
            {
              "kind": "text",
              "text": "postgresql://postgres:"
            },
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "worker"
            },
            {
              "kind": "text",
              "text": "@postgres.internal:5432/ployz"
            }
          ]
        },
        {
          "name": "PGDATA",
          "value": [
            {
              "kind": "text",
              "text": "/var/lib/postgresql/data/pgdata"
            }
          ]
        },
        {
          "name": "POSTGRES_PASSWORD",
          "value": [
            {
              "key": "POSTGRES_PASSWORD",
              "kind": "sealed",
              "service": "worker"
            }
          ]
        }
      ]
    }
  ]
};

export const NEW_SOURCE: VersionsDraft = {
  ...NEW_SERVICE,
  summaries: NEW_SERVICE.summaries.map((summary) => ({
    ...summary,
    rows: summary.rows.map((row) => row.label === "Image" ? { label: "Commit", risk: "none", shows: { kind: "value", after: "acme/postgres on main at fb91d1365a9a", full: "fb91d1365a9a917736dbcba6200ed9e082bd9958" } } : row),
    source: {
      repository: "acme/postgres",
      source: { repository_id: 4243, repository: "acme/postgres", git_ref: "main", commit: "fb91d1365a9a917736dbcba6200ed9e082bd9958", policy: "0".repeat(64) },
    },
  })),
};

export const PICKED: readonly PlannedPick[] = [{
  builder_service: "web",
  commit: "3f2a91c8e0b4d7a6c5f1e2d3b4a5968778695a4b",
  running: "9c1d0e47a2b3c4d5e6f708192a3b4c5d6e7f8091",
  run_services: ["web", "worker"],
  signs: false,
  refresh: false,
  auto_deploy: true,
}];
