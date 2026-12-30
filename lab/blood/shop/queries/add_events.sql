insert into events :events::rows(payload json('{
  "type": "object",
  "properties": {
    "x": { "type": "integer" },
    "at": { "type": ["number", "null"] },
    "button": { "type": "string", "enum": ["left", "right"] }
  },
  "required": ["x", "at"]
}') not null)
