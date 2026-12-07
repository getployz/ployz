"use strict";

const fs = require("node:fs");
const path = require("node:path");

module.exports = function placeAddon(addon, dir) {
  const placed = path.join(dir, "ployz-sdk.node");
  try {
    fs.linkSync(addon, placed);
  } catch {
    fs.copyFileSync(addon, placed);
  }
};
