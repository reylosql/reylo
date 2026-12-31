select :lists::json('{"type": "object", "properties": {"tags": {"type": "array", "items": {"type": "string"}}, "meta": {"type": "object"}}, "required": ["tags", "meta"], "additionalProperties": false}') as lists,
       :mode::json('{"type": "string", "default": "all"}') as mode
