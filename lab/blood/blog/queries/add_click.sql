insert into notes (id, doc) values (:id, :click::jsonb('{
  "type": "object",
  "properties": {
    "x": { "type": "integer" },
    "at": { "type": ["number", "null"] },
    "button": { "type": "string", "enum": ["left", "right"] }
  },
  "required": ["x", "at"]
}'))
