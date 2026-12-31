insert into orders :rows::rows(details json('{"type": "object", "required": ["status"], "properties": {"status": {"const": "open"}}}') not null)
