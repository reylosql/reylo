insert into events (payload) values (:click::json('{
  "type": "object",
  "properties": {
    "x": { "type": "integer" },
    "at": { "type": ["number", "null"] },
    "button": { "type": "string", "enum": ["left", "right"] }
  },
  "required": ["x", "at"]
}'))
