"use strict";

const fs = require("node:fs");
const path = require("node:path");

// Enter at `entryId`'s socket and hold every other Machine socket in `directory` as
// the route to the Machine it is named for: an entry no longer forwards to the rest.
module.exports = function fleetConnections(directory, entryId) {
  const routes = fs
    .readdirSync(directory)
    .map((name) => /^([0-9a-f]{32})\.sock$/.exec(name)?.[1])
    .filter((id) => id && id !== entryId)
    .sort()
    .map((id) => ({ unix: path.join(directory, `${id}.sock`), machine_id: id }));
  return [{ unix: path.join(directory, `${entryId}.sock`) }, ...routes];
};
