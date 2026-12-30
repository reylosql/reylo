select jsonb_typeof(:tags::jsonb('{"type": ["array", "null"], "items": {"type": "string"}}')) as kind
