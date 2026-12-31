insert into orders :rows::rows(details jsonb('{"type": "object", "required": ["status"], "properties": {"status": {"const": "open"}}}') not null)
