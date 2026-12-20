select id from codes where code = lower(json_value('{"key":"A"}', '$.key' returning ci_text))
