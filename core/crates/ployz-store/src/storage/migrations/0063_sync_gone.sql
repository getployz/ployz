-- Sync no longer remembers anything between two Environments: what a pair last shared,
-- what arrived from Follow or a Sync, each proposal a Sync included, the receipts that
-- replayed a Sync, and the rows an Environment marked Never sync all go.
DROP TABLE config_sync_arrival;
DROP TABLE config_sync_receipt;
DROP TABLE config_proposal;
DROP TABLE config_sync_base;
DROP TABLE config_never_sync;
