const ADJECTIVES = [
  "able", "agile", "amiable", "artful", "astute", "blithe", "bold", "brave",
  "breezy", "bright", "brisk", "bubbly", "buoyant", "calm", "candid", "careful", "charming", "cheerful",
  "chipper", "civil", "clever", "cosmic", "cozy", "crisp", "curious", "dandy", "dapper", "daring",
  "dazzling", "deft", "devoted", "dreamy", "dynamic", "eager", "earnest", "elegant", "epic", "fearless",
  "festive", "fine", "fond", "friendly", "fuzzy", "gallant", "genial", "gentle", "gifted",
  "glad", "gleeful", "golden", "graceful", "grand", "happy", "hardy", "hearty", "helpful", "honest",
  "hopeful", "humble", "jaunty", "jolly", "jovial", "joyful", "keen", "kind", "lively", "loyal",
  "lucid", "lucky", "mellow", "merry", "mighty", "mindful", "modest", "neat", "nifty", "nimble",
  "noble", "patient", "peaceful", "peppy", "placid", "playful", "plucky", "polished", "polite", "quaint",
  "quick", "quiet", "radiant", "rapid", "ready", "regal", "rosy", "rustic", "sage", "serene",
  "sincere", "sleek", "smart", "snappy", "snowy", "snug", "sparkly", "speedy", "spirited", "spry",
  "steady", "stellar", "sturdy", "sunny", "swift", "thrifty", "tidy", "tranquil", "trusty", "upbeat",
  "valiant", "vibrant", "vivid", "warm", "whimsical", "wise", "witty", "zesty",
];

const ANIMALS = [
  "albatross", "alpaca", "antelope", "armadillo", "axolotl", "badger", "bee", "beetle", "bison", "bobcat",
  "bumblebee", "butterfly", "camel", "capybara", "caracal", "caribou", "chameleon", "chinchilla", "chipmunk",
  "condor", "crane", "cricket", "deer", "dingo", "dolphin", "dove", "dragonfly", "duck",
  "dugong", "eagle", "egret", "elephant", "elk", "falcon", "fennec", "ferret", "finch", "firefly",
  "flamingo", "fox", "gazelle", "gecko", "giraffe", "gopher", "gull", "hamster",
  "hare", "hawk", "hedgehog", "heron", "hippo", "ibex", "ibis", "iguana", "impala", "jaguar",
  "jay", "kangaroo", "kestrel", "kingfisher", "koala", "ladybug", "lark", "lemur", "leopard", "lion",
  "llama", "lobster", "lynx", "macaw", "magpie", "manatee", "marlin", "marmot", "marten", "meerkat",
  "mongoose", "moose", "narwhal", "newt", "ocelot", "octopus", "okapi", "orca", "oriole", "osprey",
  "otter", "owl", "panda", "pangolin", "parrot", "pelican", "penguin", "pheasant", "platypus", "plover",
  "porpoise", "puffin", "puma", "quail", "quokka", "reindeer", "rhino", "robin", "salamander",
  "salmon", "sandpiper", "seahorse", "seal", "serval", "sparrow", "squirrel", "starling", "stoat", "stork",
  "swan", "tapir", "tiger", "tortoise", "toucan", "trout", "turtle", "walrus", "wallaby", "warbler",
  "whale", "wolf", "wombat", "wren", "yak", "zebra",
];

const pick = (words: readonly string[]) => words[Math.floor(Math.random() * words.length)];

export const randomName = () => `${pick(ADJECTIVES)}-${pick(ANIMALS)}`;
