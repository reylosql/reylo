insert into orders (details) values (:details::json('{"type": "object", "required": ["status"], "properties": {"status": {"const": "open"}}}'))
