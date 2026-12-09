select generate_series(1, 3) as g, jsonb_object_keys('{"a": 1}') as k
